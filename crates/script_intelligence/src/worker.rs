use std::{
    collections::VecDeque,
    mem,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use anyhow::{Context as _, Result, anyhow, bail};
use event_listener::Event;
use futures_channel::oneshot;
use lsp_types::{CompletionItem, Hover, SignatureHelp};
use request::ScriptPhase;
use serde_json::from_str;

use super::{compiler::Compiler, members};

const SOURCE_LIMIT: usize = 256 * 1024;
const QUEUE_LIMIT: usize = 16;
// Release the compiler after scripts have not been edited for this long. It
// holds about 40 MB, and `pm` members complete without it while it reloads.
const IDLE_LIMIT: Duration = Duration::from_secs(60);

/// Whether the compiler is loaded, or loading for a query.
static RUNNING: AtomicBool = AtomicBool::new(false);

struct Query {
    source: String,
    offset: usize,
    phase: ScriptPhase,
    kind: &'static str,
    cancelled: Arc<AtomicBool>,
    reply: oneshot::Sender<Result<String, String>>,
}

struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Queue {
    pending: Mutex<VecDeque<Query>>,
    available: Condvar,
    capacity: Event,
}

enum Work {
    Query(Query),
    Idle,
}

impl Queue {
    async fn push(&self, query: Query) {
        loop {
            // Register before checking capacity so a concurrent pop cannot
            // strand this request between the check and awaiting notification.
            let capacity = self.capacity.listen();

            {
                let mut pending = self.pending.lock().unwrap();
                pending.retain(|query| {
                    !query.cancelled.load(Ordering::Relaxed) && !query.reply.is_canceled()
                });

                if pending.len() < QUEUE_LIMIT {
                    pending.push_back(query);
                    self.available.notify_one();
                    self.capacity.notify(QUEUE_LIMIT - pending.len());

                    return;
                }
            }

            // Distinct live editors can fill the queue during cold startup.
            // Apply async backpressure rather than losing their final queries.
            capacity.await;
        }
    }

    /// Wait for a query, or report that none arrived within `idle`.
    fn next(&self, idle: Option<Duration>) -> Work {
        let pending = self.pending.lock().unwrap();
        let mut pending = match idle {
            Some(idle) => {
                self.available
                    .wait_timeout_while(pending, idle, |pending| pending.is_empty())
                    .unwrap()
                    .0
            }
            None => self
                .available
                .wait_while(pending, |pending| pending.is_empty())
                .unwrap(),
        };

        if let Some(query) = pending.pop_front() {
            self.capacity.notify(1);
            Work::Query(query)
        } else {
            Work::Idle
        }
    }
}

/// Return a released compiler's memory to the system. The allocator would
/// otherwise keep the freed pages for the process.
fn release_freed_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim only releases memory that is already free.
    unsafe {
        libc::malloc_trim(0);
    }

    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
        }

        // SAFETY: A null zone asks every malloc zone to release free pages.
        unsafe {
            malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
        }
    }
}

fn worker() -> Result<&'static Arc<Queue>> {
    static WORKER: OnceLock<Result<Arc<Queue>, String>> = OnceLock::new();

    WORKER
        .get_or_init(|| {
            let queue = Arc::new(Queue::default());
            let worker_queue = queue.clone();

            thread::Builder::new()
                .name("script-typescript".into())
                .stack_size(16 * 1024 * 1024)
                .spawn(move || {
                    // The compiler and static libraries load off the UI thread
                    // on the first query, and unload when idle.
                    let mut compiler = None;
                    // Failed queries drop their compiler before the worker
                    // goes idle, so track memory to release separately.
                    let mut used_since_release = false;

                    loop {
                        // With nothing to unload, wait without waking up.
                        let idle = used_since_release.then_some(IDLE_LIMIT);
                        let query = match worker_queue.next(idle) {
                            Work::Query(query) => query,
                            Work::Idle => {
                                compiler = None;
                                RUNNING.store(false, Ordering::Relaxed);
                                if mem::take(&mut used_since_release) {
                                    release_freed_memory();
                                }
                                continue;
                            }
                        };

                        if query.cancelled.load(Ordering::Relaxed) || query.reply.is_canceled() {
                            continue;
                        }

                        used_since_release = true;
                        RUNNING.store(true, Ordering::Relaxed);
                        let loaded = compiler.take().map_or_else(Compiler::new, Ok);
                        let result = loaded.and_then(|mut loaded| {
                            let cancelled = query.cancelled.clone();
                            let result = loaded.query(
                                &query.source,
                                query.offset,
                                query.phase,
                                query.kind,
                                move || cancelled.load(Ordering::Relaxed),
                            );

                            // Hard interrupts/errors can leave a partially
                            // updated TS program, so the next query loads a
                            // fresh one. Dropping this one first means two
                            // never coexist. Cooperative TS cancellation
                            // returns Ok(None) and safely keeps the warm compiler.
                            if result.is_ok() {
                                compiler = Some(loaded);
                            }

                            result
                        });
                        let _ = query.reply.send(result.and_then(|result| {
                            result.ok_or_else(|| "Script language query was cancelled".into())
                        }));
                    }
                })
                .map_err(|error| format!("Unable to start script language service: {error}"))?;

            Ok(queue)
        })
        .as_ref()
        .map_err(|error| anyhow!(error.clone()))
}

