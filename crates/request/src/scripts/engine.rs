use std::{
    borrow::Cow,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use bytes::Bytes;
use environment::{EnvironmentSession, VariableScopes};
use rquickjs::{
    CaughtError, Context, Exception, Function, Object, Promise, Runtime, Value,
    context::EvalOptions,
    function::{Args, This},
};
use serde::{Deserialize, de::DeserializeOwned};

use super::{
    NextRequest, ScriptLog, ScriptPhase, ScriptReport, ScriptTest,
    network::Network,
    variables::{Variables, dynamic_variable},
};
use crate::{RequestExecutor, executor::race_timeout};

const TIME_LIMIT: Duration = Duration::from_secs(2);
const WALL_LIMIT: Duration = Duration::from_secs(30);
const MEMORY_LIMIT: usize = 32 * 1024 * 1024;
const OUTPUT_LIMIT: usize = 500;
pub(super) const TEXT_LIMIT: usize = 4096;
/// The file name of the script in stack traces, which tells its frames from
/// the sandbox's.
const SCRIPT_FILE: &str = "script";

pub(super) fn truncate(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Tracks cancellation, wall-clock limit, and CPU execution limit (excluding
/// time spent waiting on network subrequests).
#[derive(Clone)]
struct Deadline {
    started: Instant,
    waiting_ns: Arc<AtomicU64>,
    cancelled: Arc<AtomicBool>,
}

impl Deadline {
    fn reason(&self) -> Option<&'static str> {
        let elapsed = self.started.elapsed();
        if self.cancelled.load(Ordering::Relaxed) {
            Some("Script cancelled")
        } else if elapsed >= WALL_LIMIT {
            Some("Script exceeded the 30 second elapsed time limit")
        } else if elapsed.saturating_sub(Duration::from_nanos(
            self.waiting_ns.load(Ordering::Relaxed),
        )) >= TIME_LIMIT
        {
            Some("Script exceeded the 2 second time limit")
        } else {
            None
        }
    }
}

/// `R` is the protocol's request after the script changed it.
#[derive(Deserialize)]
pub(super) struct ScriptOutput<R> {
    pub request: R,
    pub variables: Variables,
    /// What the session keeps for later requests.
    changes: VariableScopes,
    pub skip_reason: Option<String>,
    /// Set when the script called `setNextRequest`, with no name for null.
    #[serde(default)]
    next_request: Option<NextRequestOutput>,
}

#[derive(Deserialize)]
struct NextRequestOutput {
    name: Option<String>,
}

struct Bodies {
    request: Option<Bytes>,
    response: Option<Vec<u8>>,
}

fn body_reader<'js>(cx: rquickjs::Ctx<'js>, bodies: Rc<Bodies>) -> rquickjs::Result<Function<'js>> {
    Function::new(cx, move |cx: rquickjs::Ctx<'js>, response: bool| {
        let bytes = if response {
            bodies.response.as_deref()
        } else {
            bodies.request.as_deref()
        };
        match bytes {
            Some(bytes) => {
                let text = body_text(bytes).map_err(|()| {
                    rquickjs::Exception::throw_range(
                        &cx,
                        "Script body exceeds the 32 MiB decoding limit",
                    )
                })?;
                rquickjs::String::from_str(cx, &text).map(rquickjs::String::into_value)
            }
            None => Ok(Value::new_null(cx)),
        }
    })
}

fn body_text(bytes: &[u8]) -> Result<Cow<'_, str>, ()> {
    if bytes.len() > MEMORY_LIMIT {
        return Err(());
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Ok(Cow::Borrowed(text));
    }

    // Count replacement characters before allocating: lossy UTF-8 decoding
    // can triple the input size outside QuickJS's allocator.
    let length = bytes.utf8_chunks().try_fold(0usize, |length, chunk| {
        let length = length + chunk.valid().len() + usize::from(!chunk.invalid().is_empty()) * 3;
        (length <= MEMORY_LIMIT).then_some(length).ok_or(())
    })?;
    let mut text = String::with_capacity(length);
    for chunk in bytes.utf8_chunks() {
        text.push_str(chunk.valid());
        if !chunk.invalid().is_empty() {
            text.push('\u{fffd}');
        }
    }
    Ok(Cow::Owned(text))
}

pub(super) struct ScriptContext<'a> {
    pub executor: &'a RequestExecutor,
    pub session: Option<&'a EnvironmentSession>,
    pub cancelled: Arc<AtomicBool>,
}

