use anyhow::{Context as _, Error, Result, bail};
use collection::CollectionRegistry;
use flow::{BlockKind, BlockType, Flow, FlowLibrary, RunEvent, RunOptions, SavedRequest};
use request::Request;
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use crate::{
    Storage,
    collections::{check_skipped, load, lock_for_edit, read},
    execution,
};

/// The most Log values a run returns. Later ones are counted, not returned.
const MAX_LOGS: usize = 1000;

pub fn list(storage: &Storage, query: &str) -> Result<Value> {
    // Flows that 0.1.22 saved in collections are listed too.
    read(storage);
    let library = load_library(&storage.flows)?;
    let query = query.to_lowercase();

    let flows: Vec<Value> = library
        .flows()
        .iter()
        .filter(|saved| saved.name.to_lowercase().contains(&query))
        .map(|saved| {
            json!({
                "path": saved.path,
                "id": saved.id,
                "name": saved.name,
                "blocks": saved.flow.blocks.len(),
            })
        })
        .collect();
    Ok(json!(flows))
}

// Loading the collections first moves the flows that 0.1.22 saved
// in them, so the flows read next include them.
pub fn get(storage: &Storage, path: &Path) -> Result<Value> {
    let registry = load(storage)?;
    let library = load_library(&storage.flows)?;
    flow_json(&library, &registry, path)
}

pub fn create(storage: &Storage, name: &str, flow: Option<Flow>) -> Result<Value> {
    let _lock = lock_for_edit(&storage.flows)?;
    let registry = load(storage)?;
    let mut library = load_library(&storage.flows)?;

    let flow = flow.unwrap_or_else(Flow::starter);
    flow.check().map_err(Error::msg)?;
    let path = library.create(name, flow)?;
    flow_json(&library, &registry, &path)
}

pub fn update(storage: &Storage, path: &Path, expected_id: &str, flow: Flow) -> Result<Value> {
    let _lock = lock_for_edit(&storage.flows)?;
    let registry = load(storage)?;
    let mut library = load_library(&storage.flows)?;

    flow.check().map_err(Error::msg)?;
    library.update(path, expected_id, flow)?;
    flow_json(&library, &registry, path)
}

pub fn rename(storage: &Storage, path: &Path, expected_id: &str, name: &str) -> Result<Value> {
    let _lock = lock_for_edit(&storage.flows)?;
    read(storage);
    let mut library = load_library(&storage.flows)?;

    library.rename(path, expected_id, name)?;
    let saved = library.get(path).context("Renamed flow was not found")?;
    Ok(json!({"path": saved.path, "id": saved.id, "name": saved.name}))
}

pub fn delete(storage: &Storage, path: &Path, confirm: bool) -> Result<Value> {
    if !confirm {
        bail!("Set confirm=true to permanently delete this flow");
    }

    let _lock = lock_for_edit(&storage.flows)?;
    read(storage);
    load_library(&storage.flows)?.delete(path)?;
    Ok(json!({"path": path}))
}

fn load_library(directory: &Path) -> Result<FlowLibrary> {
    let library = FlowLibrary::load(directory);
    // Like collections, the app leaves unreadable flows out, so the CLI is
    // where agents learn which files to fix. Commands must not act on an
    // incomplete view of the flows.
    check_skipped(
        "flows",
        library
            .skipped()
            .iter()
            .map(|skipped| (skipped.path.as_path(), skipped.error.as_str())),
    )?;

    for saved in library.flows() {
        saved
            .path
            .to_str()
            .context("Flow paths must be valid UTF-8")?;
    }
    Ok(library)
}

/// The flow with what an agent needs to connect its HTTP Request blocks:
/// each request's name, URL and the variables that are its inputs.
fn flow_json(library: &FlowLibrary, registry: &CollectionRegistry, path: &Path) -> Result<Value> {
    let saved = library.get(path).context("Unknown saved flow path")?;
    let mut requests = Map::new();

    for block in &saved.flow.blocks {
        if let BlockKind::HttpRequest { request: id } = &block.kind
            && let Some((collection, file)) = registry.request_by_id(id)
        {
            let value = match &file.request {
                Request::Http(request) => json!({
                    "name": file.name,
                    "path": file.path,
                    "method": request.method,
                    "url": request.path,
                    "variables": flow::request_variables(request, collection.auth()),
                }),
                _ => {
                    json!({"name": file.name, "path": file.path, "error": "Flows send HTTP requests only"})
                }
            };
            requests.insert(id.clone(), value);
        }
    }

    Ok(json!({
        "path": saved.path,
        "id": saved.id,
        "name": saved.name,
        "flow": saved.flow,
        "requests": requests,
    }))
}

