use anyhow::{Context as _, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures::StreamExt as _;
use request::{
    CookieJar, GrpcClient, GrpcEvent, GrpcRequest, HttpRequest, Request, RequestExecutor,
    RequestPreferences, RequestVariables, Response, ScriptReport,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::Path,
    time::{Duration, Instant},
};

use crate::Storage;

pub async fn run(
    storage: &Storage,
    path: &Path,
    trust_scripts: bool,
    variables: HashMap<String, String>,
    timeout_ms: Option<u64>,
) -> Result<Value> {
    let registry = crate::collections::load(storage)?;
    let file = registry.file(path).context("Unknown saved request path")?;
    let collection = registry
        .collections()
        .iter()
        .find(|collection| path.starts_with(&collection.path))
        .context("Unknown collection")?;

    match &file.request {
        Request::Http(request)
            if (!request.scripts.is_empty() || !collection.scripts().is_empty())
                && !trust_scripts =>
        {
            bail!(
                "Read the saved request and collection scripts, then set trust_scripts=true to approve this run"
            );
        }
        Request::Grpc(request) if !request.scripts.is_empty() && !trust_scripts => {
            bail!(
                "Read the saved request's scripts, then set trust_scripts=true to approve this run"
            );
        }
        Request::WebSocket(_) => {
            bail!(
                "requests.run sends HTTP and gRPC requests. Open WebSocket requests in the app to connect"
            );
        }
        _ => {}
    }

    let mut settings = storage.preferences.request_preferences().await?;
    if let Some(timeout) = timeout_ms {
        settings.timeout_ms = timeout;
    }

    // Variables passed to the command override the collection's, like an
    // active environment.
    let variables = RequestVariables::with_environment_session(
        collection.local_env().entries.clone(),
        variables,
        None,
        Default::default(),
    )
    .with_collection_auth(collection.auth().clone());
    let jar = cookie_jar(&storage.cookies, &settings)?;

    // Keep the cookies that redirects set, also when the request then fails.
    let result = match file.request.clone() {
        Request::Http(mut request) => {
            if timeout_ms.is_some() {
                request.settings.timeout_ms = None;
            }
            request.body = request
                .body
                .map(|body| body.resolved_from(&collection.path));
            let variables = variables.with_collection_scripts(Ok(collection.scripts().clone()));
            run_http(path, request, variables, &settings, jar.as_ref()).await
        }
        Request::Grpc(mut request) => {
            if timeout_ms.is_some() {
                request.settings.timeout_ms = None;
            }
            run_grpc(
                path,
                &collection.path,
                request,
                variables,
                &settings,
                jar.as_ref(),
            )
            .await
        }
        Request::WebSocket(_) => unreachable!(),
    };
    save(jar.as_ref())?;
    result
}

/// The app's cookie jar, unless the settings turn it off.
pub(crate) fn cookie_jar(path: &Path, settings: &RequestPreferences) -> Result<Option<CookieJar>> {
    settings
        .cookie_jar
        .then(|| crate::cookies::open(path))
        .transpose()
}

pub(crate) fn executor_with_cookies(
    settings: &RequestPreferences,
    jar: Option<&CookieJar>,
) -> Result<RequestExecutor> {
    let mut executor = RequestExecutor::new(settings)?;
    if let Some(jar) = jar {
        executor = executor.with_cookie_jar(jar.clone());
    }
    Ok(executor)
}

pub(crate) fn save(jar: Option<&CookieJar>) -> Result<()> {
    if let Some(jar) = jar {
        jar.save().context("Could not save cookies")?;
    }

    Ok(())
}

async fn run_http(
    path: &Path,
    request: HttpRequest,
    variables: RequestVariables,
    settings: &RequestPreferences,
    jar: Option<&CookieJar>,
) -> Result<Value> {
    let executor = executor_with_cookies(settings, jar)?;
    let execution = executor.execute(request, variables).await?;
    let Response::Http(response) = execution.response;
    let headers: Vec<_> = response
        .headers
        .iter()
        .map(|(name, value)| {
            json!({
                "name": name.as_str(),
                "value": value.to_str().ok(),
                "value_base64": STANDARD.encode(value.as_bytes()),
            })
        })
        .collect();
    let scripts: Vec<_> = execution.scripts.iter().map(script_json).collect();

    Ok(json!({
        "path": path,
        "status": response.status.as_u16(),
        "http_version": format!("{:?}", response.version),
        "headers": headers,
        "body_base64": STANDARD.encode(&response.body),
        "body_bytes": response.body.len(),
        "elapsed_ms": execution.elapsed.as_secs_f64() * 1000.,
        "scripts": scripts,
    }))
}

/// Invoke a saved gRPC method, sending its message once, and collect the
/// stream until the server's status. Its scripts' requests use `jar`.
async fn run_grpc(
    path: &Path,
    collection: &Path,
    request: GrpcRequest,
    variables: RequestVariables,
    settings: &RequestPreferences,
    jar: Option<&CookieJar>,
) -> Result<Value> {
    let mut client = GrpcClient::new(settings);
    if let Some(jar) = jar {
        client = client.with_cookie_jar(jar.clone());
    }
    // Before invoke runs first, as it can set variables reflection needs.
    let prepared = client.prepare(&request, variables).await?;
    let definition = client
        .load_definition(prepared.request(), prepared.variables(), Some(collection))
        .await?;
    let (mut call, mut events) = client.start(prepared, &definition)?;

    if call.kind.streams_requests() {
        call.send(&request.message)?;
        call.end();
    }

    let mut messages = Vec::new();
    let mut metadata = Vec::new();
    let mut scripts = Vec::new();
    // Streams have no deadline in the app; here the command must return.
    let deadline = settings
        .effective_timeout(request.settings.timeout_ms)
        .unwrap_or(Duration::from_secs(60));
    let ends_at = Instant::now() + deadline;

    while let Some(event) = smol::future::or(events.next(), async {
        smol::Timer::at(ends_at).await;
        None
    })
    .await
    {
        match event {
            GrpcEvent::Metadata(pairs) => metadata = pairs,
            GrpcEvent::Sent(message) => messages.push(json!({
                "direction": "sent",
                "message": serde_json::from_str::<Value>(&message.json)?,
            })),
            GrpcEvent::Received(message) => messages.push(json!({
                "direction": "received",
                "message": serde_json::from_str::<Value>(&message.json)?,
            })),
            GrpcEvent::Finished {
                status,
                trailers,
                elapsed,
            } => {
                return Ok(json!({
                    "path": path,
                    "protocol": "grpc",
                    "method": request.method,
                    "status": {"code": status.code, "name": status.name(), "message": status.message},
                    "metadata": metadata,
                    "trailers": trailers,
                    "messages": messages,
                    "elapsed_ms": elapsed.as_secs_f64() * 1000.,
                    "scripts": scripts,
                }));
            }
            GrpcEvent::Failed(error) => return Err(error.into()),
            GrpcEvent::Script(report) => scripts.push(script_json(&report)),
        }
    }

    bail!("The gRPC call did not finish within {deadline:?}; set timeout_ms to wait longer")
}

fn script_json(report: &ScriptReport) -> Value {
    json!({
        "phase": report.phase.as_str(),
        "collection": report.collection,
        "message": report.message,
        "error": report.error,
        "error_line": report.error_line,
        "tests": report.tests.iter().map(|test| json!({"name": test.name, "passed": test.error.is_none(), "error": test.error})).collect::<Vec<_>>(),
        "logs": report.logs.iter().map(|log| json!({"level": log.level, "message": log.message})).collect::<Vec<_>>(),
    })
}
