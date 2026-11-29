use std::time::Duration;

use collection::SavedLocation;
use environment::EnvironmentSessions;
use futures::{FutureExt as _, StreamExt as _};
use gpui_kit::base::Tabs;
use gpui_kit::component::{
    button::*,
    input::{Input, InputGroup, InputState},
    resizable::ResizableState,
    *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};
use request::{
    Auth, Field, RequestVariables, WebSocketConnection, WebSocketEvent, WebSocketEventKind,
    WebSocketRequest,
};
use request_history::Outcome;
use uuid::Uuid;

use super::message_log::MessageLog;
use crate::actions::SendRequest;
use crate::auth_editor::{AuthChanged, AuthEditor, AuthTarget, Inherited};
use crate::cite::{self, AddToAgent, CiteOrigin, CiteSource, Quote};
use crate::draft::{self, CachedView};
use crate::request_draft::{
    FieldsChanged, RequestFields, VariableEditor, VariableField, draft_address,
};
use crate::storage::Storage;
use crate::variable_input::with_variables;
use crate::variables::VariableScope;
use crate::{Environments, RequestEnded, RequestSent, request_settings, ui};

/// The most events shown per update. A fast stream is drawn in batches
/// instead of once for every message.
const EVENT_BATCH: usize = 512;

/// The pause after each batch, which lets the window draw and handle input
/// while a stream keeps the queue full.
const BATCH_PAUSE: Duration = Duration::from_millis(1);

/// The draft's connection, and what it is doing. Replacing it drops the
/// connection, which closes it, and the task that shows its events.
// Each draft has one, so boxing the connection would not save memory.
#[allow(clippy::large_enum_variant)]
pub(super) enum Connection {
    Disconnected,
    Connecting {
        socket: WebSocketConnection,
        /// The request as it was when it started connecting. History keeps
        /// it once it connects.
        sent: RequestSent,
        /// What the connection was opened with, which later edits do not
        /// change.
        opened: ConnectionTarget,
        task: Task<()>,
    },
    Connected {
        socket: WebSocketConnection,
        opened: ConnectionTarget,
        task: Task<()>,
        /// The id history keeps the connection under, which its end refers to.
        history: Uuid,
    },
    /// Closing was requested; waiting for the server to acknowledge.
    Closing {
        _task: Task<()>,
        history: Uuid,
    },
}

impl Connection {
    pub(super) fn state(&self) -> ConnectionState {
        match self {
            Connection::Disconnected => ConnectionState::Disconnected,
            Connection::Connecting { .. } => ConnectionState::Connecting,
            Connection::Connected { .. } => ConnectionState::Connected,
            Connection::Closing { .. } => ConnectionState::Closing,
        }
    }
}

/// Where and how a connection is made. A connection keeps the one it was
/// opened with.
pub(super) struct ConnectionTarget {
    /// The request as connecting resolves it, or None when a variable it
    /// uses cannot be resolved.
    resolved: Option<WebSocketRequest>,
    /// The enabled fields and the authorization sent, as written.
    written: WebSocketRequest,
}

impl ConnectionTarget {
    fn new(request: &WebSocketRequest, variables: &RequestVariables) -> Self {
        let mut written = WebSocketRequest {
            message: String::new(),
            auth: variables.effective_auth(&request.auth),
            ..request.clone()
        };
        written.query.retain(|field| field.enabled);
        written.headers.retain(|field| field.enabled);

        Self {
            resolved: variables
                .websocket_target(request)
                .map(without_descriptions),
            written: without_descriptions(written),
        }
    }

    /// Whether connecting to `other` would differ. Targets that both cannot
    /// be resolved are compared as written; one that stopped or started
    /// resolving has changed.
    fn differs(&self, other: &Self) -> bool {
        match (&self.resolved, &other.resolved) {
            (Some(resolved), Some(other)) => resolved != other,
            (None, None) => self.written != other.written,
            _ => true,
        }
    }
}