pub(super) fn run<R: DeserializeOwned>(
    source: &str,
    phase: ScriptPhase,
    input: serde_json::Value,
    request_body: &mut Option<Bytes>,
    mut response_body: Option<&mut Vec<u8>>,
    context: ScriptContext<'_>,
) -> (Option<ScriptOutput<R>>, ScriptReport) {
    let ScriptContext {
        executor,
        session,
        cancelled,
    } = context;
    // Callbacks own the buffers while QuickJS runs. Restore them after the
    // runtime is dropped, including on script errors, without copying bytes.
    let bodies = Rc::new(Bodies {
        request: request_body.take(),
        response: response_body.as_mut().map(|body| std::mem::take(*body)),
    });
    let report = Arc::new(Mutex::new(ScriptReport::new(phase)));
    let deadline = Deadline {
        started: Instant::now(),
        waiting_ns: Arc::default(),
        cancelled,
    };
    let result = (|| -> Result<ScriptOutput<R>, String> {
        let runtime = Runtime::new().map_err(|error| error.to_string())?;
        runtime.set_memory_limit(MEMORY_LIMIT);
        runtime.set_max_stack_size(512 * 1024);
        let interrupt_deadline = deadline.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || {
            interrupt_deadline.reason().is_some()
        })));
        let context = Context::full(&runtime).map_err(|error| error.to_string())?;

        // QuickJS reports each initially unhandled rejection once, and reports
        // it again if a handler is attached later. Counting avoids holding JS
        // values across phases or relying on reusable promise pointer identities.
        let rejected = Arc::new(AtomicUsize::new(0));
        let rejections = rejected.clone();
        runtime.set_host_promise_rejection_tracker(Some(Box::new(move |_, _, _, handled| {
            if handled {
                rejections.fetch_sub(1, Ordering::Relaxed);
            } else {
                rejections.fetch_add(1, Ordering::Relaxed);
            }
        })));

        let output = context.with(|cx| {
            let network = Network::default();
            let evaluate = || -> rquickjs::Result<String> {
                let logs = report.clone();
                let log = Function::new(cx.clone(), move |level: String, message: String| {
                    let mut report = logs.lock().unwrap();
                    if report.logs.len() < OUTPUT_LIMIT {
                        report.logs.push(ScriptLog {
                            level,
                            message: truncate(&message, TEXT_LIMIT),
                        });
                    }
                })?;
                let tests = report.clone();
                let test =
                    Function::new(cx.clone(), move |name: String, error: Option<String>| {
                        let mut report = tests.lock().unwrap();
                        if report.tests.len() >= OUTPUT_LIMIT {
                            report.error = Some("Script exceeded the 500 test limit".into());
                        } else {
                            report.tests.push(ScriptTest {
                                name: truncate(&name, TEXT_LIMIT),
                                error: error.map(|s| truncate(&s, TEXT_LIMIT)),
                            });
                        }
                    })?;
                let expect: Function = cx.eval(include_str!("assertions.js"))?;
                let dynamic = Function::new(cx.clone(), |name: String| dynamic_variable(&name))?;
                let read_body = body_reader(cx.clone(), bodies.clone())?;
                let send = network.binding(cx.clone(), executor)?;
                let utilities = super::utilities::bindings(cx.clone())?;
                let library = super::libraries::binding(cx.clone())?;
                let cookies =
                    super::cookies::binding(cx.clone(), executor.http.cookie_jar().cloned())?;
                let protocol: Function = cx.eval(if phase.is_grpc() {
                    include_str!("grpc.js")
                } else {
                    include_str!("http.js")
                })?;
                let setup: Function = cx.eval(include_str!("sandbox.js"))?;
                let mut args = Args::new(cx.clone(), 11);
                args.push_arg(input.to_string())?;
                args.push_arg(log)?;
                args.push_arg(test)?;
                args.push_arg(expect)?;
                args.push_arg(dynamic)?;
                args.push_arg(read_body)?;
                args.push_arg(send)?;
                args.push_arg(utilities)?;
                args.push_arg(library)?;
                args.push_arg(cookies)?;
                args.push_arg(protocol)?;
                let state: Object = setup.call_arg(args)?;
                let export: Function = state.get("export")?;
                let skipped: Function = state.get("isSkipped")?;
                let mut options = EvalOptions::default();
                options.filename = Some(SCRIPT_FILE.into());
                // The script starts on the wrapper's first line, so its errors
                // name the lines the editor shows.
                let execute: Function =
                    cx.eval_with_options(format!("(async function () {{{source}\n}})"), options)?;
                let main: Promise = execute.call(())?;
                // Observe the root rejection here; unrelated rejected promises remain errors.
                main.catch()?
                    .call::<_, Value>((This(main.clone()), Function::new(cx.clone(), || {})?))?;

                loop {
                    if deadline.reason().is_some() {
                        return Err(Exception::throw_message(&cx, "Script interrupted"));
                    }
                    if skipped.call::<_, bool>(())? {
                        break;
                    }
                    if cx.execute_pending_job() {
                        continue;
                    }
                    if let Some(Err(error)) = main.result::<Value>() {
                        return Err(error);
                    }
                    if network.is_empty() {
                        if main.result::<Value>().is_none() {
                            return Err(Exception::throw_message(
                                &cx,
                                "Script is awaiting a promise that cannot settle",
                            ));
                        }
                        if rejected.load(Ordering::Relaxed) > 0 {
                            return Err(Exception::throw_message(
                                &cx,
                                "Unhandled promise rejection in script",
                            ));
                        }
                        break;
                    }

                    let wait_started = Instant::now();
                    let completion = smol::block_on(race_timeout(
                        Duration::from_millis(10),
                        network.next(),
                        || None,
                    ));
                    deadline
                        .waiting_ns
                        .fetch_add(wait_started.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    if let Some((resolve, reject, result)) = completion {
                        match result {
                            Ok(json) => resolve.call::<_, ()>((json,))?,
                            Err(message) => reject
                                .call::<_, ()>((Exception::from_message(cx.clone(), &message)?,))?,
                        }
                    }
                }

                export.call(())
            };

            let evaluated = evaluate();
            network.clear();
            let serialized = evaluated.map_err(|error| {
                if let Some(reason) = deadline.reason() {
                    reason.to_owned()
                } else {
                    let (message, line) = describe(CaughtError::from_error(&cx, error), source);
                    report.lock().unwrap().error_line = line;
                    message
                }
            })?;

            serde_json::from_str(&serialized)
                .map_err(|error| format!("Invalid script request data: {error}"))
        })?;

        Ok(output)
    })();

    let bodies = Rc::try_unwrap(bodies)
        .ok()
        .expect("runtime releases body callbacks");
    *request_body = bodies.request;
    if let Some(response_body) = response_body {
        *response_body = bodies.response.unwrap();
    }
    let mut report = report.lock().unwrap().clone();

    if deadline.cancelled.load(Ordering::Relaxed) {
        report.error = Some("Script cancelled".into());
        report.error_line = None;
        return (None, report);
    }

    match result {
        Ok(mut output) if report.error.is_none() => {
            report.next_request = output
                .next_request
                .take()
                .map(|next| next.name.map_or(NextRequest::Stop, NextRequest::Request));
            if let Some(session) = session
                && let Err(message) = session.apply(&output.changes)
            {
                report.error = Some(message.into());
                return (None, report);
            }
            (Some(output), report)
        }
        Ok(_) => (None, report),
        Err(error) => {
            report.error = Some(truncate(&error, TEXT_LIMIT));
            (None, report)
        }
    }
}