/// Whether TypeScript is loaded, or loading for a query. It loads for
/// completions only, so that reading a script does not load it for hover or
/// signature help.
pub fn is_running() -> bool {
    RUNNING.load(Ordering::Relaxed)
}

fn check(source: &str, offset: usize) -> Result<()> {
    if source.len() > SOURCE_LIMIT {
        bail!("Script intelligence supports sources up to 256 KiB");
    }

    if !source.is_char_boundary(offset) {
        bail!("Script intelligence cursor is not a UTF-8 boundary");
    }

    Ok(())
}

async fn query_json<T>(
    source: String,
    offset: usize,
    phase: ScriptPhase,
    kind: &'static str,
    parse: impl FnOnce(&str) -> serde_json::Result<T>,
) -> Result<T> {
    check(&source, offset)?;

    let offset = source[..offset].encode_utf16().count();
    let cancelled = Arc::new(AtomicBool::new(false));
    let _cancellation = CancelOnDrop(cancelled.clone());
    let (reply, response) = oneshot::channel();

    worker()?
        .push(Query {
            source,
            offset,
            phase,
            kind,
            cancelled,
            reply,
        })
        .await;

    let result = response
        .await
        .context("Script language service stopped")?
        .map_err(anyhow::Error::msg)?;

    parse(&result)
        .with_context(|| format!("Invalid TypeScript {} response", kind.trim_end_matches('s')))
}

pub async fn completions(
    source: String,
    offset: usize,
    phase: ScriptPhase,
) -> Result<Vec<CompletionItem>> {
    check(&source, offset)?;
    if let Some(items) = members::completions(&source, offset, phase) {
        return Ok(items);
    }

    typescript_completions(source, offset, phase).await
}

pub(crate) async fn typescript_completions(
    source: String,
    offset: usize,
    phase: ScriptPhase,
) -> Result<Vec<CompletionItem>> {
    query_json(source, offset, phase, "completions", |s| from_str(s)).await
}

pub async fn signature_help(
    source: String,
    offset: usize,
    phase: ScriptPhase,
) -> Result<Option<SignatureHelp>> {
    query_json(source, offset, phase, "signature", |s| from_str(s)).await
}

pub async fn hover(source: String, offset: usize, phase: ScriptPhase) -> Result<Option<Hover>> {
    query_json(source, offset, phase, "hover", |s| from_str(s)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next_query(queue: &Queue) -> Query {
        let Work::Query(query) = queue.next(Some(Duration::ZERO)) else {
            panic!("expected a query");
        };

        query
    }

    fn query(source: &str) -> (Query, oneshot::Receiver<Result<String, String>>) {
        let (reply, receiver) = oneshot::channel();
        let query = Query {
            source: source.into(),
            offset: 0,
            phase: ScriptPhase::PreRequest,
            kind: "completions",
            cancelled: Arc::new(AtomicBool::new(false)),
            reply,
        };

        (query, receiver)
    }

    #[test]
    fn cold_start_queue_keeps_latest_query_after_cancelled_typeahead() {
        let queue = Queue::default();
        let mut receivers = Vec::new();

        for _ in 0..QUEUE_LIMIT {
            let (query, receiver) = query("older input");
            smol::block_on(queue.push(query));
            receivers.push(receiver);
        }

        drop(receivers);
        let (latest, _receiver) = query("latest input");
        smol::block_on(queue.push(latest));

        assert_eq!(next_query(&queue).source, "latest input");
        assert!(queue.pending.lock().unwrap().is_empty());
    }

    #[test]
    fn full_live_queue_preserves_the_waiting_query_until_capacity_is_available() {
        let queue = Queue::default();
        let mut receivers = Vec::new();

        for _ in 0..QUEUE_LIMIT {
            let (query, receiver) = query("other editor");
            smol::block_on(queue.push(query));
            receivers.push(receiver);
        }

        let (latest, _receiver) = query("final input");
        let mut enqueue = Box::pin(queue.push(latest));
        assert!(smol::block_on(smol::future::poll_once(&mut enqueue)).is_none());
        assert_eq!(queue.pending.lock().unwrap().len(), QUEUE_LIMIT);

        // The waiting future resumes after a pop and retains its actual query.
        assert_eq!(next_query(&queue).source, "other editor");
        smol::block_on(enqueue);

        for _ in 1..QUEUE_LIMIT {
            assert_eq!(next_query(&queue).source, "other editor");
        }

        assert_eq!(next_query(&queue).source, "final input");
        assert!(queue.pending.lock().unwrap().is_empty());
    }

    #[test]
    fn idle_worker_is_told_to_unload_until_a_query_arrives() {
        let queue = Queue::default();
        assert!(matches!(queue.next(Some(Duration::ZERO)), Work::Idle));

        let (latest, _receiver) = query("latest input");
        smol::block_on(queue.push(latest));
        assert_eq!(next_query(&queue).source, "latest input");
        assert!(matches!(queue.next(Some(Duration::ZERO)), Work::Idle));
    }
}