/// Descriptions document fields and are not sent.
fn without_descriptions(mut request: WebSocketRequest) -> WebSocketRequest {
    for field in request.query.iter_mut().chain(request.headers.iter_mut()) {
        field.description.clear();
    }

    request
}

/// What the connection is doing, as the URL bar and message log show it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConnectionState {
    Disconnected,
    Connecting,
    Connected,
    Closing,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WebSocketSection {
    Message,
    Params,
    Auth,
    Headers,
    Settings,
}

/// An editable WebSocket request owned by one tab, and its connection.
pub struct WebSocketDraft {
    pub storage: Storage,
    pub request: WebSocketRequest,
    saved_request: WebSocketRequest,
    pub(crate) section: WebSocketSection,
    pub(super) connection: Connection,
    pub(crate) url: Option<VariableField>,
    /// Whether the open connection was made with other settings or
    /// variable values than connecting now would use.
    reconnect_needed: bool,
    /// The variables that comparison resolves with and the session revision
    /// they were read at, so edits do not read the environment files again.
    reconnect_variables: Option<(u64, RequestVariables)>,
    /// Whether Connect found no URL to connect to. The URL says so until it
    /// is edited.
    url_missing: bool,
    params: Option<Entity<RequestFields>>,
    headers: Option<Entity<RequestFields>>,
    handshake_headers: Vec<(String, String)>,
    auth: Option<Entity<AuthEditor>>,
    /// The collection's authorization, which the request sends while it
    /// inherits it. Read again when the tab is shown.
    inherited: Option<Inherited>,
    pub(crate) message: Option<VariableEditor>,
    message_json_valid: bool,
    message_task: Option<Task<()>>,
    pub(super) timeout: Option<Entity<InputState>>,
    variables: Entity<VariableScope>,
    variable_sessions: EnvironmentSessions,
    pub(crate) log: Entity<MessageLog>,
    split: Entity<ResizableState>,
    address: Entity<CachedView<Self>>,
    configuration: Entity<CachedView<Self>>,
    pub(super) _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RequestSent> for WebSocketDraft {}
impl EventEmitter<RequestEnded> for WebSocketDraft {}

impl WebSocketDraft {
    /// Variables resolve from the request's collection environment, its
    /// session values and the active global environment.
    pub fn new(
        request: WebSocketRequest,
        storage: Storage,
        sessions: EnvironmentSessions,
        environments: Option<Entity<Environments>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (variables, env_sub) = draft::variable_scope(&storage, &sessions, environments, cx);
        let mut subscriptions: Vec<Subscription> = env_sub.into_iter().collect();
        // Variables and the collection's authorization decide what
        // connecting would use, as edits to the request do.
        subscriptions.push(cx.observe(&variables, |this: &mut Self, _, cx| {
            this.reconnect_variables = None;
            this.refresh_reconnect(cx)
        }));

        // Editors install window listeners, so they wait until the tab is shown.
        let owner = cx.weak_entity();
        let log = cx.new(|cx| MessageLog::new(owner.clone(), cx));
        let split = cx.new(|_| ResizableState::default());
        let address = CachedView::new(owner.clone(), Self::render_address, cx);
        let configuration = CachedView::new(owner, Self::render_configuration, cx);

        Self {
            storage,
            handshake_headers: request::websocket_handshake_headers(
                &request.url,
                &request.headers,
                &request.auth,
            ),
            auth: None,
            inherited: None,
            saved_request: request.clone(),
            request,
            section: WebSocketSection::Message,
            connection: Connection::Disconnected,
            url: None,
            reconnect_needed: false,
            reconnect_variables: None,
            url_missing: false,
            params: None,
            headers: None,
            message: None,
            message_json_valid: false,
            message_task: None,
            timeout: None,
            variables,
            variable_sessions: sessions,
            log,
            split,
            address,
            configuration,
            _subscriptions: subscriptions,
        }
    }

    /// The authorization the request sends: its own, or its collection's
    /// while it inherits it.
    fn effective_auth(&self) -> Auth {
        draft::effective_auth(&self.request.auth, self.inherited.as_ref())
    }

