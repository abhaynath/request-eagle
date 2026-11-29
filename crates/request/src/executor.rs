use std::{
    future::Future,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use bytes::Bytes;

use http_client::http::header::WWW_AUTHENTICATE;
use url::Url;

use crate::{
    Auth, Body, CookieJar, EventStream, Execution, ExecutionError, ExecutionFailure, Field,
    HttpRequest, HttpResponse, RequestPreferences, RequestVariables, Response, StatusCode,
    http::HttpExecutor, scripts,
};

/// How much of a raw body `Execution::sent` keeps.
const SENT_TEXT_LIMIT: usize = 64 * 1024;

/// Runs HTTP requests with their scripts, reusing connections, with a
/// snapshot of the request preferences. Construct a new executor when they
/// change.
#[derive(Clone)]
pub struct RequestExecutor {
    pub(crate) http: HttpExecutor,
    pub(crate) timeout: Option<Duration>,
}

impl RequestExecutor {
    pub fn new(preferences: &RequestPreferences) -> Result<Self, ExecutionError> {
        Ok(Self {
            http: HttpExecutor::new(preferences)?,
            timeout: preferences.effective_timeout(None),
        })
    }

    /// Store the cookies that responses set in `jar` and send them with later
    /// requests to the same sites, including script requests. Executors that
    /// share a jar share its cookies. Ignored when the preferences turn the
    /// cookie jar off.
    pub fn with_cookie_jar(mut self, jar: CookieJar) -> Self {
        self.http = self.http.with_cookie_jar(jar);
        self
    }

    /// Run the request's scripts and send it, resolving variables after the
    /// pre-request scripts. The future owns its inputs, so editing the source
    /// cannot change a run. Dropping it cancels the run, including a pending
    /// body read.
    pub fn execute(
        &self,
        request: HttpRequest,
        variables: RequestVariables,
    ) -> impl Future<Output = Result<Execution, ExecutionFailure>> + Send + 'static + use<> {
        self.run(request, variables, None)
    }

    /// Like `execute`, but an event-stream response reports its events through
    /// `events` as they arrive. Once it opens, the request timeout no longer
    /// applies: the stream lasts until the server ends it or it is stopped.
    pub fn execute_streaming(
        &self,
        request: HttpRequest,
        variables: RequestVariables,
        events: EventStream,
    ) -> impl Future<Output = Result<Execution, ExecutionFailure>> + Send + 'static + use<> {
        self.run(request, variables, Some(events))
    }

    fn run(
        &self,
        mut request: HttpRequest,
        variables: RequestVariables,
        mut events: Option<EventStream>,
    ) -> impl Future<Output = Result<Execution, ExecutionFailure>> + Send + 'static + use<> {
        let executor = self.clone();
        let opened = events.as_ref().map(|events| events.opened.clone());
        let timeout =
            crate::preferences::override_timeout(self.timeout, request.settings.timeout_ms);

        // The request's own authorization, or its collection's when it
        // inherits it. Its variables resolve with the request's other fields.
        request.auth = variables.effective_auth(&request.auth);

        async move {
            let cancellation = scripts::Cancellation::new();
            // The pre-request scripts' reports, which a failure to send keeps.
            let mut reports = Vec::new();

            let run = async {
                let scripted = scripts::pre_request(
                    request,
                    variables,
                    executor.clone(),
                    cancellation.0.clone(),
                )
                .await?;
                // Filling in large values takes a while.
                let (mut request, mut state, pre_reports) =
                    smol::unblock(move || scripted.resolve()).await?;
                reports = pre_reports;

                // Reading the body's files blocks.
                let (mut request, body) = smol::unblock(move || {
                    let body = request.encode_body();
                    (request, body)
                })
                .await;
                let body = body?.map(Bytes::from);

                // Only a post-response script reads the sent body. Otherwise
                // HTTP owns the upload and releases it before the download.
                let has_post_script = !request.scripts.post_response.trim().is_empty()
                    || !state.collection_post_response.trim().is_empty();
                let post_body = if has_post_script { body.clone() } else { None };

                // Encoding moved raw text into the body's bytes. Keep only its
                // start for the request as sent, so a large upload is not
                // copied again.
                let sent_text = match (&request.body, &body) {
                    (Some(Body::Raw { .. }), Some(bytes)) => Some(
                        String::from_utf8_lossy(&bytes[..bytes.len().min(SENT_TEXT_LIMIT)])
                            .into_owned(),
                    ),
                    _ => None,
                };

                let (response, url, elapsed) =
                    send(&executor.http, &mut request, body, events.as_mut()).await?;
                state.response_url = Some(url.into());

                let mut sent = request.clone();
                if let (Some(Body::Raw { text, .. }), Some(sent_text)) = (&mut sent.body, sent_text)
                {
                    *text = sent_text;
                }
                let execution = Execution {
                    response: Response::Http(response),
                    elapsed,
                    scripts: std::mem::take(&mut reports),
                    sent: Some(sent),
                };

                Ok::<_, ExecutionFailure>((request, post_body, state, execution))
            };

            // The timeout covers the pre-request scripts too.
            let (request, body, state, execution) = with_timeout(timeout, opened.as_deref(), run)
                .await
                .map_err(|mut failure| {
                    // A failure after the pre-request scripts keeps their reports.
                    if failure.scripts.is_empty() {
                        failure.scripts = reports;
                    }
                    failure
                })?;

            // Once the response is complete, its script uses the separate script
            // deadline. A request timeout must not discard a received response.
            Ok(scripts::post_response(
                request,
                body,
                state,
                execution,
                executor,
                cancellation.0.clone(),
            )
            .await)
        }
    }
}