/// The error's name and message, then the frames of its stack that are in
/// the script, with the line it was thrown at, counting from 1. The frames
/// of the sandbox and of native functions mean nothing to the script's
/// author, so they are left out.
fn describe(error: CaughtError<'_>, source: &str) -> (String, Option<usize>) {
    let CaughtError::Exception(exception) = error else {
        return (error.to_string(), None);
    };

    let name = exception
        .get::<_, String>("name")
        .unwrap_or_else(|_| "Error".into());
    let mut text = match exception.message().filter(|message| !message.is_empty()) {
        Some(message) => format!("{name}: {message}"),
        None => name,
    };

    let stack = exception.stack().unwrap_or_default();
    let frames = script_frames(&stack, source);
    for (function, line) in &frames {
        text.push_str(&match function {
            Some(function) => format!("\n    at {function} (line {line})"),
            None => format!("\n    at line {line}"),
        });
    }

    (text, frames.first().map(|(_, line)| *line))
}

/// The frames of a QuickJS stack that are in the script: the function's name,
/// unless it has none, and the line. A syntax error can be found in the code
/// that closes the script, after its last line, so lines stop at the last.
fn script_frames<'a>(stack: &'a str, source: &str) -> Vec<(Option<&'a str>, usize)> {
    let last = source.split('\n').count();

    stack
        .lines()
        .filter_map(|frame| {
            let frame = frame.trim().strip_prefix("at ")?;
            // `function (file:line:column)`, or `file:line:column` for a syntax error.
            let (function, location) = match frame
                .strip_suffix(')')
                .and_then(|frame| frame.rsplit_once(" ("))
            {
                Some((function, location)) => (Some(function), location),
                None => (None, frame),
            };

            let mut parts = location.rsplitn(3, ':');
            let (_column, line, file) = (parts.next()?, parts.next()?, parts.next()?);
            if file != SCRIPT_FILE {
                return None;
            }
            let line = line.parse::<usize>().ok()?.min(last);

            Some((function.filter(|function| *function != "<anonymous>"), line))
        })
        .collect()
}
