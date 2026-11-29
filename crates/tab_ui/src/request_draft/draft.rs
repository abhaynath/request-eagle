use std::collections::{HashMap, HashSet};

use super::controls::{VariableEditor, VariableField, draft_address};
use super::execution::Exchange;
use super::fields::{FieldsChanged, RequestFields, SendCookiesChanged};
use super::json_body::JsonBody;
use super::path_variables::{PathVariableChanged, PathVariables};
use crate::cite::{self, AddToAgent, CiteOrigin, CiteSource, Quote};
use crate::code_snippet::{self, SnippetDraft, SnippetPanel};
use crate::draft::{self, CachedView};
use crate::response_view::{ResponseContent, ResponseView};
use crate::{
    Environments, RequestSent,
    auth_editor::{AuthChanged, AuthEditor, AuthTarget, Inherited},
    script_editor::{ScriptEditor, ScriptTarget, ScriptsChanged},
    storage::Storage,
    variables::VariableScope,
};
use collection::SavedLocation;
use environment::EnvironmentSessions;
use gpui_kit::component::resizable::ResizableState;
use gpui_kit::component::{input::InputState, notification::Notification, *};
use gpui_kit::{prelude::FluentBuilder as _, *};
use request::{Auth, Body, Field, HttpRequest, Method, RawLanguage, ScriptPhase};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequestSection {
    Params,
    Auth,
    Headers,
    Body,
    Scripts,
    Settings,
}

/// An editable HTTP request snapshot owned by one tab, independent of collection storage.
pub struct RequestDraft {
    pub storage: Storage,
    pub request: HttpRequest,
    saved_request: HttpRequest,
    pub(crate) url: Option<VariableField>,
    /// Whether Send found no URL to send. The URL says so until it is edited.
    pub(super) url_missing: bool,
    pub(crate) section: RequestSection,
    /// The URL's query parameters.
    pub(super) params: Option<Entity<RequestFields>>,
    pub(super) path_variables: Option<Entity<PathVariables>>,
    /// The values given to path variables in this tab. A value stays while
    /// its variable is out of the URL, so it returns with the variable.
    path_values: Vec<(String, String)>,
    pub(super) headers: Option<Entity<RequestFields>>,
    pub(super) generated_headers: Vec<(String, String)>,
    /// The Cookie header that the cookie jar adds, while it has cookies for
    /// the request.
    pub(super) jar_cookies: Option<String>,
    pub(super) auth: Option<Entity<AuthEditor>>,
    /// The collection's authorization, which the request sends while it
    /// inherits it. Read again when the tab is shown.
    pub(super) inherited: Option<Inherited>,
    /// The editors of each body type, kept while another type is chosen.
    pub(super) body: Option<VariableEditor>,
    pub(super) form: Option<Entity<RequestFields>>,
    pub(super) parts: Option<Entity<RequestFields>>,
    pub(super) body_file: Option<Entity<InputState>>,
    pub(super) body_json: JsonBody,
    pub(super) body_task: Option<Task<()>>,
    pub(crate) scripts: Option<Entity<ScriptEditor>>,
    pub(super) timeout: Option<Entity<InputState>>,
    pub(super) variables: Entity<VariableScope>,
    pub(super) variable_sessions: EnvironmentSessions,
    pub(super) response: Entity<ResponseView>,
    split: Entity<ResizableState>,
    /// The request as a cURL command, beside it while open.
    pub(super) code_snippet: SnippetPanel<Self>,
    pub(super) exchange: Exchange,
    /// The executor of the last request, which the next one reuses while the
    /// preferences stay the same.
    pub(super) executor: Option<(request::RequestPreferences, request::RequestExecutor)>,
    address: Entity<CachedView<Self>>,
    configuration: Entity<CachedView<Self>>,
    pub(super) _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RequestSent> for RequestDraft {}

impl SnippetDraft for RequestDraft {
    type Request = HttpRequest;
    const PROGRAM: &'static str = "cURL";

