use std::task::Poll;

use futures::StreamExt as _;
use gpui_kit::*;
use request::{GrpcCall, GrpcClient, GrpcEvent, GrpcEvents, GrpcFailure, RequestVariables};
use request_history::Outcome;
use uuid::Uuid;

use super::definition::{DefinitionState, reflected_target};
use super::draft::GrpcDraft;
use crate::cookies::Cookies;
use crate::{RequestEnded, RequestSent};

/// Events handled in one update, so fast streams do not redraw per message.
const EVENT_BATCH: usize = 256;

/// What the draft's call is doing. Replacing a running call drops its task,
/// which interrupts a Before invoke script, and its call, which resets the
/// stream on the server.
// Each draft has one, so boxing the call would not save memory.
#[allow(clippy::large_enum_variant)]
pub(super) enum Call {
    Idle,
    /// Invoke once the service definition loads.
    AwaitingDefinition,
    /// Running the Before invoke script, loading the definition the call
    /// needs, or starting the call.
    Starting(Task<()>),
    /// The call started; the task shows its events until it ends.
    Open {
        call: GrpcCall,
        _task: Task<()>,
        /// A message that could not be sent on the open stream.
        send_error: Option<SharedString>,
        /// The id history keeps the call under, which its end refers to.
        history: Uuid,
    },
}

impl GrpcDraft {
    /// A client for the current request preferences, reused until they change.
    pub(super) fn client(&mut self, cx: &App) -> GrpcClient {
        let preferences = crate::request_settings::preferences(cx);

        match &self.client {
            Some((settings, client)) if *settings == preferences => client.clone(),
            _ => {
                let client = GrpcClient::new(&preferences).with_cookie_jar(Cookies::jar(cx));
                self.client = Some((preferences, client.clone()));
                client
            }
        }
    }

    /// Whether a call is starting or open, including while its definition
    /// loads or its Before invoke script runs.
    pub(super) fn is_running(&self) -> bool {
        !matches!(self.call, Call::Idle)
    }

