use std::collections::BTreeMap;
use std::collections::HashMap;

use environment::{EnvironmentSession, VariableError, VariableResolver, VariableScopes};
use url::form_urlencoded;

use crate::{
    Auth, ExecutionInfo, Field, GrpcRequest, HttpRequest, LocalVariables, RequestScripts,
    WebSocketRequest,
};

/// How much text filling in variables may produce for a request with
/// scripts, which can set values of any size.
pub(crate) const SCRIPTED_OUTPUT_LIMIT: usize = 32 * 1024 * 1024;

/// A collection-variable snapshot and any failure to read its source.
pub struct RequestVariables {
    /// The values `{{name}}` resolves to.
    pub(crate) values: HashMap<String, String>,
    /// The scopes `values` come from, which scripts read and change.
    pub(crate) scopes: VariableScopes,
    pub(crate) session: Option<EnvironmentSession>,
    pub(crate) collection_scripts: Result<RequestScripts, String>,
    /// What requests that inherit their authorization send.
    pub(crate) collection_auth: Auth,
    pub(crate) environment_error: Option<String>,
    /// Values `{{$name}}` resolves to instead of generating new ones, set by
    /// a gRPC call's Before invoke script for the whole call.
    pub(crate) generated: BTreeMap<String, String>,
    pub(crate) iteration_data: BTreeMap<String, serde_json::Value>,
    pub(crate) info: ExecutionInfo,
    pub(crate) locals: Option<LocalVariables>,
}

impl RequestVariables {
    /// Environment values without a session.
    pub fn new(mut values: HashMap<String, String>, environment_error: Option<String>) -> Self {
        if environment_error.is_some() {
            values.clear();
        }
        let scopes = VariableScopes {
            environment: values
                .into_iter()
                .map(|(name, value)| (name, Some(value)))
                .collect(),
            ..Default::default()
        };

        Self::from_scopes(scopes, environment_error, None)
    }

    /// Run the collection's scripts before the request's own script in each
    /// phase. A failure to read them stops the send before any script runs.
    pub fn with_collection_scripts(mut self, scripts: Result<RequestScripts, String>) -> Self {
        self.collection_scripts = scripts;
        self
    }

    /// Fill `{{name}}` with these values for this send, over every scope,
    /// as a pre-request script's `pm.variables.set` does. A flow fills a
    /// request's variables from its block's inputs this way.
    pub fn with_local_values(mut self, values: impl IntoIterator<Item = (String, String)>) -> Self {
        let locals = self.locals.get_or_insert_with(LocalVariables::default);
        let mut current = locals.get();
        for (name, value) in values {
            self.values.insert(name.clone(), value.clone());
            current.insert(name, value);
        }
        locals.set(current);

        self
    }

    /// Values of a Collection Runner's data file row. `{{name}}` prefers them
    /// to every scope, and scripts read them with `pm.iterationData`, typed
    /// as a JSON file gives them.
    pub fn with_iteration_data(mut self, data: BTreeMap<String, serde_json::Value>) -> Self {
        self.iteration_data = data;
        self
    }

    /// What `pm.info` tells the request's scripts.
    pub fn with_info(mut self, info: ExecutionInfo) -> Self {
        self.info = info;
        self
    }

    /// Start with the `pm.variables` values that earlier requests left in
    /// `locals`, and leave this request's there once each phase succeeds.
    pub fn with_local_variables(mut self, locals: LocalVariables) -> Self {
        self.locals = Some(locals);
        self
    }

    /// Requests that inherit their authorization send the collection's.
    pub fn with_collection_auth(mut self, auth: Auth) -> Self {
        self.collection_auth = auth;
        self
    }

    /// The authorization a request sends: its own, or its collection's
    /// when it inherits it, with only the fields that sending uses.
    pub fn effective_auth(&self, auth: &Auth) -> Auth {
        match auth {
            Auth::Inherit => self.collection_auth.sending(),
            auth => auth.sending(),
        }
    }

    /// Read the collection's variables and the active environment with the
    /// session's changes over them, and the session's globals. Session
    /// values still resolve when a file could not be read.
    pub fn with_environment_session(
        collection: HashMap<String, String>,
        environment: HashMap<String, String>,
        environment_error: Option<String>,
        session: EnvironmentSession,
    ) -> Self {
        let scopes = if environment_error.is_some() {
            session.scopes(HashMap::new(), HashMap::new())
        } else {
            session.scopes(collection, environment)
        };

        Self::from_scopes(scopes, environment_error, Some(session))
    }