    fn request(&self) -> &HttpRequest {
        &self.request
    }

    fn command(&self, values: &HashMap<String, String>, cx: &App) -> String {
        HttpRequest {
            auth: self.effective_auth(),
            ..self.sent_request()
        }
        .curl_command(
            values,
            super::execution::active_jar(cx).as_ref(),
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
        self.notify_address(cx);
        cx.notify();
    }
}

impl RequestDraft {
    /// Variables resolve from the request's collection environment, its
    /// session values and the active global environment.
    pub fn new(
        mut request: HttpRequest,
        storage: Storage,
        sessions: EnvironmentSessions,
        environments: Option<Entity<Environments>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (variables, env_sub) = draft::variable_scope(&storage, &sessions, environments, cx);
        let mut subscriptions: Vec<_> = env_sub.into_iter().collect();
        // Other tabs, the cookies page and settings change the cookies shown
        // among the generated headers.
        subscriptions.push(cx.observe_global::<crate::Cookies>(Self::refresh_generated_headers));
        subscriptions
            .push(cx.observe_global::<preferences::Preferences>(Self::refresh_generated_headers));

        // Unlike the editors, these views do not install window listeners or
        // notify while they are created, so unvisited tabs can own them.
        let owner = cx.weak_entity();
        let script_owner = owner.clone();
        let response = cx.new(|cx| {
            ResponseView::new(cx)
                .citable()
                .on_show_script_line(move |phase, line, window, cx| {
                    let _ = script_owner.update(cx, |draft, cx| {
                        draft.show_script_line(phase, line, window, cx)
                    });
                })
        });
        let split = cx.new(|_| ResizableState::default());
        let address = CachedView::new(owner.clone(), Self::render_address, cx);
        let configuration = CachedView::new(owner, Self::render_configuration, cx);
        request.inline_query();

        Self {
            storage,
            generated_headers: super::execution::generated_headers(&request, &request.auth),
            jar_cookies: None,
            auth: None,
            inherited: None,
            path_values: request.path_variables.clone(),
            saved_request: request.clone(),
            request,
            url: None,
            url_missing: false,
            section: RequestSection::Headers,
            params: None,
            path_variables: None,
            headers: None,
            body: None,
            form: None,
            parts: None,
            body_file: None,
            body_json: JsonBody::Empty,
            body_task: None,
            scripts: None,
            timeout: None,
            variables,
            variable_sessions: sessions,
            response,
            split,
            code_snippet: SnippetPanel::default(),
            exchange: Exchange::Idle,
            executor: None,
            address,
            configuration,
            _subscriptions: subscriptions,
        }
    }

    /// The request as it is sent, with its body's files found from the
    /// collection.
    pub(super) fn sent_request(&self) -> HttpRequest {
        let mut request = self.request.clone();
        if let (Some(body), Some(location)) = (&mut request.body, self.storage.location()) {
            *body = body.resolved_from(&location.collection);
        }

        request
    }

    /// The authorization the request sends: its own, or its collection's
    /// while it inherits it.
    pub(super) fn effective_auth(&self) -> Auth {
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
            self.refresh_generated_headers(cx);
        }
    }

    pub(super) fn auth_editor(&mut self, cx: &mut Context<Self>) -> Entity<AuthEditor> {
        if let Some(auth) = &self.auth {
            return auth.clone();
        }

        let inherited = self.inherited.clone();
        let auth = cx.new(|cx| {
            let mut editor = AuthEditor::new(
                self.request.auth.clone(),
                AuthTarget::Http,
                self.variables.clone(),
            );
            editor.set_inherited(inherited, cx);
            editor
        });
        self._subscriptions
            .push(cx.subscribe(&auth, |this, _, event: &AuthChanged, cx| {
                this.request.auth = event.0.clone();
                this.refresh_generated_headers(cx);
                cx.notify();
            }));
        self.auth = Some(auth.clone());

        auth
    }