    /// Read the collection's authorization again, which another tab may
    /// have changed.
    fn refresh_inherited(&mut self, cx: &mut Context<Self>) {
        if draft::update_inherited(
            &mut self.inherited,
            &self.storage,
            &self.variables,
            self.auth.as_ref(),
            cx,
        ) {
            self.refresh_handshake_headers(cx);
        }
    }

    fn auth_editor(&mut self, cx: &mut Context<Self>) -> Entity<AuthEditor> {
        if let Some(auth) = &self.auth {
            return auth.clone();
        }

        let inherited = self.inherited.clone();
        let auth = cx.new(|cx| {
            let mut editor = AuthEditor::new(
                self.request.auth.clone(),
                AuthTarget::WebSocket,
                self.variables.clone(),
            );
            editor.set_inherited(inherited, cx);
            editor
        });
        self._subscriptions
            .push(cx.subscribe(&auth, |this, _, event: &AuthChanged, cx| {
                this.request.auth = event.0.clone();
                this.refresh_handshake_headers(cx);
                this.refresh_reconnect(cx);
                // The Headers tab counts the handshake's headers.
                this.notify_controls(cx);
            }));
        self.auth = Some(auth.clone());

        auth
    }

    /// A name given before the request is saved is an unsaved change too.
    pub fn is_dirty(&self) -> bool {
        self.request != self.saved_request || self.storage.is_dirty()
    }

    /// Follow the saved request to its current file and name.
    pub fn set_location(&mut self, location: SavedLocation, cx: &mut Context<Self>) {
        let path = Some(location.environment_path());
        self.variables.update(cx, |scope, cx| {
            scope.set_path(path, &self.variable_sessions, cx)
        });

        self.storage = Storage::Saved(location);
        self.refresh_inherited(cx);
        self.notify_controls(cx);
    }

    /// Name the request before it is saved.
    pub fn set_name(&mut self, name: SharedString, cx: &mut Context<Self>) {
        if let Storage::Unsaved { name: unsaved } = &mut self.storage {
            *unsaved = Some(name);
        }
        self.notify_controls(cx);
    }

    pub fn mark_saved(&mut self, request: WebSocketRequest, cx: &mut Context<Self>) {
        self.saved_request = request;
        cx.notify();
    }

    pub fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.variables.update(cx, |scope, cx| scope.changed(cx));
        self.refresh_inherited(cx);

        // Initialize newly shown controls before drawing, as request drafts do.
        self.url_state(window, cx);

        match self.section {
            WebSocketSection::Message => drop(self.message_state(window, cx)),
            WebSocketSection::Params | WebSocketSection::Headers => {
                drop(self.fields_state(window, cx))
            }
            WebSocketSection::Auth => {
                self.auth_editor(cx)
                    .update(cx, |auth, cx| auth.prepare(window, cx));
            }
            WebSocketSection::Settings => drop(self.timeout_state(window, cx)),
        }

        self.log.update(cx, |log, cx| log.prepare(window, cx));
    }

    /// Whether the URL, params, authorization, headers, settings or the
    /// variables they use changed since the open connection was made.
    /// Messages still go to the connection, so it has to reconnect to use
    /// them.
    pub(super) fn needs_reconnect(&self) -> bool {
        self.reconnect_needed && matches!(self.connection, Connection::Connected { .. })
    }

    /// Compare what connecting now would use with what the open connection
    /// was made with.
    pub(super) fn refresh_reconnect(&mut self, cx: &mut Context<Self>) {
        let Connection::Connected { opened, .. } = &self.connection else {
            self.reconnect_variables = None;
            self.reconnect_needed = false;
            return;
        };

        let scope = self.variables.read(cx);
        let revision = scope.session.revision();
        let variables = match self.reconnect_variables.take() {
            Some((read_at, variables)) if read_at == revision => variables,
            _ => scope.request_variables(cx),
        };
        let needed = opened.differs(&ConnectionTarget::new(&self.request, &variables));
        self.reconnect_variables = Some((revision, variables));

        if needed != self.reconnect_needed {
            self.reconnect_needed = needed;
            self.log.update(cx, |_, cx| cx.notify());
        }
    }

