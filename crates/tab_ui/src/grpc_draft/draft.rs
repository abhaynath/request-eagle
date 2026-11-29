use std::collections::HashMap;
use std::path::PathBuf;

use collection::SavedLocation;
use environment::EnvironmentSessions;
use gpui_kit::component::resizable::ResizableState;
use gpui_kit::component::{
    input::InputState,
    select::{SelectEvent, SelectState},
};
use gpui_kit::*;
use request::{
    Auth, Field, GrpcClient, GrpcRequest, GrpcScripts, MethodKind, RequestPreferences, ScriptPhase,
};

use super::definition::DefinitionState;
use super::invocation::Call;
use super::methods::{MethodList, method_list};
use crate::auth_editor::{AuthChanged, AuthEditor, AuthTarget, Inherited};
use crate::cite::{self, AddToAgent, CiteOrigin, CiteSource, Quote};
use crate::code_snippet::{self, SnippetDraft, SnippetPanel};
use crate::draft::{self, CachedView};
use crate::grpc_response::GrpcResponse;
use crate::request_draft::{
    FieldsChanged, RequestFields, VariableEditor, VariableField, draft_address,
};
use crate::script_editor::{ScriptEditor, ScriptTarget, ScriptsChanged};
use crate::storage::Storage;
use crate::{Environments, RequestEnded, RequestSent, variables::VariableScope};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GrpcSection {
    Message,
    Auth,
    Metadata,
    Definition,
    Scripts,
    Settings,
}

/// An editable gRPC request owned by one tab: its address, method, message,
/// metadata and service definition, and the call it is running.
pub struct GrpcDraft {
    pub storage: Storage,
    pub request: GrpcRequest,
    saved_request: GrpcRequest,
    pub(crate) section: GrpcSection,
    pub(super) url: Option<VariableField>,
    /// Whether Invoke found no URL to call. The URL says so until it is edited.
    pub(super) url_missing: bool,
    pub(super) message: Option<VariableEditor>,
    pub(super) message_json_valid: bool,
    pub(super) metadata: Option<Entity<RequestFields>>,
    pub(super) auth: Option<Entity<AuthEditor>>,
    /// The collection's authorization, which the call sends while it
    /// inherits it. Read again when the tab is shown.
    pub(super) inherited: Option<Inherited>,
    pub(crate) scripts: Option<Entity<ScriptEditor<GrpcScripts>>>,
    pub(super) methods: Option<Entity<SelectState<MethodList>>>,
    pub(super) proto_path: Option<Entity<InputState>>,
    pub(super) import_paths: Vec<Entity<InputState>>,
    pub(super) server_name: Option<Entity<InputState>>,
    pub(super) max_message: Option<Entity<InputState>>,
    pub(super) timeout: Option<Entity<InputState>>,
    pub(super) definition: DefinitionState,
    pub(super) variables: Entity<VariableScope>,
    variable_sessions: EnvironmentSessions,
    pub(crate) response: Entity<GrpcResponse>,
    pub(super) call: Call,
    pub(super) client: Option<(RequestPreferences, GrpcClient)>,
    split: Entity<ResizableState>,
    /// The call as a grpcurl command, beside the request while open.
    pub(super) code_snippet: SnippetPanel<Self>,
    address: Entity<CachedView<Self>>,
    configuration: Entity<CachedView<Self>>,
    pub(super) _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RequestSent> for GrpcDraft {}
impl EventEmitter<RequestEnded> for GrpcDraft {}

impl SnippetDraft for GrpcDraft {
    type Request = GrpcRequest;
    const PROGRAM: &'static str = "grpcurl";

    fn request(&self) -> &GrpcRequest {
        &self.request
    }

    fn command(&self, values: &HashMap<String, String>, cx: &App) -> String {
        GrpcRequest {
            auth: self.effective_auth(),
            ..self.request.clone()
        }
        .grpcurl_command(
            values,
            self.collection_path().as_deref(),
            &crate::request_settings::preferences(cx),
        )
    }

    fn variables(&self) -> &Entity<VariableScope> {
        &self.variables
    }

    fn snippet_panel(&mut self) -> &mut SnippetPanel<Self> {
        &mut self.code_snippet
    }

    fn toggle_code_snippet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        code_snippet::toggle(self, window, cx);
        self.redraw(cx);
    }
}