/// Send a resolved request with its encoded body: add its authorization's
/// credentials, send it with the cookie jar at every hop of its redirects,
/// and send it again to answer a Digest challenge. Also returns where the
/// response came from, and the time from sending the request until the
/// complete response was read. `request` keeps the credentials it was sent
/// with.
pub(crate) async fn send(
    http: &HttpExecutor,
    request: &mut HttpRequest,
    body: Option<Bytes>,
    mut events: Option<&mut EventStream>,
) -> Result<(HttpResponse, Url, Duration), ExecutionError> {
    authorize(request, body.as_deref())?;
    let sent_at = Instant::now();

    // Digest may send the body again; otherwise HTTP owns it.
    let digest_body = matches!(request.auth, Auth::Digest(_))
        .then(|| body.clone())
        .flatten();
    let (mut response, mut url) = http.execute(request, body, events.as_deref_mut()).await?;

    if let Some(answer) = answer_digest(request, &response, &url, digest_body.as_deref()) {
        request.headers.push(Field::new("Authorization", answer));
        (response, url) = http.execute(request, digest_body, events).await?;
    }

    Ok((response, url, sent_at.elapsed()))
}

/// Race `future` against `timeout`, returning `on_timeout()` if the timer fires first.
pub(crate) async fn race_timeout<T>(
    timeout: Duration,
    future: impl Future<Output = T>,
    on_timeout: impl FnOnce() -> T,
) -> T {
    smol::future::or(future, async {
        smol::Timer::after(timeout).await;
        on_timeout()
    })
    .await
}

/// `future`'s result, or a timeout error once `timeout` passes first. An
/// event stream that has `opened` by then lasts until it ends instead.
pub(crate) async fn with_timeout<T, E: From<ExecutionError>>(
    timeout: Option<Duration>,
    opened: Option<&AtomicBool>,
    future: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    let Some(timeout) = timeout else {
        return future.await;
    };

    smol::future::or(future, async {
        smol::Timer::after(timeout).await;

        if opened.is_some_and(|opened| opened.load(Ordering::SeqCst)) {
            std::future::pending::<()>().await;
        }

        Err(ExecutionError::Timeout { timeout }.into())
    })
    .await
}

/// Add the credentials of the request's resolved authorization.
fn authorize(request: &mut HttpRequest, body: Option<&[u8]>) -> Result<(), ExecutionError> {
    let form = match &request.body {
        Some(Body::UrlEncoded { fields }) => fields.clone(),
        _ => Vec::new(),
    };

    crate::auth::authorize(
        &request.auth,
        request.method.as_str(),
        &request.path,
        &mut request.query,
        &mut request.headers,
        body.unwrap_or_default(),
        &form,
    )
    .map_err(ExecutionError::Auth)
}

/// The Authorization header that answers a Digest challenge in the
/// response. A request that sets its own has no Digest authorization by
/// then. Only the address the request was sent to is answered: a redirect
/// may lead to another server, which must not learn the credentials, or
/// change the method and body.
fn answer_digest(
    request: &HttpRequest,
    response: &HttpResponse,
    url: &Url,
    body: Option<&[u8]>,
) -> Option<String> {
    let Auth::Digest(credentials) = &request.auth else {
        return None;
    };
    if response.status != StatusCode::UNAUTHORIZED {
        return None;
    }

    let mut sent = Url::parse(&request.path).ok()?;
    crate::request_url::append_query(&mut sent, Field::enabled(&request.query));
    if sent != *url {
        return None;
    }

    credentials.answer_digest(
        response
            .headers
            .get_all(WWW_AUTHENTICATE)
            .iter()
            .filter_map(|value| value.to_str().ok()),
        request.method.as_str(),
        url,
        body.unwrap_or_default(),
    )
}