    /// Connect, or send the composed message once connected.
    pub fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.connection {
            Connection::Disconnected => self.connect(window, cx),
            Connection::Connected { .. } => self.send_message(cx),
            Connection::Connecting { .. } | Connection::Closing { .. } => {}
        }
    }

    pub fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.connection, Connection::Disconnected) {
            return;
        }

        // A request without a URL is pointed out at the URL instead of
        // failing to connect.
        if self.request.url.trim().is_empty() {
            self.url_missing = true;
            self.focus_url(window, cx);
            self.notify_controls(cx);
            return;
        }

        self.prepare(window, cx);

        let variables = self.variables.read(cx).request_variables(cx);
        let preferences = request_settings::preferences(cx);
        // History keeps the authorization that was sent, as for HTTP.
        let opened = ConnectionTarget::new(&self.request, &variables);
        self.reconnect_variables = None;
        let recorded = WebSocketRequest {
            auth: variables.effective_auth(&self.request.auth),
            ..self.request.clone()
        };
        let (socket, mut events) =
            WebSocketConnection::open(self.request.clone(), variables, &preferences);

        let sent = RequestSent::new(
            request_history::Record::sent(recorded),
            self.storage.location().is_some(),
        );

        let task = cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                let mut batch = vec![event];
                while batch.len() < EVENT_BATCH
                    && let Some(Some(event)) = events.next().now_or_never()
                {
                    batch.push(event);
                }

                if this.update(cx, |this, cx| this.receive(batch, cx)).is_err() {
                    return;
                }

                cx.background_executor().timer(BATCH_PAUSE).await;
            }
        });

        self.connection = Connection::Connecting {
            socket,
            sent,
            opened,
            task,
        };
        self.notify_controls(cx);
    }

    /// Close the connection, or stop connecting.
    pub fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.connection = match std::mem::replace(&mut self.connection, Connection::Disconnected) {
            Connection::Connecting { .. } => Connection::Disconnected,
            // Dropping the connection starts a normal closure.
            Connection::Connected { task, history, .. } => Connection::Closing {
                _task: task,
                history,
            },
            connection @ (Connection::Disconnected | Connection::Closing { .. }) => connection,
        };
        self.notify_controls(cx);
    }

    pub fn send_message(&mut self, cx: &mut Context<Self>) {
        let Connection::Connected { socket, .. } = &self.connection else {
            return;
        };

        let variables = self.variables.read(cx).request_variables(cx);
        socket.send(self.request.message.clone(), variables);
    }

    pub(super) fn receive(&mut self, events: Vec<WebSocketEvent>, cx: &mut Context<Self>) {
        let state = self.connection.state();

        for event in &events {
            match &event.kind {
                WebSocketEventKind::Connected(_)
                    if matches!(self.connection, Connection::Connecting { .. }) =>
                {
                    if let Connection::Connecting {
                        socket,
                        sent,
                        opened,
                        task,
                    } = std::mem::replace(&mut self.connection, Connection::Disconnected)
                    {
                        self.connection = Connection::Connected {
                            socket,
                            opened,
                            task,
                            history: sent.id,
                        };
                        // The request may have been edited while connecting.
                        self.refresh_reconnect(cx);
                        cx.emit(sent);
                    }
                }
                WebSocketEventKind::Closed(close) => self.end(
                    Outcome::Closed {
                        code: close.code,
                        reason: close.reason.clone(),
                        by_client: close.by_client,
                    },
                    cx,
                ),
                WebSocketEventKind::Failed(error) => {
                    self.end(Outcome::Failed(error.to_string()), cx)
                }
                _ => {}
            }
        }

        self.log.update(cx, |log, cx| log.push(events, cx));

        if self.connection.state() != state {
            self.notify_controls(cx);
        }
    }

    /// How history keeps the connection if its tab closes now: closed by
    /// Request Eagle. The server's answer is no longer read, so its status
    /// is unknown.
    pub fn stopped(&self) -> Option<RequestEnded> {
        match self.connection {
            Connection::Connected { history, .. } | Connection::Closing { history, .. } => {
                Some(RequestEnded {
                    id: history,
                    outcome: Outcome::Closed {
                        code: None,
                        reason: String::new(),
                        by_client: true,
                    },
                })
            }
            Connection::Disconnected | Connection::Connecting { .. } => None,
        }
    }

    /// The connection ended. History keeps how, once it had connected.
    fn end(&mut self, outcome: Outcome, cx: &mut Context<Self>) {
        if let Connection::Connected { history, .. } | Connection::Closing { history, .. } =
            std::mem::replace(&mut self.connection, Connection::Disconnected)
        {
            cx.emit(RequestEnded {
                id: history,
                outcome,
            });
        }
    }

    /// Redraw the cached URL bar and sections. Notifying the draft alone
    /// redraws only its uncached content, which is enough while handling
    /// their own input, but not for changes that arrive later.
    fn notify_controls(&self, cx: &mut Context<Self>) {
        self.address.update(cx, |_, cx| cx.notify());
        self.configuration.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn refresh_handshake_headers(&mut self, cx: &mut Context<Self>) {
        self.handshake_headers = request::websocket_handshake_headers(
            &self.request.url,
            &self.request.headers,
            &self.effective_auth(),
        );

        if let Some(headers) = &self.headers {
            headers.update(cx, |headers, cx| {
                headers.set_generated_headers(&self.handshake_headers, cx)
            });
        }
    }

    /// Puts the cursor in the URL with its text selected, as a browser's
    /// address bar does.
    pub fn focus_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.url_state(window, cx).focus_selected(window, cx);
    }

    pub(crate) fn url_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VariableField {
        if let Some(url) = &self.url {
            return url.clone();
        }

        let url = VariableField::new(
            "Enter a ws:// or wss:// URL",
            self.request.url.clone(),
            self.variables.clone(),
            window,
            cx,
        );
        self._subscriptions
            .push(url.on_change_in(window, cx, |this, value, _, cx| {
                this.request.url = value.to_string();
                this.url_missing = false;
                this.refresh_handshake_headers(cx);
                this.refresh_reconnect(cx);
                cx.notify();
            }));
        self.url = Some(url.clone());

        url
    }

    fn fields_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<RequestFields> {
        let scope = self.variables.clone();
        let is_headers = self.section == WebSocketSection::Headers;
        let slot = if is_headers {
            &mut self.headers
        } else {
            &mut self.params
        };

        if slot.is_none() {
            let (id, values, generated) = if is_headers {
                (
                    "headers",
                    self.request.headers.as_slice(),
                    self.handshake_headers.as_slice(),
                )
            } else {
                ("params", self.request.query.as_slice(), &[][..])
            };
            let fields = cx.new(|cx| RequestFields::new(id, values, generated, scope, window, cx));
            let subscription = cx.subscribe(&fields, move |this, _, event: &FieldsChanged, cx| {
                if is_headers {
                    this.request.headers = event.0.clone();
                    this.refresh_handshake_headers(cx);
                } else {
                    this.request.query = event.0.clone();
                }
                this.refresh_reconnect(cx);

                cx.notify();
            });
            self._subscriptions.push(subscription);
            *slot = Some(fields);
        }

        slot.as_ref().unwrap().clone()
    }

    pub(crate) fn message_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VariableEditor {
        if let Some(message) = &self.message {
            return message.clone();
        }

        let message = VariableEditor::new(
            "json",
            "Compose a message",
            self.request.message.clone(),
            self.variables.clone(),
            window,
            cx,
        );
        self._subscriptions
            .push(message.on_change(cx, |this, value, cx| {
                this.request.message = value.to_string();
                this.validate_message(value, cx);
                cx.notify();
            }));
        self.message = Some(message.clone());
        self.validate_message(message.editor.read(cx).value(), cx);

        message
    }

    fn validate_message(&mut self, text: SharedString, cx: &mut Context<Self>) {
        self.message_json_valid = false;

        // A new edit drops the previous task, so an old result cannot enable
        // Format or overwrite a more recent message.
        let task = cx
            .background_executor()
            .spawn(async move { serde_json::from_str::<serde_json::Value>(&text).is_ok() });
        self.message_task = Some(cx.spawn(async move |this, cx| {
            let valid = task.await;
            let _ = this.update(cx, |this, cx| {
                this.message_json_valid = valid;
                this.message_task = None;
                this.notify_controls(cx);
            });
        }));
    }

    fn format_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.message_json_valid || self.message_task.is_some() {
            return;
        }

        let Some(message) = self.message.as_ref().map(|message| message.editor.clone()) else {
            return;
        };
        self.message_task = Some(ui::format_json_editor(message, window, cx, |this, cx| {
            this.message_task = None;
            this.notify_controls(cx);
        }));
        cx.notify();
    }

    fn timeout_state(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(timeout) = &self.timeout {
            return timeout.clone();
        }

        let timeout = request_settings::timeout_field(
            self.request.settings.timeout_ms,
            window,
            cx,
            &mut self._subscriptions,
            |this, timeout, cx| {
                this.request.settings.timeout_ms = timeout;
                this.refresh_reconnect(cx);
                cx.notify();
            },
        );
        self.timeout = Some(timeout.clone());

        timeout
    }

    fn settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let timeout = self.timeout_state(window, cx);

        request_settings::rows(
            [
                request_settings::timeout_row(
                    "websocket-timeout",
                    "Connection timeout",
                    "How long to wait for the server to accept the connection, in ms. To never time out, set to 0. Empty follows Settings.",
                    &timeout,
                    cx,
                ),
                request_settings::verify_certificates_row(
                    "websocket-verify-certificates",
                    "Verify the server certificate when connecting over a secure connection. Follows Settings until changed here.",
                    self.request.settings.verify_certificates,
                    cx.listener(|this, value: &Option<bool>, _, cx| {
                        this.request.settings.verify_certificates = *value;
                        this.refresh_reconnect(cx);
                        cx.notify();
                    }),
                    cx,
                ),
            ],
            cx,
        )
        .debug_selector(|| "websocket-settings".into())
        .into_any_element()
    }

    /// Quote what has focus in the agent's message: the selection in the
    /// URL, the message or the message log, or the URL.
    fn add_to_agent(&mut self, _: &AddToAgent, window: &mut Window, cx: &mut Context<Self>) {
        let quote = self.quote(window, cx);
        let page = cx.entity_id();

        cite::dispatch_cite(
            quote,
            || {
                CiteOrigin::from_storage(
                    page,
                    &self.storage,
                    format!("WebSocket {}", self.request.url),
                    None,
                    self.is_dirty(),
                )
            },
            window,
            cx,
        );
    }

    fn quote(&self, window: &mut Window, cx: &mut App) -> Option<Quote> {
        if let Some(quote) = cite::quote_input(
            self.url.as_ref().map(|url| &url.input),
            CiteSource::Url,
            window,
            cx,
        )
        .or_else(|| {
            self.message
                .as_ref()
                .and_then(|message| message.quote(CiteSource::Message, None, window, cx))
        }) {
            return Some(quote);
        }

        // The message log is selectable text.
        cite::quote_selection(CiteSource::Response, window, cx)
            .or_else(|| Quote::of(CiteSource::Url, &self.request.url, 0..0, None))
    }

    fn url_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let url = self.url_state(window, cx);
        let url_missing = self.url_missing;
        let state = self.connection.state();

        h_flex()
            .flex_none()
            .gap_2()
            .child(
                div()
                    .debug_selector(|| "websocket-url".into())
                    .flex_1()
                    .min_w_0()
                    .child(with_variables(
                        &url.completion,
                        InputGroup::new("websocket-url-group")
                            .invalid(url_missing)
                            .input(
                                Input::new(&url.input)
                                    .aria_label("WebSocket URL")
                                    .context_menu(crate::cite::editable_field_menu),
                            )
                            .when(url_missing, |group| {
                                group.addon(draft::url_missing_addon(
                                    "websocket-url-missing",
                                    "Enter a WebSocket URL",
                                    cx,
                                ))
                            }),
                    )),
            )
            .child(
                Button::new("websocket-connect")
                    .debug_selector(|| "websocket-connect".into())
                    .min_w_24()
                    .flex_none()
                    .map(|button| match state {
                        ConnectionState::Disconnected => button.primary(),
                        _ => button,
                    })
                    .label(match state {
                        ConnectionState::Disconnected => "Connect",
                        ConnectionState::Connecting => "Cancel",
                        ConnectionState::Connected | ConnectionState::Closing => "Disconnect",
                    })
                    .disabled(state == ConnectionState::Closing)
                    .when(state == ConnectionState::Disconnected, |button| {
                        button.tooltip_with_action("Connect", &SendRequest, Some("Workspace"))
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        if matches!(this.connection, Connection::Disconnected) {
                            this.connect(window, cx);
                        } else {
                            this.disconnect(cx);
                        }
                    })),
            )
    }

    fn section_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let sections = [
            ("Message", WebSocketSection::Message, 0),
            (
                "Params",
                WebSocketSection::Params,
                Field::enabled(&self.request.query).count(),
            ),
            ("Auth", WebSocketSection::Auth, 0),
            (
                "Headers",
                WebSocketSection::Headers,
                Field::enabled(&self.request.headers).count() + self.handshake_headers.len(),
            ),
            ("Settings", WebSocketSection::Settings, 0),
        ];

        Tabs::new("websocket-sections")
            .flex_none()
            .flex()
            .gap_1()
            .children(sections.into_iter().map(|(label, section, count)| {
                let selected = section == self.section;

                ui::section_tab(label, selected, cx)
                    .debug_selector(move || format!("websocket-section-{label}"))
                    .when(count > 0, |this| {
                        this.child(ui::section_count(count, selected, cx))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.section = section;
                        this.prepare(window, cx);
                        cx.notify();
                    }))
            }))
    }

    fn composer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let message = self.message_state(window, cx);
        let connected = matches!(self.connection, Connection::Connected { .. });

        v_flex()
            .size_full()
            .min_h_0()
            .gap_2()
            .child(message.render("websocket-message", "WebSocket message", cx))
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .child(div().flex_1())
                    .child(message.vim)
                    .child(
                        Button::new("format-websocket-message")
                            .debug_selector(|| "format-websocket-message".into())
                            .ghost()
                            .small()
                            .label("Format")
                            .disabled(!self.message_json_valid || self.message_task.is_some())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.format_message(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("send-websocket-message")
                            .debug_selector(|| "send-websocket-message".into())
                            .primary()
                            .small()
                            .min_w_20()
                            .label("Send")
                            .disabled(!connected)
                            .tooltip_with_action("Send message", &SendRequest, Some("Workspace"))
                            .on_click(cx.listener(|this, _, _, cx| this.send_message(cx))),
                    ),
            )
            .into_any_element()
    }

    fn render_address(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let url_bar = self.url_bar(window, cx);

        draft_address("WS", &self.storage, None, url_bar, cx)
    }

    fn render_configuration(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let content = match self.section {
            WebSocketSection::Message => self.composer(window, cx),
            WebSocketSection::Params | WebSocketSection::Headers => {
                self.fields_state(window, cx).into_any_element()
            }
            WebSocketSection::Auth => self.auth_editor(cx).into_any_element(),
            WebSocketSection::Settings => self.settings(window, cx),
        };

        draft::section_pane("websocket-section-content", self.section_tabs(cx), content)
    }
}

impl Render for WebSocketDraft {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        draft::draft_layout(
            "websocket-draft",
            "websocket-split",
            &self.split,
            rems(16.),
            rems(10.),
            self.address.clone(),
            self.configuration.clone(),
            self.log.clone(),
            window,
        )
        .on_action(cx.listener(Self::add_to_agent))
    }
}
