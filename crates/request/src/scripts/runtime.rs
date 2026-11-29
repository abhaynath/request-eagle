use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use environment::{EnvironmentSession, VariableResolver};
use serde::Deserialize;
use serde_json::json;

use super::{
    ExecutionInfo, LocalVariables, ScriptPhase, ScriptReport,
    engine::{ScriptContext, TEXT_LIMIT, run, truncate},
    variables::Variables,
};
use crate::{
    Body, Execution, ExecutionError, ExecutionFailure, Field, FormPart, HttpRequest, HttpResponse,
    Method, RequestExecutor, RequestVariables, Response,
    variables::{SCRIPTED_OUTPUT_LIMIT, describe_error, sent_url},
};

/// A dropped request future also interrupts a script on the blocking pool.
pub(crate) struct Cancellation(pub Arc<AtomicBool>);

impl Cancellation {
    pub fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }
}

impl Drop for Cancellation {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// The HTTP request after a pre-request script changed it.
#[derive(Deserialize)]
struct HttpChanges {
    method: Method,
    url: String,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    /// The raw text the script set, which makes the body raw.
    body: Option<String>,
    body_changed: bool,
    /// The fields of a URL-encoded or multipart form after the script.
    fields: Option<Vec<(String, String)>>,
    parts: Option<Vec<FormPart>>,
}

/// State the pre-request phase hands to the post-response phase.
#[derive(Debug)]
pub(crate) struct ScriptState {
    pub variables: Variables,
    pub session: Option<EnvironmentSession>,
    /// Runs before the request's own post-response script.
    pub collection_post_response: String,
    /// Where the response came from, after redirects.
    pub response_url: Option<String>,
    pub info: ExecutionInfo,
    /// Where `pm.variables` carry over to the next request of a run.
    pub locals: Option<LocalVariables>,
}

/// The request as its pre-request scripts left it, with what they leave for
/// filling in its variables and for the post-response phase.
#[derive(Debug)]
pub(crate) struct ScriptedRequest {
    request: HttpRequest,
    state: ScriptState,
    reports: Vec<ScriptReport>,
    environment_error: Option<String>,
    /// Whether a pre-request script ran.
    scripted: bool,
    /// Whether a script set the body's text.
    body_changed: bool,
}

/// Run the collection's pre-request script, then the request's, which can
/// change the request and set variables.
pub(crate) async fn pre_request(
    mut request: HttpRequest,
    variables: RequestVariables,
    executor: RequestExecutor,
    cancelled: Arc<AtomicBool>,
) -> Result<ScriptedRequest, ExecutionFailure> {
    let RequestVariables {
        scopes,
        session,
        collection_scripts,
        environment_error,
        iteration_data,
        info,
        locals,
        ..
    } = variables;

    let collection = match collection_scripts {
        Ok(scripts) => scripts,
        Err(message) => {
            let mut report = ScriptReport::new(ScriptPhase::PreRequest);
            report.collection = true;
            report.error = Some(message.clone());
            return Err(ExecutionFailure {
                error: ExecutionError::Script { message },
                scripts: vec![report],
            });
        }
    };

    // Like Postman, the collection's script runs first and shares the
    // execution's variables with the request's own script.
    let scripts = active_scripts(collection.pre_request, request.scripts.pre_request.clone());
    let scripted = !scripts.is_empty();

    smol::unblock(move || {
        let mut reports = Vec::new();
        let mut state = ScriptState {
            variables: Variables {
                values: locals.as_ref().map(LocalVariables::get).unwrap_or_default(),
                scopes,
                data: iteration_data,
                ..Default::default()
            },
            session,
            collection_post_response: collection.post_response,
            response_url: None,
            info,
            locals,
        };

        // Scripts have no access to files, so they can keep or remove the
        // files the request attaches but not attach others.
        let attached: Vec<String> = match &request.body {
            Some(Body::Multipart { parts }) => parts
                .iter()
                .filter(|part| part.file)
                .map(|part| part.value.clone())
                .collect(),
            _ => Vec::new(),
        };

        let mut body_changed = false;
        for (collection, source) in scripts {
            let input = input(&request, &state, "prerequest");
            // Scripts read raw text only when they ask for it.
            let mut text = match &mut request.body {
                Some(Body::Raw { text, .. }) => Some(Bytes::from(std::mem::take(text))),
                _ => None,
            };
            let (output, mut report) = run::<HttpChanges>(
                &source,
                ScriptPhase::PreRequest,
                input,
                &mut text,
                None,
                ScriptContext {
                    executor: &executor,
                    session: state.session.as_ref(),
                    cancelled: cancelled.clone(),
                },
            );
            report.collection = collection;
            if let (Some(Body::Raw { text: raw, .. }), Some(text)) = (&mut request.body, text) {
                *raw = String::from_utf8(Vec::from(text)).expect("the text read from the body");
            }

            let Some(output) = output else {
                let message = report.error.clone().expect("failed script error");
                return Err(stopped(
                    reports,
                    report,
                    ExecutionError::Script { message },
                ));
            };
            if let Some(reason) = output.skip_reason {
                // Skipping is not failing: the script's pm.variables last.
                if let Some(locals) = &state.locals {
                    locals.set(output.variables.values.clone());
                }
                return Err(stopped(
                    reports,
                    report,
                    ExecutionError::Skipped { reason },
                ));
            }
            let changes = output.request;
            request.method = changes.method;
            request.path = changes.url;
            request.query = changes.query.into_iter().map(Field::from).collect();
            request.headers = changes.headers.into_iter().map(Field::from).collect();
            state.variables.update(output.variables);

            if changes.body_changed {
                body_changed = true;
                // A body that was not raw becomes raw JSON, as one added to
                // a request without a body.
                request.body = changes.body.map(|text| match request.body.take() {
                    Some(Body::Raw { language, .. }) => Body::Raw { language, text },
                    _ => Body::json(text),
                });
            } else {
                if let Some(part) = changes.parts.iter().flatten().find(|part| {
                    part.file && !attached.contains(&part.value)
                }) {
                    let message = format!(
                        "Scripts cannot attach files. Choose the file for \"{}\" in the request's body.",
                        part.name
                    );
                    report.error = Some(message.clone());
                    return Err(stopped(
                        reports,
                        report,
                        ExecutionError::Script { message },
                    ));
                }

                match (&mut request.body, changes.fields, changes.parts) {
                    (Some(Body::UrlEncoded { fields }), Some(changed), _) => *fields = changed,
                    (Some(Body::Multipart { parts }), _, Some(changed)) => *parts = changed,
                    _ => {}
                }
            }
            reports.push(report);
        }

        Ok(ScriptedRequest {
            request,
            state,
            reports,
            environment_error,
            scripted,
            body_changed,
        })
    })
    .await
}

impl ScriptedRequest {
    /// The request as it is sent, its variables filled in with the values
    /// the scripts left, with the state for the post-response phase and the
    /// scripts' reports. A variable that cannot be filled in fails the last
    /// script that ran.
    pub fn resolve(
        mut self,
    ) -> Result<(HttpRequest, ScriptState, Vec<ScriptReport>), ExecutionFailure> {
        let variables = &mut self.state.variables;
        let values = variables.visible();
        let mut resolver = VariableResolver::new(&values);

        // Scripts can set values of any size.
        if self.scripted || !self.request.scripts.is_empty() {
            resolver.limit_output(SCRIPTED_OUTPUT_LIMIT);
        }
        // `{{$name}}` sends the value a script generated or set. Only scripts
        // can set these reserved names; collection values were filtered when
        // this send snapshot was created.
        let set = values
            .iter()
            .filter(|(name, _)| self.scripted && name.starts_with('$'));
        for (name, value) in variables.generated.iter().chain(set) {
            resolver.override_generated(name.clone(), value.clone());
        }

        let resolved = self
            .request
            .resolve_for_send(&mut resolver, self.body_changed);

        // Keep generated values for the post-response phase, separate from
        // local overrides so unsetting an override restores the cached value.
        for (name, value) in resolver.generated_values() {
            if !values.contains_key(name) {
                variables.generated.insert(name.clone(), value.clone());
            }
        }

        match resolved {
            Ok(request) => {
                if let Some(locals) = &self.state.locals {
                    locals.set(self.state.variables.values.clone());
                }
                Ok((request, self.state, self.reports))
            }
            Err(error) => {
                let message = truncate(
                    &describe_error(error, self.environment_error.as_deref()),
                    TEXT_LIMIT,
                );
                let Some(report) = self.reports.last_mut() else {
                    return Err(ExecutionError::Variables(message).into());
                };
                report.error = Some(message.clone());
                Err(ExecutionFailure {
                    error: ExecutionError::Script { message },
                    scripts: self.reports,
                })
            }
        }
    }
}

/// A script that stopped the send, after the scripts that completed before it.
fn stopped(
    mut reports: Vec<ScriptReport>,
    report: ScriptReport,
    error: ExecutionError,
) -> ExecutionFailure {
    reports.push(report);

    ExecutionFailure {
        error,
        scripts: reports,
    }
}

pub(crate) async fn post_response(
    request: HttpRequest,
    mut request_body: Option<Bytes>,
    mut state: ScriptState,
    mut execution: Execution,
    executor: RequestExecutor,
    cancelled: Arc<AtomicBool>,
) -> Execution {
    let scripts = active_scripts(
        std::mem::take(&mut state.collection_post_response),
        request.scripts.post_response.clone(),
    );
    if scripts.is_empty() {
        return execution;
    }

    smol::unblock(move || {
        // A failing collection script does not prevent the request's own tests.
        for (collection, source) in scripts {
            let mut input = input(&request, &state, "test");
            let Response::Http(response) = &mut execution.response;
            let mut response_value = response_json(response, execution.elapsed);
            response_value["url"] = json!(state.response_url);
            input["response"] = response_value;
            let (output, mut report) = run::<serde::de::IgnoredAny>(
                &source,
                ScriptPhase::PostResponse,
                input,
                &mut request_body,
                Some(&mut response.body),
                ScriptContext {
                    executor: &executor,
                    session: state.session.as_ref(),
                    cancelled: cancelled.clone(),
                },
            );
            report.collection = collection;
            if let Some(output) = output {
                state.variables.update(output.variables);
            }
            execution.scripts.push(report);
        }
        if let Some(locals) = &state.locals {
            locals.set(state.variables.values.clone());
        }
        execution
    })
    .await
}

pub(super) fn response_json(response: &HttpResponse, elapsed: Duration) -> serde_json::Value {
    json!({
        "code": response.status.as_u16(),
        "status": response.status.canonical_reason().unwrap_or(""),
        "responseTime": elapsed.as_secs_f64() * 1000.,
        "headers": response
            .headers
            .iter()
            .map(|(key, value)| (key.as_str(), String::from_utf8_lossy(value.as_bytes())))
            .collect::<Vec<_>>(),
    })
}

fn active_scripts(collection: String, request: String) -> Vec<(bool, String)> {
    [(true, collection), (false, request)]
        .into_iter()
        .filter(|(_, source)| !source.trim().is_empty())
        .collect()
}

/// `event` names the phase as `pm.info.eventName` does.
fn input(request: &HttpRequest, state: &ScriptState, event: &str) -> serde_json::Value {
    let variables = &state.variables;
    // Raw text is read through the body reader instead.
    let body = match &request.body {
        None | Some(Body::Raw { .. }) => json!({ "mode": "raw" }),
        Some(Body::UrlEncoded { fields }) => json!({ "mode": "urlencoded", "fields": fields }),
        Some(Body::Multipart { parts }) => json!({ "mode": "formdata", "parts": parts }),
        Some(Body::Binary { file }) => json!({ "mode": "file", "file": file }),
    };

    json!({
        "method": request.method.as_str(),
        "url": request.path,
        // Where the request goes, which decides the jar's cookies for it.
        "sentUrl": sent_url(
            &request.path,
            &request.path_variables,
            &variables.visible(),
            &variables.generated,
        ),
        "query": Field::enabled(&request.query).collect::<Vec<_>>(),
        "headers": Field::enabled(&request.headers).collect::<Vec<_>>(),
        "body": body,
        "variables": variables,
        "dataText": variables.data_texts(),
        "info": state.info.input(event),
    })
}