    /// The send shortcut invokes the method, or sends the composed message
    /// while a client stream is open.
    pub fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.call {
            Call::Open { call, .. } if call.kind.streams_requests() && call.is_sending() => {
                self.send_message(window, cx)
            }
            Call::Idle => self.invoke(window, cx),
            _ => {}
        }
    }

    /// Start a call. The service definition is loaded first when the request
    /// settings changed since it was last loaded.
    pub fn invoke(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.call, Call::Idle) {
            return;
        }

        // A call without a URL is pointed out at the URL, before the methods
        // that reflection would load from it. A Before invoke script may set
        // the URL itself.
        if self.request.url.trim().is_empty()
            && self.request.scripts.before_invoke.trim().is_empty()
        {
            self.url_missing = true;
            self.focus_url(window, cx);
            self.redraw(cx);
            return;
        }
        // A script added since then sets the URL.
        if self.url_missing {
            self.url_missing = false;
            self.redraw(cx);
        }

        let missing = if self.request.method.trim().is_empty() {
            Some("Select a method to invoke")
        } else if self.current_source().is_none() && self.request.definition.is_reflection() {
            Some("Enter a server URL")
        } else if self.current_source().is_none() {
            Some("Choose a .proto file in Service definition")
        } else {
            None
        };

        if let Some(message) = missing {
            self.response
                .update(cx, |response, cx| response.fail(message.into(), cx));
            self.redraw(cx);
            return;
        }

        let variables = self.variables.read(cx).request_variables(cx);

        if !self.request.scripts.before_invoke.trim().is_empty() {
            self.invoke_scripted(variables, window, cx);
            return;
        }

        // Variables can point reflection at another server, such as after
        // the active environment changed. Load that server's services.
        let target = reflected_target(&self.request, &variables);
        let target_changed = match &self.definition {
            DefinitionState::Loading { target: loaded, .. }
            | DefinitionState::Loaded { target: loaded, .. } => *loaded != target,
            _ => false,
        };

        if !self.definition_is_current() || target_changed {
            // A failed load is retried, as Invoke is the user asking again.
            let reload =
                target_changed || matches!(self.definition, DefinitionState::Failed { .. });
            self.call = Call::AwaitingDefinition;
            self.response.update(cx, |response, cx| {
                response.wait("Loading the service definition…".into(), cx)
            });
            self.load_definition(reload, window, cx);
            self.redraw(cx);
            return;
        }

        let DefinitionState::Loaded { definition, .. } = &self.definition else {
            return;
        };
        let definition = definition.clone();
        let client = self.client(cx);
        let server: SharedString = self.request.url.trim().to_owned().into();
        let sent = self.sent();
        // The HTTP client scripts use starts off the main thread. Dropping
        // the task cancels the call.
        let invoke =
            cx.background_executor()
                .spawn(client.invoke(&self.request, variables, &definition));

        self.call = Call::Starting(cx.spawn_in(window, async move |this, cx| {
            let result = invoke.await;
            Self::follow(this, result, server, sent, cx).await;
        }));
        self.redraw(cx);
    }

    /// Run the Before invoke script first, then load the definition for the
    /// call it prepared unless the loaded one fits: reflection may need the
    /// metadata or variables the script set.
    fn invoke_scripted(
        &mut self,
        variables: RequestVariables,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = self.client(cx);
        let collection = self.collection_path();
        let source = self.current_source();
        let sent = self.sent();
        let loaded = match &self.definition {
            DefinitionState::Loaded {
                definition, target, ..
            } if self.definition_is_current() => Some((definition.clone(), target.clone())),
            _ => None,
        };
        // Scripts run off the main thread. Dropping the task interrupts them.
        let prepare = cx
            .background_executor()
            .spawn(client.prepare(&self.request, variables));

        self.response.update(cx, |response, cx| {
            response.wait("Running the Before invoke script…".into(), cx)
        });

        self.call = Call::Starting(cx.spawn_in(window, async move |this, cx| {
            let prepared = match prepare.await {
                Ok(prepared) => prepared,
                Err(error) => return Self::follow(this, Err(error), "".into(), sent, cx).await,
            };
            let server: SharedString = prepared.request().url.trim().to_owned().into();
            let target = reflected_target(prepared.request(), prepared.variables());

            let definition = match loaded {
                Some((definition, loaded_target)) if loaded_target == target => Ok(definition),
                _ => {
                    let load = client.load_definition(
                        prepared.request(),
                        prepared.variables(),
                        collection.as_deref(),
                    );
                    let _ = this.update(cx, |this, cx| {
                        this.response.update(cx, |response, cx| {
                            response.wait("Loading the service definition…".into(), cx)
                        })
                    });
                    let result = cx.background_executor().spawn(load).await;

                    if let Ok(definition) = &result {
                        let definition = definition.clone();
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.keep_definition(definition, source, target, window, cx)
                        });
                    }

                    result
                }
            };
            // Resolving and encoding a large message takes a while.
            let result = match definition {
                Ok(definition) => {
                    cx.background_executor()
                        .spawn(async move { client.start(prepared, &definition) })
                        .await
                }
                Err(error) => Err(prepared.fail(error)),
            };

            Self::follow(this, result, server, sent, cx).await;
        }));
        self.redraw(cx);
    }

    /// The call history keeps once it starts: the request as it is now.
    fn sent(&self) -> RequestSent {
        let mut request = self.request.clone();
        // With the authorization that was sent, as for HTTP.
        request.auth = self.effective_auth().sending();

        // History keeps the request outside its collection, where relative
        // `.proto` paths would not resolve.
        if let Some(collection) = self.collection_path() {
            request.definition = request.definition.resolved_from(&collection);
        }

        RequestSent::new(
            request_history::Record::sent(request),
            self.storage.location().is_some(),
        )
    }

    /// Show the call that `result` started, or why it did not, then its
    /// events until it ends.
    async fn follow(
        this: WeakEntity<Self>,
        result: Result<(GrpcCall, GrpcEvents), GrpcFailure>,
        server: SharedString,
        sent: RequestSent,
        cx: &mut AsyncWindowContext,
    ) {
        let opened = this.update_in(cx, |this, window, cx| {
            // Requests that a Before invoke script sent may have set cookies.
            Cookies::changed(cx);

            let events = match result {
                Ok((call, events)) => {
                    let history = sent.id;
                    cx.emit(sent);
                    let kind = call.kind;
                    this.response
                        .update(cx, |response, cx| response.start(kind, server, window, cx));

                    // The task that started the call goes on to show its events.
                    if let Call::Starting(task) = std::mem::replace(&mut this.call, Call::Idle) {
                        this.call = Call::Open {
                            call,
                            _task: task,
                            send_error: None,
                            history,
                        };
                    }
                    Some(events)
                }
                Err(error) => {
                    this.call = Call::Idle;
                    this.response
                        .update(cx, |response, cx| response.fail_invoke(error, cx));
                    None
                }
            };
            this.redraw(cx);

            events
        });

        if let Ok(Some(events)) = opened {
            Self::receive(this, events, cx).await;
        }
    }

    /// Show call events as they arrive, until the call ends.
    async fn receive(this: WeakEntity<Self>, mut events: GrpcEvents, cx: &mut AsyncWindowContext) {
        while let Some(event) = events.next().await {
            let mut batch = vec![event];

            while batch.len() < EVENT_BATCH
                && let Ok(event) = events.try_recv()
            {
                batch.push(event);
            }

            let outcome = batch.iter().find_map(|event| match event {
                GrpcEvent::Finished { status, .. } => Some(Outcome::Grpc {
                    code: status.code,
                    message: status.message.clone(),
                }),
                GrpcEvent::Failed(error) => Some(Outcome::Failed(error.to_string())),
                _ => None,
            });
            let finished = outcome.is_some();
            let updated = this.update_in(cx, |this, window, cx| {
                this.response
                    .update(cx, |response, cx| response.receive(batch, window, cx));
                // Requests that the call's scripts sent may have set cookies.
                Cookies::changed(cx);

                // Messages redraw only the response; the draft changes
                // when the call ends.
                if let Some(outcome) = outcome {
                    this.end(outcome, cx);
                    this.redraw(cx);
                }
            });

            if finished || updated.is_err() {
                return;
            }

            // Let input and drawing run before the next queued batch.
            yield_now().await;
        }
    }

    /// Send the composed message on the open stream.
    pub(super) fn send_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.message_state(window, cx).editor.read(cx).value();
        let Call::Open {
            call, send_error, ..
        } = &mut self.call
        else {
            return;
        };

        *send_error = call.send(&text).err().map(|error| error.to_string().into());
        self.redraw(cx);
    }

    /// Tell the server the client has finished sending.
    pub(super) fn end_stream(&mut self, cx: &mut Context<Self>) {
        if let Call::Open {
            call, send_error, ..
        } = &mut self.call
        {
            call.end();
            *send_error = None;
        }

        self.redraw(cx);
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(stopped) = self.stopped() {
            cx.emit(stopped);
        }
        self.call = Call::Idle;
        self.response.update(cx, |response, cx| response.cancel(cx));

        self.redraw(cx);
    }

    /// How history keeps the started call if it stops now, as when it is
    /// cancelled or its tab closes: 1 CANCELLED, as the response shows it.
    pub fn stopped(&self) -> Option<RequestEnded> {
        match self.call {
            Call::Open { history, .. } => Some(RequestEnded {
                id: history,
                outcome: Outcome::Grpc {
                    code: 1,
                    message: String::new(),
                },
            }),
            _ => None,
        }
    }

    /// The call ended. History keeps how, once it had started.
    fn end(&mut self, outcome: Outcome, cx: &mut Context<Self>) {
        if let Call::Open { history, .. } = std::mem::replace(&mut self.call, Call::Idle) {
            cx.emit(RequestEnded {
                id: history,
                outcome,
            });
        }
    }
}

/// Return to the executor once, so other work runs before this task goes on.
async fn yield_now() {
    let mut yielded = false;

    futures::future::poll_fn(|cx| {
        if std::mem::replace(&mut yielded, true) {
            Poll::Ready(())
        } else {
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await
}