impl GrpcDraft {
    /// Variables resolve from the request's collection environment, its
    /// session values and the active global environment.
    pub fn new(
        request: GrpcRequest,
        storage: Storage,
        sessions: EnvironmentSessions,
        environments: Option<Entity<Environments>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (variables, env_sub) = draft::variable_scope(&storage, &sessions, environments, cx);
        let subscriptions: Vec<_> = env_sub.into_iter().collect();

        // Like the HTTP draft, create views that install window listeners
        // only once the tab is visible.
        let owner = cx.weak_entity();
        let script_owner = owner.clone();
        let response = cx.new(|cx| {
            GrpcResponse::new(cx).on_show_script_line(move |phase, line, window, cx| {
                let _ = script_owner.update(cx, |draft, cx| {
                    draft.show_script_line(phase, line, window, cx)
                });
            })
        });
        let split = cx.new(|_| ResizableState::default());
        let address = CachedView::new(owner.clone(), Self::render_address, cx);
        let configuration = CachedView::new(owner, Self::render_configuration, cx);

        Self {
            storage,
            saved_request: request.clone(),
            request,
            section: GrpcSection::Message,
            url: None,
            url_missing: false,
            message: None,
            message_json_valid: false,
            metadata: None,
            auth: None,
            inherited: None,
            scripts: None,
            methods: None,
            proto_path: None,
            import_paths: Vec::new(),
            server_name: None,
            max_message: None,
            timeout: None,
            definition: DefinitionState::Idle,
            variables,
            variable_sessions: sessions,
            response,
            call: Call::Idle,
            client: None,
            split,
            code_snippet: SnippetPanel::default(),
            address,
            configuration,
            _subscriptions: subscriptions,
        }
    }

    /// Redraw the address bar and sections after the draft changes what they
    /// show. They are cached views, which a notification of the draft alone
    /// does not invalidate; a change by keyboard or from a task would stay
    /// hidden until the next mouse event.
    pub(super) fn redraw(&mut self, cx: &mut Context<Self>) {
        self.address.update(cx, |_, cx| cx.notify());
        self.configuration.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// The authorization the call sends: its own, or its collection's
    /// while it inherits it.
    pub(super) fn effective_auth(&self) -> Auth {
        draft::effective_auth(&self.request.auth, self.inherited.as_ref())
    }

    /// Read the collection's authorization again, which another tab may
    /// have changed.
    fn refresh_inherited(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.inherited.is_some();

        // Servers may require credentials to answer reflection. A tab shown
        // for the first time loads its services right away instead.
        if self.update_inherited(cx) && shown && self.request.auth.is_inherit() {
            self.schedule_reflection(window, cx);
        }
    }

    /// Whether the collection's authorization changed since it was read.
    fn update_inherited(&mut self, cx: &mut Context<Self>) -> bool {
        draft::update_inherited(
            &mut self.inherited,
            &self.storage,
            &self.variables,
            self.auth.as_ref(),
            cx,
        )
    }

    pub(super) fn auth_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<AuthEditor> {
        if let Some(auth) = &self.auth {
            return auth.clone();
        }

        let inherited = self.inherited.clone();
        let auth = cx.new(|cx| {
            let mut editor = AuthEditor::new(
                self.request.auth.clone(),
                AuthTarget::Grpc,
                self.variables.clone(),
            );
            editor.set_inherited(inherited, cx);
            editor
        });
        self._subscriptions.push(cx.subscribe_in(
            &auth,
            window,
            |this, _, event: &AuthChanged, window, cx| {
                this.request.auth = event.0.clone();
                // Servers may require credentials to answer reflection.
                this.schedule_reflection(window, cx);
                cx.notify();
            },
        ));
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
        // Invoking reloads the services if the credentials changed.
        self.update_inherited(cx);
        self.redraw(cx);
    }

    /// Name the request before it is saved.
    pub fn set_name(&mut self, name: SharedString, cx: &mut Context<Self>) {
        if let Storage::Unsaved { name: unsaved } = &mut self.storage {
            *unsaved = Some(name);
        }
        self.redraw(cx);
    }

    pub fn mark_saved(&mut self, request: GrpcRequest, cx: &mut Context<Self>) {
        self.saved_request = request;
        cx.notify();
    }

    /// Copies the call as a grpcurl command, with the variables that resolve
    /// filled in.
    pub fn copy_as_grpcurl(&self, window: &mut Window, cx: &mut App) {
        code_snippet::copy(self, window, cx);
    }

    /// The directory relative `.proto` paths resolve from.
    pub(crate) fn collection_path(&self) -> Option<PathBuf> {
        self.storage
            .location()
            .map(|location| location.collection.clone())
    }

    /// The selected method's kind, once the definition describes it.
    pub(crate) fn method_kind(&self) -> Option<MethodKind> {
        match &self.definition {
            DefinitionState::Loaded { definition, .. } => definition
                .method(self.request.method.trim())
                .map(|method| method.kind),
            _ => None,
        }
    }

    pub fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.variables.update(cx, |scope, cx| scope.changed(cx));
        self.refresh_inherited(window, cx);

        // Initialize newly activated controls before drawing, as the HTTP
        // draft does, so their setup does not schedule another frame.
        self.url_state(window, cx);
        self.methods_state(window, cx);

        match self.section {
            GrpcSection::Message => drop(self.message_state(window, cx)),
            GrpcSection::Metadata => drop(self.metadata_state(window, cx)),
            GrpcSection::Auth => {
                self.auth_editor(window, cx)
                    .update(cx, |auth, cx| auth.prepare(window, cx));
            }
            GrpcSection::Definition => self.definition_inputs(window, cx),
            GrpcSection::Scripts => {
                self.script_editor(cx)
                    .update(cx, |scripts, cx| scripts.editor(window, cx));
            }
            GrpcSection::Settings => self.settings_inputs(window, cx),
        }

        // Load the services of a request opened with a URL or `.proto` file.
        if matches!(self.definition, DefinitionState::Idle) && self.current_source().is_some() {
            self.load_definition(false, window, cx);
        }
    }