    /// A name given before the request is saved is an unsaved change too.
    pub fn is_dirty(&self) -> bool {
        self.request != self.saved_request || self.storage.is_dirty()
    }

    /// The query parameters and path variables in the URL.
    pub(super) fn params_count(&self) -> usize {
        request::query_params(&self.request.path).len()
            + path_variable_names(&self.request.path).len()
    }

    /// Redraw the cached URL bar for a change that did not come from its input.
    pub(super) fn notify_address(&self, cx: &mut Context<Self>) {
        self.address.update(cx, |_, cx| cx.notify());
    }

    /// Redraw the cached request sections for a change that did not come from
    /// their inputs.
    pub(super) fn notify_configuration(&self, cx: &mut Context<Self>) {
        self.configuration.update(cx, |_, cx| cx.notify());
    }

    /// Follow the saved request to its current file and name.
    pub fn set_location(&mut self, location: SavedLocation, cx: &mut Context<Self>) {
        let path = Some(location.environment_path());
        self.variables.update(cx, |scope, cx| {
            scope.set_path(path, &self.variable_sessions, cx)
        });

        self.storage = Storage::Saved(location);
        self.refresh_inherited(cx);
        self.notify_address(cx);
        cx.notify();
    }

    /// Name the request before it is saved.
    pub fn set_name(&mut self, name: SharedString, cx: &mut Context<Self>) {
        if let Storage::Unsaved { name: unsaved } = &mut self.storage {
            *unsaved = Some(name);
        }
        self.notify_address(cx);
        cx.notify();
    }

    /// Show the response, or the failure, that history kept for this request.
    pub fn show_recorded(
        &mut self,
        response: Option<request_history::Response>,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.response
            .update(cx, |view, cx| match (response, error) {
                (Some(response), _) => {
                    let content = ResponseContent::recorded(response);
                    view.finish(Ok(content), window, cx);
                }
                (None, Some(error)) => view.fail(error.into(), cx),
                (None, None) => {}
            });
    }

    pub fn mark_saved(&mut self, mut request: HttpRequest, cx: &mut Context<Self>) {
        request.inline_query();
        self.saved_request = request;
        cx.notify();
    }

    pub fn set_method(&mut self, method: Method, cx: &mut Context<Self>) {
        self.request.method = method;
        self.refresh_generated_headers(cx);

        if !self.supports_body() && self.section == RequestSection::Body {
            self.section = RequestSection::Headers;
        }

        cx.notify();
    }

    /// Replace the request with the one a pasted cURL command sends. Its
    /// scripts stay. A command that cannot be read is explained instead.
    pub(super) fn paste_curl(
        &mut self,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let request = match import::parse_curl(command) {
            Ok(request) => request,
            Err(error) => {
                window.push_notification(
                    Notification::error(error.to_string()).title("Could not import cURL"),
                    cx,
                );
                return;
            }
        };

        // The request keeps its scripts, and its authorization unless the
        // command has credentials.
        let auth = match request.auth {
            Auth::Inherit => std::mem::take(&mut self.request.auth),
            auth => auth,
        };
        self.request = HttpRequest {
            scripts: std::mem::take(&mut self.request.scripts),
            auth,
            ..request
        };
        self.url_missing = false;

        // The URL keeps focus. Path values given before belong to the replaced
        // request. The other editors are created again from the new request
        // when they are shown.
        self.path_values.clear();
        if let Some(url) = &self.url {
            let path = self.request.path.clone();
            url.input
                .update(cx, |url, cx| url.set_value(path, window, cx));
            url.completion
                .update(cx, |url, cx| url.set_path_variables(HashSet::new(), cx));
        }
        self.params = None;
        self.path_variables = None;
        self.headers = None;
        self.auth = None;
        self.body = None;
        self.form = None;
        self.parts = None;
        self.body_file = None;
        self.body_json = JsonBody::Empty;
        self.body_task = None;

        self.set_method(self.request.method, cx);
        self.prepare(window, cx);
        self.notify_address(cx);
    }