pub fn blocks() -> Value {
    let blocks: Vec<Value> = BlockType::ALL
        .iter()
        .map(|block_type| {
            let kind = block_type.block_kind();
            let mut settings = serde_json::to_value(&kind).unwrap_or_default();
            let name = settings
                .as_object_mut()
                .and_then(|settings| settings.remove("type"))
                .unwrap_or_default();

            json!({
                "type": name,
                "name": block_type.name(),
                "description": block_type.description(),
                "inputs": kind.inputs(),
                "outputs": kind.outputs(),
                "defaults": settings,
                "runs_at_start": kind.is_source(),
            })
        })
        .collect();

    json!({
        "blocks": blocks,
        "notes": [
            "A block runs when every connected input has a value, and again whenever one receives another. Blocks that run at start do so when none of their inputs are connected.",
            "An http_request block also has an input for each {{variable}} of its request (flows.get lists them). Its send input is an optional trigger, which also fills a {{send}} variable. It sends {body, http: {status, headers, time}, tests, binary} from success for 2xx statuses and from fail otherwise.",
            "evaluate, if and condition expressions are FQL (JSONata); their variables are fields of the input, so write `value1.body.id`, not `$value1`.",
            "for and repeat send each item in its own iteration; a collect block downstream gathers the iteration results into a list once the loop ends.",
            "Variables of condition become outputs condition1, condition2, …; list items become inputs item1, item2, ….",
        ],
    })
}

pub fn evaluate(
    source: &str,
    input: Option<Value>,
    values: HashMap<String, Value>,
) -> Result<Value> {
    let bindings: fql::Bindings = values.into_iter().collect();
    let result = fql::evaluate(source, input.as_ref(), &bindings)?;
    Ok(json!({"defined": result.is_some(), "result": result}))
}

/// The last run of a block.
#[derive(Default)]
struct BlockState {
    runs: usize,
    run: Option<flow::BlockRun>,
}

/// What a run reported so far: each block's latest run and the first logs.
/// Earlier runs are dropped as they are replaced, so long loops keep only
/// what the result shows.
#[derive(Default)]
struct Report {
    states: HashMap<String, BlockState>,
    logs: Vec<Value>,
    logged: usize,
    outputs: Map<String, Value>,
}

impl Report {
    fn record(&mut self, flow: &Flow, event: RunEvent) {
        match event {
            RunEvent::Started { .. } => {}
            RunEvent::Log { block, value, at } => {
                self.logged += 1;
                if self.logs.len() < MAX_LOGS {
                    self.logs.push(json!({
                        "block": block,
                        "value": value,
                        "at_ms": at.as_secs_f64() * 1000.,
                    }));
                }
            }
            RunEvent::Finished(run) => {
                if matches!(
                    flow.block(&run.block).map(|block| &block.kind),
                    Some(BlockKind::Output { .. })
                ) {
                    for (name, value) in &run.inputs {
                        self.outputs.insert(name.clone(), (**value).clone());
                    }
                }

                let state = self.states.entry(run.block.clone()).or_default();
                state.runs += 1;
                state.run = Some(run);
            }
        }
    }
}