    /// Puts the cursor in the URL with its text selected, as a browser's
    /// address bar does.
    pub fn focus_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.url_state(window, cx).focus_selected(window, cx);
    }

    pub(super) fn url_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VariableField {
        if let Some(url) = &self.url {
            return url.clone();
        }

        let url = VariableField::new(
            "Enter URL",
            self.request.url.clone(),
            self.variables.clone(),
            window,
            cx,
        );
        self._subscriptions
            .push(url.on_change_in(window, cx, |this, value, window, cx| {
                let tls = this.request.tls;
                this.request.url = value.to_string();
                this.request.tls = this.request.uses_tls();
                this.url_missing = false;
                this.schedule_reflection(window, cx);

                // A scheme typed in the URL switches the lock.
                if this.request.tls != tls {
                    this.redraw(cx);
                } else {
                    cx.notify();
                }
            }));
        self.url = Some(url.clone());

        url
    }

    pub(super) fn methods_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SelectState<MethodList>> {
        if let Some(methods) = &self.methods {
            return methods.clone();
        }

        let methods =
            cx.new(|cx| SelectState::new(method_list(&[]), None, window, cx).searchable(true));
        self._subscriptions.push(cx.subscribe_in(
            &methods,
            window,
            |this, _, event: &SelectEvent<MethodList>, _, cx| {
                let SelectEvent::Confirm(Some(path)) = event else {
                    return;
                };

                if this.request.method != *path {
                    this.request.method = path.clone();
                    this.redraw(cx);
                }
            },
        ));
        self.methods = Some(methods.clone());
        self.refresh_methods(window, cx);

        methods
    }

    pub(super) fn message_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VariableEditor {
        if let Some(message) = &self.message {
            return message.clone();
        }

        let message = VariableEditor::new(
            "json",
            "Compose message",
            self.request.message.clone(),
            self.variables.clone(),
            window,
            cx,
        );
        self._subscriptions
            .push(message.on_change(cx, |this, value, cx| {
                this.message_json_valid = serde_json::from_str::<serde_json::Value>(&value).is_ok();
                this.request.message = value.to_string();
                if let Call::Open { send_error, .. } = &mut this.call {
                    *send_error = None;
                }
                cx.notify();
            }));
        self.message_json_valid =
            serde_json::from_str::<serde_json::Value>(&self.request.message).is_ok();
        self.message = Some(message.clone());

        message
    }

    pub(super) fn metadata_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<RequestFields> {
        if let Some(metadata) = &self.metadata {
            return metadata.clone();
        }

        let scope = self.variables.clone();
        let metadata = cx.new(|cx| {
            RequestFields::new("metadata", &self.request.metadata, &[], scope, window, cx)
        });
        self._subscriptions.push(cx.subscribe_in(
            &metadata,
            window,
            |this, _, event: &FieldsChanged, window, cx| {
                let count = Field::enabled(&this.request.metadata).count();
                this.request.metadata = event.0.clone();
                // Servers may require credentials to answer reflection.
                this.schedule_reflection(window, cx);

                // The Metadata tab shows the count.
                if Field::enabled(&this.request.metadata).count() != count {
                    this.redraw(cx);
                } else {
                    cx.notify();
                }
            },
        ));
        self.metadata = Some(metadata.clone());

        metadata
    }

    /// Open the Scripts section at a line of a phase's script, counting from 1.
    fn show_script_line(
        &mut self,
        phase: ScriptPhase,
        line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.section = GrpcSection::Scripts;
        self.prepare(window, cx);
        self.script_editor(cx)
            .update(cx, |scripts, cx| scripts.show_line(phase, line, window, cx));
        self.redraw(cx);
    }

    pub(crate) fn script_editor(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Entity<ScriptEditor<GrpcScripts>> {
        if let Some(scripts) = &self.scripts {
            return scripts.clone();
        }

        let scripts =
            cx.new(|_| ScriptEditor::new(self.request.scripts.clone(), ScriptTarget::Request));
        self._subscriptions.push(cx.subscribe(
            &scripts,
            |this, _, event: &ScriptsChanged<GrpcScripts>, cx| {
                let count = this.script_count();
                this.request.scripts = event.0.clone();

                // The Scripts tab shows the count.
                if this.script_count() != count {
                    this.redraw(cx);
                } else {
                    cx.notify();
                }
            },
        ));
        self.scripts = Some(scripts.clone());

        scripts
    }

    /// How many of the call's scripts are written.
    pub(super) fn script_count(&self) -> usize {
        let scripts = &self.request.scripts;

        [
            &scripts.before_invoke,
            &scripts.on_message,
            &scripts.after_response,
        ]
        .into_iter()
        .filter(|script| !script.is_empty())
        .count()
    }

    /// Quote what has focus in the agent's message: the selection in the
    /// server URL, the message, a script or the response, or the whole call.
    fn add_to_agent(&mut self, _: &AddToAgent, window: &mut Window, cx: &mut Context<Self>) {
        let quote = self.quote(window, cx);
        let page = cx.entity_id();
        let status = quote
            .as_ref()
            .and_then(|_| self.response.read(cx).final_status());

        cite::dispatch_cite(
            quote,
            || {
                CiteOrigin::from_storage(
                    page,
                    &self.storage,
                    format!("gRPC {} {}", self.request.url, self.request.method),
                    status,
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
                .and_then(|message| message.quote(CiteSource::Message, Some("json"), window, cx))
        })
        .or_else(|| {
            self.scripts
                .as_ref()
                .and_then(|scripts| scripts.read(cx).quote(window, cx))
        })
        .or_else(|| self.response.read(cx).quote(window, cx))
        {
            return Some(quote);
        }

        // The messages and metadata received are selectable text.
        if let Some(quote) = cite::quote_selection(CiteSource::Response, window, cx) {
            return Some(quote);
        }

        let call = format!(
            "gRPC {} {}\n\n{}",
            self.request.url, self.request.method, self.request.message
        );
        Quote::of(CiteSource::Request, call.trim_end(), 0..0, None)
    }

    fn render_address(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let url_bar = self.url_bar(window, cx);
        let toggle = code_snippet::toggle_button(self.code_snippet.snippet.is_some(), cx);

        draft_address(
            "gRPC",
            &self.storage,
            Some(toggle.into_any_element()),
            url_bar,
            cx,
        )
    }

    fn render_configuration(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let content = match self.section {
            GrpcSection::Message => self.message_editor(window, cx),
            GrpcSection::Metadata => self.metadata_state(window, cx).into_any_element(),
            GrpcSection::Auth => self.auth_editor(window, cx).into_any_element(),
            GrpcSection::Definition => self.definition_tab(window, cx),
            GrpcSection::Scripts => self.script_editor(cx).into_any_element(),
            GrpcSection::Settings => self.settings_tab(window, cx),
        };

        draft::section_pane("grpc-section-content", self.section_tabs(cx), content)
    }
}

impl Render for GrpcDraft {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let request = draft::draft_layout(
            "grpc-draft",
            "grpc-message-response-split",
            &self.split,
            rems(20.),
            rems(14.),
            self.address.clone(),
            self.configuration.clone(),
            self.response.clone(),
            window,
        )
        .on_action(cx.listener(Self::add_to_agent));

        code_snippet::with_snippet(self, request.into_any_element(), cx)
    }
}