    /// Copies the request as a cURL command, with the variables that resolve
    /// filled in.
    pub fn copy_as_curl(&self, window: &mut Window, cx: &mut App) {
        code_snippet::copy(self, window, cx);
    }

    pub fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.variables.update(cx, |scope, cx| scope.changed(cx));
        self.refresh_inherited(cx);

        // Initialize newly activated controls before drawing. Their setup can
        // notify GPUI; doing it inside render schedules an unnecessary frame.
        self.url_state(window, cx);

        match self.section {
            RequestSection::Params => drop(self.params_state(window, cx)),
            RequestSection::Auth => {
                self.auth_editor(cx)
                    .update(cx, |auth, cx| auth.prepare(window, cx));
            }
            RequestSection::Headers => drop(self.headers_state(window, cx)),
            RequestSection::Body => self.body_state(window, cx),
            RequestSection::Scripts => {
                self.script_editor(cx)
                    .update(cx, |scripts, cx| scripts.editor(window, cx));
            }
            RequestSection::Settings => drop(self.timeout_state(window, cx)),
        }

        self.refresh_generated_headers(cx);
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

        // Unvisited tabs only need request data. Creating an InputState also
        // registers window and keystroke listeners, so wait until it is visible.
        let url = VariableField::new(
            "Enter URL or paste text",
            self.request.path.clone(),
            self.variables.clone(),
            window,
            cx,
        );
        let filled = filled_path_variables(&self.path_values);
        url.completion
            .update(cx, |url, cx| url.set_path_variables(filled, cx));
        self._subscriptions
            .push(url.on_change_in(window, cx, |this, value, window, cx| {
                this.request.path = value.to_string();
                this.url_missing = false;
                this.url_changed(window, cx);
            }));
        self.url = Some(url.clone());

        url
    }

    pub(super) fn script_editor(&mut self, cx: &mut Context<Self>) -> Entity<ScriptEditor> {
        self.scripts
            .get_or_insert_with(|| {
                let scripts = cx.new(|_| {
                    ScriptEditor::new(self.request.scripts.clone(), ScriptTarget::Request)
                });
                self._subscriptions.push(cx.subscribe(
                    &scripts,
                    |this, _, event: &ScriptsChanged, cx| {
                        this.request.scripts = event.0.clone();
                        cx.notify();
                    },
                ));

                scripts
            })
            .clone()
    }

    /// Open the Scripts section at a line of a phase's script, counting from 1.
    fn show_script_line(
        &mut self,
        phase: ScriptPhase,
        line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.section = RequestSection::Scripts;
        self.prepare(window, cx);
        self.script_editor(cx)
            .update(cx, |scripts, cx| scripts.show_line(phase, line, window, cx));
        cx.notify();
    }

    /// Show an edit of the URL in the Params tables.
    fn url_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let names = path_variable_names(&self.request.path);
        self.keep_path_values_in_url();

        if let Some(params) = &self.params {
            let values = request::query_params(&self.request.path);
            params.update(cx, |params, cx| params.set_values(&values, window, cx));
        }
        if let Some(table) = &self.path_variables {
            table.update(cx, |table, cx| {
                table.set_names(&names, &self.path_values, window, cx)
            });
        }