    fn from_scopes(
        mut scopes: VariableScopes,
        environment_error: Option<String>,
        session: Option<EnvironmentSession>,
    ) -> Self {
        // `{{$name}}` generates a value unless a script sets one for the send.
        scopes.retain(|name| !name.starts_with('$'));

        Self {
            values: scopes.values(),
            scopes,
            session,
            collection_scripts: Ok(RequestScripts::default()),
            collection_auth: Auth::Inherit,
            environment_error,
            generated: BTreeMap::new(),
            iteration_data: BTreeMap::new(),
            info: ExecutionInfo::default(),
            locals: None,
        }
    }

    /// Resolve where a gRPC request connects: its URL and metadata. The
    /// message is left as written.
    pub fn resolve_grpc_target(&self, request: &GrpcRequest) -> Result<GrpcRequest, String> {
        self.resolve_grpc(request, false)
            .map(|(request, _)| request)
    }

    /// The URL and metadata a gRPC request connects with, as a key that
    /// changes when its variables point at another server. Generated
    /// variables such as `{{$guid}}` stay as written, since they differ on
    /// every use, unless a Before invoke script set them for the call.
    pub fn grpc_target_key(&self, request: &GrpcRequest) -> Option<Vec<String>> {
        // Servers may require credentials to answer reflection.
        let auth = self.effective_auth(&request.auth).texts();
        let texts = std::iter::once(request.url.as_str())
            .chain(Field::enabled(&request.metadata).flat_map(|(key, value)| [key, value]))
            .chain(auth.iter().map(String::as_str));
        let mut resolver = self.target_resolver(texts.clone());

        texts.map(|text| resolver.resolve(text).ok()).collect()
    }

    /// The URL, parameters, headers, authorization and settings a WebSocket
    /// connects with, resolved as connecting resolves them, so it changes
    /// when an edit or a variable changes where or how it connects. The
    /// message is left out. Generated variables such as `{{$guid}}` stay as
    /// written, since they differ on every use. None when a variable that
    /// connecting uses cannot be resolved.
    pub fn websocket_target(&self, request: &WebSocketRequest) -> Option<WebSocketRequest> {
        let auth = self.effective_auth(&request.auth).texts();
        let texts = std::iter::once(request.url.as_str())
            .chain(Field::enabled(&request.query).flat_map(|(key, value)| [key, value]))
            .chain(Field::enabled(&request.headers).flat_map(|(key, value)| [key, value]))
            .chain(auth.iter().map(String::as_str));
        let mut resolver = self.target_resolver(texts);
        let request = WebSocketRequest {
            message: String::new(),
            ..request.clone()
        };

        self.resolve_websocket_with(&request, &mut resolver).ok()
    }