pub async fn run(
    storage: &Storage,
    path: &Path,
    input: Option<Value>,
    trust_scripts: bool,
    variables: HashMap<String, String>,
    timeout_ms: Option<u64>,
) -> Result<Value> {
    let registry = load(storage)?;
    let library = load_library(&storage.flows)?;
    let entry = library.get(path).context("Unknown saved flow path")?;
    entry.flow.check().map_err(Error::msg)?;

    let mut requests = HashMap::new();
    let mut sessions: HashMap<PathBuf, environment::EnvironmentSession> = HashMap::new();
    let mut scripted = false;
    for block in &entry.flow.blocks {
        let BlockKind::HttpRequest { request: id } = &block.kind else {
            continue;
        };
        // The run reports a missing request on its block.
        let Some((collection, file)) = registry.request_by_id(id) else {
            continue;
        };
        let Request::Http(request) = &file.request else {
            bail!(
                "Block \"{}\" sends \"{}\", which is not an HTTP request; flows send HTTP requests",
                block.id,
                file.name
            );
        };

        scripted |= !request.scripts.is_empty() || !collection.scripts().is_empty();
        let mut request = request.clone();
        request.body = request
            .body
            .map(|body| body.resolved_from(&collection.path));
        requests.insert(
            id.clone(),
            SavedRequest {
                name: file.name.clone(),
                request,
                collection: collection.local_env().entries.clone(),
                // Variables passed to the command override the collection's,
                // like an active environment.
                environment: variables.clone(),
                variables_error: None,
                scripts: Ok(collection.scripts().clone()),
                auth: collection.auth().clone(),
                session: sessions.entry(collection.path.clone()).or_default().clone(),
            },
        );
    }
    if scripted && !trust_scripts {
        bail!(
            "Read the scripts of the flow's requests and of their collections, then set trust_scripts=true to approve this run"
        );
    }

    let settings = storage.preferences.request_preferences().await?;
    let jar = execution::cookie_jar(&storage.cookies, &settings)?;
    let executor = execution::executor_with_cookies(&settings, jar.as_ref())?;

    let options = RunOptions {
        input,
        requests,
        executor,
    };
    let timeout = Duration::from_millis(timeout_ms.unwrap_or(300_000));
    let mut report = Report::default();
    let summary = smol::future::or(
        async {
            let flow = entry.flow.clone();
            Some(flow::run(flow, options, |event| report.record(&entry.flow, event)).await)
        },
        async {
            smol::Timer::after(timeout).await;
            None
        },
    )
    .await;
    execution::save(jar.as_ref())?;

    Ok(run_json(path, &entry.flow, summary, report, timeout))
}

fn run_json(
    path: &Path,
    flow: &Flow,
    summary: Option<flow::RunSummary>,
    mut report: Report,
    timeout: Duration,
) -> Value {
    let values = |values: &[(String, Arc<Value>)]| {
        values
            .iter()
            .map(|(name, value)| (name.clone(), (**value).clone()))
            .collect::<Map<_, _>>()
    };
    let blocks: Vec<Value> = flow
        .blocks
        .iter()
        .map(|block| {
            let state = report.states.remove(&block.id).unwrap_or_default();
            let run = state.run.as_ref();

            json!({
                "id": block.id,
                "type": serde_json::to_value(&block.kind).ok().and_then(|kind| kind.get("type").cloned()),
                "title": block.title(),
                "runs": state.runs,
                "elapsed_ms": run.map(|run| run.elapsed.as_secs_f64() * 1000.),
                "inputs": run.map(|run| values(&run.inputs)),
                "outputs": run.map(|run| values(&run.outputs)),
                "error": run.and_then(|run| run.error.clone()),
                "notice": run.and_then(|run| run.notice.clone()),
            })
        })
        .collect();

    let (status, stopped, outputs, block_runs, failures, elapsed) = match summary {
        Some(summary) => (
            if summary.stopped.is_some() {
                "stopped"
            } else if summary.failures > 0 {
                "failed"
            } else {
                "succeeded"
            },
            summary.stopped,
            summary.outputs,
            summary.block_runs,
            summary.failures,
            summary.elapsed,
        ),
        None => (
            "stopped",
            Some(format!(
                "Stopped after {} ms; set timeout_ms to wait longer",
                timeout.as_millis()
            )),
            report.outputs,
            blocks
                .iter()
                .map(|block| block["runs"].as_u64().unwrap_or(0) as usize)
                .sum(),
            blocks
                .iter()
                .filter(|block| !block["error"].is_null())
                .count(),
            timeout,
        ),
    };

    json!({
        "path": path,
        "status": status,
        "stopped": stopped,
        "outputs": outputs,
        "elapsed_ms": elapsed.as_secs_f64() * 1000.,
        "block_runs": block_runs,
        "failures": failures,
        "blocks": blocks,
        "logs": report.logs,
        "logs_truncated": report.logged > MAX_LOGS,
    })
}