        self.refresh_generated_headers(cx);
        cx.notify();
    }

    /// Write the Params table's rows that are sent into the URL's query, and
    /// keep those switched off beside it.
    fn set_query(&mut self, params: &[Field], window: &mut Window, cx: &mut Context<Self>) {
        let path = request::with_query_params(&self.request.path, &Field::pairs(params));
        let off: Vec<_> = params
            .iter()
            .filter(|param| !param.enabled)
            .cloned()
            .collect();
        if path == self.request.path && off == self.request.query {
            return;
        }

        if path != self.request.path {
            if let Some(url) = &self.url {
                url.input
                    .update(cx, |url, cx| url.set_value(path.clone(), window, cx));
            }
            self.request.path = path;
            self.url_missing = false;

            self.refresh_generated_headers(cx);
            self.notify_address(cx);
        }
        self.request.query = off;
        cx.notify();
    }

    /// Send and save the values of the path variables in the URL.
    fn keep_path_values_in_url(&mut self) {
        let names = path_variable_names(&self.request.path);
        self.request.path_variables = self
            .path_values
            .iter()
            .filter(|(name, _)| names.contains(name))
            .cloned()
            .collect();
    }

    /// Keep a value typed in the Path Variables table. Its variable is in
    /// the URL, since the table shows only those.
    fn set_path_value(&mut self, changed: &PathVariableChanged, cx: &mut Context<Self>) {
        let PathVariableChanged { name, value } = changed;
        let known = self.path_values.iter().position(|(known, _)| known == name);

        match known {
            Some(index) if value.is_empty() => {
                self.path_values.remove(index);
            }
            Some(index) => self.path_values[index].1 = value.clone(),
            None if !value.is_empty() => self.path_values.push((name.clone(), value.clone())),
            None => {}
        }

        self.keep_path_values_in_url();
        // The filled path decides which cookies the jar sends.
        self.refresh_generated_headers(cx);

        let filled = filled_path_variables(&self.path_values);
        if let Some(url) = &self.url {
            url.completion
                .update(cx, |url, cx| url.set_path_variables(filled, cx));
        }
        cx.notify();
    }

    fn headers_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<RequestFields> {
        if let Some(headers) = &self.headers {
            return headers.clone();
        }

        let scope = self.variables.clone();
        let headers = cx.new(|cx| {
            RequestFields::new(
                "headers",
                &self.request.headers,
                &self.generated_headers,
                scope,
                window,
                cx,
            )
            .with_jar_cookies(
                self.jar_cookies.as_deref(),
                self.request.settings.send_cookies,
            )
        });
        self._subscriptions.push(
            cx.subscribe(&headers, |this, _, event: &FieldsChanged, cx| {
                this.request.headers = event.0.clone();
                this.refresh_generated_headers(cx);
                cx.notify();
            }),
        );
        self._subscriptions.push(cx.subscribe(
            &headers,
            |this, _, SendCookiesChanged(sent), cx| {
                this.request.settings.send_cookies = *sent;
                cx.notify();
            },
        ));
        self.headers = Some(headers.clone());

        headers
    }

    fn params_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<RequestFields>, Entity<PathVariables>) {
        if let (Some(params), Some(path_variables)) = (&self.params, &self.path_variables) {
            return (params.clone(), path_variables.clone());
        }

        let scope = self.variables.clone();
        // The URL holds the parameters that are sent; those switched off are
        // kept beside it.
        let values: Vec<_> = request::query_params(&self.request.path)
            .into_iter()
            .map(Field::from)
            .chain(
                self.request
                    .query
                    .iter()
                    .filter(|param| !param.enabled)
                    .cloned(),
            )
            .collect();
        let params = cx.new(|cx| {
            RequestFields::new("params", &values, &[], scope.clone(), window, cx)
                .with_keyless_rows()
        });
        self._subscriptions.push(cx.subscribe_in(
            &params,
            window,
            |this, _, event: &FieldsChanged, window, cx| this.set_query(&event.0, window, cx),
        ));

        let names = path_variable_names(&self.request.path);
        let path_variables =
            cx.new(|cx| PathVariables::new(&names, &self.path_values, scope, window, cx));
        self._subscriptions.push(cx.subscribe(
            &path_variables,
            |this, _, event: &PathVariableChanged, cx| this.set_path_value(event, cx),
        ));

        self.params = Some(params.clone());
        self.path_variables = Some(path_variables.clone());

        (params, path_variables)
    }

    /// The Query Params table, and the Path Variables table when the URL has
    /// `:name` segments.
    fn params(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (params, path_variables) = self.params_state(window, cx);
        let label = |text: &'static str| {
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(cx.theme().muted_foreground)
                .child(text)
        };

        v_flex()
            .gap_4()
            .child(v_flex().gap_2().child(label("Query Params")).child(params))
            .when(!path_variables.read(cx).is_empty(), |this| {
                this.child(
                    v_flex()
                        .gap_2()
                        .child(label("Path Variables"))
                        .child(path_variables),
                )
            })
            .into_any_element()
    }

    /// Quote what has focus in the agent's message: the selection in the
    /// URL, the body, a script or the response, or the whole request.
    fn add_to_agent(&mut self, _: &AddToAgent, window: &mut Window, cx: &mut Context<Self>) {
        let quote = self.quote(window, cx);
        let page = cx.entity_id();
        let status = quote.as_ref().and_then(|_| self.response.read(cx).status());

        cite::dispatch_cite(
            quote,
            || {
                CiteOrigin::from_storage(
                    page,
                    &self.storage,
                    format!("{} {}", self.request.method.as_str(), self.request.path),
                    status,
                    self.is_dirty(),
                )
            },
            window,
            cx,
        );
    }

    fn quote(&self, window: &mut Window, cx: &mut App) -> Option<Quote> {
        let body_language = match &self.request.body {
            Some(Body::Raw {
                language: RawLanguage::Json,
                ..
            }) => Some("json"),
            Some(Body::Raw {
                language: RawLanguage::Xml,
                ..
            }) => Some("xml"),
            _ => None,
        };

        if let Some(quote) = cite::quote_input(
            self.url.as_ref().map(|url| &url.input),
            CiteSource::Url,
            window,
            cx,
        )
        .or_else(|| {
            self.body
                .as_ref()
                .and_then(|body| body.quote(CiteSource::RequestBody, body_language, window, cx))
        })
        .or_else(|| {
            self.scripts
                .as_ref()
                .and_then(|scripts| scripts.read(cx).quote(window, cx))
        }) {
            return Some(quote);
        }

        if self.response.read(cx).contains_focus(window, cx)
            && let Some(quote) = self
                .response
                .update(cx, |response, cx| response.quote(window, cx))
        {
            return Some(quote);
        }

        Quote::of(
            CiteSource::Request,
            &cite::http_message(&self.request),
            0..0,
            None,
        )
    }

    fn render_address(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let url_bar = self.url_bar(window, cx);
        let toggle = code_snippet::toggle_button(self.code_snippet.snippet.is_some(), cx);

        draft_address(
            "HTTP",
            &self.storage,
            Some(toggle.into_any_element()),
            url_bar,
            cx,
        )
    }

    fn render_configuration(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let content = match self.section {
            // The selected section tab already names the table.
            RequestSection::Headers => self.headers_state(window, cx).into_any_element(),
            RequestSection::Params => self.params(window, cx),
            RequestSection::Auth => self.auth_editor(cx).into_any_element(),
            RequestSection::Body => self.body(window, cx),
            RequestSection::Scripts => self.script_editor(cx).into_any_element(),
            RequestSection::Settings => self.settings(window, cx),
        };

        draft::section_pane("request-section-content", self.section_tabs(cx), content)
    }
}

/// The names of the URL's path variables, each once, in URL order.
fn path_variable_names(url: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();

    for (_, name) in request::path_variables(url) {
        if !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    }

    names
}

/// The path variables that are filled in when the request is sent.
fn filled_path_variables(values: &[(String, String)]) -> HashSet<String> {
    values
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(name, _)| name.clone())
        .collect()
}

impl Render for RequestDraft {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let request = draft::draft_layout(
            "request-draft",
            "request-response-split",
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