    /// A resolver that keeps the generated variables of `texts` that no
    /// script set as written.
    fn target_resolver<'a>(&self, texts: impl Iterator<Item = &'a str>) -> VariableResolver<'_> {
        let mut resolver = self.resolver();

        for text in texts {
            crate::request_url::for_each_template_part(text, |part| {
                if let crate::request_url::TemplatePart::Reference { inner, .. } = part {
                    let name = inner.trim();
                    if name.starts_with('$') && !self.generated.contains_key(name) {
                        resolver.override_generated(name.to_owned(), format!("{{{{{name}}}}}"));
                    }
                }
            });
        }

        resolver
    }

    /// Resolve the URL, metadata and, with `message`, the message of a call
    /// together, so a generated value such as `{{$guid}}` is the same in each.
    /// Also returns the generated values, which the call's later scripts see.
    /// Later stream messages resolve with `resolve_text`.
    pub(crate) fn resolve_grpc(
        &self,
        request: &GrpcRequest,
        message: bool,
    ) -> Result<(GrpcRequest, HashMap<String, String>), String> {
        let mut resolver = self.resolver();
        let mut resolve = |text: &str| {
            resolver
                .resolve(text)
                .map_err(|error| describe_error(error, self.environment_error.as_deref()))
        };
        let mut request = request.clone();
        request.url = resolve(&request.url)?;
        resolve_fields(&mut request.metadata, &mut resolve)?;

        request.auth = self.effective_auth(&request.auth);
        if request.auth.overridden_by_metadata(&request.metadata) {
            request.auth = Auth::None;
        }
        request.auth.resolve_with(&mut resolve)?;

        if message {
            request.message = resolve(&request.message)?;
        }

        Ok((request, resolver.generated_values().clone()))
    }

    /// A resolver that keeps the values a Before invoke script generated or set.
    fn resolver(&self) -> VariableResolver<'_> {
        let mut resolver = VariableResolver::new(&self.values);

        for (name, value) in &self.generated {
            resolver.override_generated(name.clone(), value.clone());
        }

        resolver
    }

    /// Fill in the `{{variables}}` of every field of `request`.
    pub fn resolve(&self, request: &HttpRequest) -> Result<HttpRequest, String> {
        let mut resolver = VariableResolver::new(&self.values);

        if !request.scripts.is_empty() {
            resolver.limit_output(SCRIPTED_OUTPUT_LIMIT);
        }
        // As in a send, a pre-request script's values for `{{$name}}`
        // replace generated ones.
        if !request.scripts.pre_request.trim().is_empty() {
            for (name, value) in &self.values {
                if name.starts_with('$') {
                    resolver.override_generated(name.clone(), value.clone());
                }
            }
        }

        request
            .clone()
            .resolve_with(&mut resolver)
            .map_err(|error| describe_error(error, self.environment_error.as_deref()))
    }

    /// Resolve the URL, parameters and headers a WebSocket connects with.
    pub(crate) fn resolve_websocket(
        &self,
        request: &WebSocketRequest,
    ) -> Result<WebSocketRequest, String> {
        let mut resolver = VariableResolver::new(&self.values);

        self.resolve_websocket_with(request, &mut resolver)
            .map_err(|error| describe_error(error, self.environment_error.as_deref()))
    }

    fn resolve_websocket_with(
        &self,
        request: &WebSocketRequest,
        resolver: &mut VariableResolver<'_>,
    ) -> Result<WebSocketRequest, VariableError> {
        let mut request = request.clone();
        request.auth = self.effective_auth(&request.auth);
        request.url = resolve_url(&request.url, resolver)?;
        resolve_query_headers_auth(
            &request.url,
            &mut request.query,
            &mut request.headers,
            &mut request.auth,
            resolver,
        )?;

        Ok(request)
    }

    /// Resolve one outgoing WebSocket or gRPC stream message. Other generated
    /// values are new for each message.
    pub(crate) fn resolve_text(&self, text: &str) -> Result<String, String> {
        self.resolver()
            .resolve(text)
            .map_err(|error| describe_error(error, self.environment_error.as_deref()))
    }
}

/// An unknown variable is most likely missing because its environment could
/// not be read, so report that instead.
pub(crate) fn describe_error(error: VariableError, environment_error: Option<&str>) -> String {
    if let VariableError::Unknown(name) = &error
        && !name.starts_with('$')
        && let Some(message) = environment_error
    {
        return message.to_owned();
    }

    error.to_string()
}

/// The URL a request to `path` is sent to, without its query: its
/// `{{variables}}` and `:name` path variables filled as sending fills them,
/// with the values scripts `generated` or set for `{{$name}}`. Only the scheme,
/// host and path decide cookies, so a query variable that is not set yet does
/// not matter. None when another variable cannot be resolved.
pub(crate) fn sent_url(
    path: &str,
    path_variables: &[(String, String)],
    values: &HashMap<String, String>,
    generated: &BTreeMap<String, String>,
) -> Option<String> {
    let mut resolver = VariableResolver::new(values);
    resolver.limit_output(SCRIPTED_OUTPUT_LIMIT);

    let overrides = generated
        .iter()
        .chain(values.iter().filter(|(name, _)| name.starts_with('$')));
    for (name, value) in overrides {
        resolver.override_generated(name.clone(), value.clone());
    }

    let path = &path[..query_start(path)];
    let url = resolve_url(path, &mut resolver).ok()?;
    let path = crate::request_url::fill_path_variables(&url, path_variables, |value| {
        resolver.resolve(value)
    })
    .ok()?;

    Some(
        HttpRequest {
            path,
            ..HttpRequest::default()
        }
        .prepare_for_send()
        .path,
    )
}

/// Where the URL's query or fragment starts, outside its `{{variables}}`.
fn query_start(url: &str) -> usize {
    let mut index = 0;

    while let Some(offset) = url[index..].find(['?', '#', '{']) {
        let at = index + offset;

        if url[at..].starts_with("{{") {
            let Some(end) = url[at + 2..].find("}}") else {
                return url.len();
            };
            index = at + 2 + end + 2;
        } else if url[at..].starts_with('{') {
            index = at + 1;
        } else {
            return at;
        }
    }

    url.len()
}

impl HttpRequest {
    /// Resolve a send snapshot, preserving the saved request and editable draft.
    pub fn resolve_variables(
        &self,
        values: &HashMap<String, String>,
    ) -> Result<Self, VariableError> {
        self.clone()
            .resolve_with(&mut VariableResolver::new(values))
    }

    /// The request as it is sent, with its variables filled in. The body's
    /// are filled in after `prepare_for_send`, so a GET or HEAD body, which
    /// is not sent, needs no values. With `body_changed`, raw text that a
    /// script set is filled in even without references, so its size counts
    /// toward the output limit.
    pub(crate) fn resolve_for_send(
        self,
        resolver: &mut VariableResolver<'_>,
        body_changed: bool,
    ) -> Result<Self, VariableError> {
        let mut request = self.resolve_head(resolver)?.prepare_for_send();
        request.resolve_body(resolver, body_changed)?;

        Ok(request)
    }

    fn resolve_with(self, resolver: &mut VariableResolver<'_>) -> Result<Self, VariableError> {
        let mut request = self.resolve_head(resolver)?;
        request.resolve_body(resolver, false)?;

        Ok(request)
    }

    /// Fill in the URL, headers, query and authorization.
    fn resolve_head(self, resolver: &mut VariableResolver<'_>) -> Result<Self, VariableError> {
        let mut request = self;
        // Fill path variables only where the resolved URL is sent, so a value
        // after a fragment is not resolved either.
        let path = resolve_url(&request.path, resolver)?;
        request.path =
            crate::request_url::fill_path_variables(&path, &request.path_variables, |value| {
                resolver.resolve(value)
            })?;
        resolve_query_headers_auth(
            &request.path,
            &mut request.query,
            &mut request.headers,
            &mut request.auth,
            resolver,
        )?;

        Ok(request)
    }

    fn resolve_body(
        &mut self,
        resolver: &mut VariableResolver<'_>,
        body_changed: bool,
    ) -> Result<(), VariableError> {
        if let Some(body) = &mut self.body {
            body.map_texts(body_changed, |text| resolver.resolve(text))?;
        }

        Ok(())
    }
}

fn resolve_query_headers_auth(
    url: &str,
    query: &mut Vec<Field>,
    headers: &mut Vec<Field>,
    auth: &mut Auth,
    resolver: &mut VariableResolver<'_>,
) -> Result<(), VariableError> {
    resolve_fields(headers, &mut |text| resolver.resolve(text))?;
    resolve_fields(query, &mut |text| resolver.resolve(text))?;

    if auth.overridden_by(url, query, headers) {
        *auth = Auth::None;
    }
    auth.resolve_with(|text| resolver.resolve(text))
}

fn resolve_fields<E>(
    fields: &mut Vec<Field>,
    resolve: &mut impl FnMut(&str) -> Result<String, E>,
) -> Result<(), E> {
    fields.retain(|field| field.enabled);

    for field in fields {
        field.key = resolve(&field.key)?;
        field.value = resolve(&field.value)?;
    }

    Ok(())
}

/// Resolve a URL's `{{variables}}`. In the query, a variable's value is
/// encoded so it stays within its key or value; the text around it is sent as
/// written. A fragment is not sent, including one a variable introduces: the
/// rest of the path after that variable is dropped, its query is not.
fn resolve_url(text: &str, resolver: &mut VariableResolver<'_>) -> Result<String, VariableError> {
    let mut remaining = text.split('#').next().unwrap_or_default();
    let mut resolved = String::new();
    let mut in_query = false;

    loop {
        let start = remaining.find("{{").unwrap_or(remaining.len());
        let (literal, rest) = remaining.split_at(start);

        match literal.split_once('?') {
            Some((path, query)) if !in_query => {
                resolved.push_str(&resolver.resolve(path)?);
                // A whole-URL variable may have started the query already.
                resolved.push(if resolved.contains('?') { '&' } else { '?' });
                resolved.push_str(&resolver.resolve(query)?);
                in_query = true;
            }
            _ => resolved.push_str(&resolver.resolve(literal)?),
        }

        if rest.is_empty() {
            return Ok(resolved);
        }

        let end = rest[2..]
            .find("}}")
            .map(|end| end + 4)
            .ok_or(VariableError::Unclosed)?;
        let reference = &rest[..end];
        let value = resolver.resolve(reference)?;
        remaining = &rest[end..];

        if in_query && !reference.starts_with("{{!") {
            resolved.extend(form_urlencoded::byte_serialize(value.as_bytes()));
        } else if let Some((before_fragment, _)) = value.split_once('#') {
            resolved.push_str(before_fragment);

            // Unsent references are not resolved or validated.
            match remaining.find('?') {
                Some(query) if !in_query => remaining = &remaining[query..],
                _ => return Ok(resolved),
            }
        } else {
            resolved.push_str(&value);
        }
    }
}
