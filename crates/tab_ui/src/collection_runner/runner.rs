use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    str::FromStr,
    sync::Arc,
    time::{Duration, Instant},
};

use collection::{Collection, FileEntry, SharedSettings};
use environment::{EnvironmentSession, EnvironmentSessions};
use gpui_kit::component::input::InputState;
use gpui_kit::*;
use request::{
    CookieJar, Execution, ExecutionFailure, ExecutionInfo, LocalVariables, Request,
    RequestExecutor, RequestVariables,
};

use super::data_file::{self, DataRow};
use super::results::ResultsState;
use super::run::{
    Cursor, KEPT_BODY_LIMIT, Position, RunRequest, RunResult, Totals, chosen_request,
};
use crate::Environments;
use crate::cookies::Cookies;
use crate::request_settings;
use crate::ui;
use crate::variables::read_entries;

/// Variable values by name.
type Values = HashMap<String, String>;

/// A request of the run sequence, which runs while it is selected.
#[derive(Clone)]
pub(super) struct SequenceItem {
    pub request: RunRequest,
    pub selected: bool,
}

impl SequenceItem {
    fn selected(request: RunRequest) -> Self {
        Self {
            request,
            selected: true,
        }
    }
}

/// A data file whose rows give each iteration its values.
pub(super) struct DataFile {
    pub name: SharedString,
    pub rows: Arc<[DataRow]>,
}

/// The run configuration's advanced settings, with the defaults Postman's
/// runner shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RunOptions {
    /// Keep each response's headers and body to show after the run.
    pub persist_responses: bool,
    /// Leave out the scripts' console output.
    pub logs_off: bool,
    /// End the run when a request cannot be sent or a script fails.
    pub stop_on_error: bool,
    /// Keep the variables that scripts change for the rest of the session.
    pub keep_variables: bool,
    /// Start with an empty cookie jar.
    pub without_cookies: bool,
    /// Keep the cookies that the run's responses set.
    pub save_cookies: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            persist_responses: true,
            logs_off: false,
            stop_on_error: true,
            keep_variables: true,
            without_cookies: false,
            save_cookies: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RunStatus {
    Running,
    Paused,
    Stopped,
    Complete,
}

pub(super) struct Run {
    pub requests: Vec<RunRequest>,
    cursor: Cursor,
    pub results: Vec<RunResult>,
    pub totals: Totals,
    /// How many more bytes of response bodies the run keeps.
    kept_bytes: usize,
    /// Why iterations ended early, after the index of the result that ended
    /// them, shown with the console log.
    pub notes: Vec<(usize, SharedString)>,
    /// Selected requests that were deleted before the run started.
    pub missing: Vec<SharedString>,
    pub status: RunStatus,
    pub iterations: usize,
    delay: Duration,
    data: Option<Arc<[DataRow]>>,
    options: RunOptions,
    /// The environment the run used, if any.
    pub environment: Option<SharedString>,
    pub started_at: chrono::DateTime<chrono::Local>,
    /// Time spent running, leaving out pauses.
    elapsed: Duration,
    resumed_at: Option<Instant>,
    /// Whether a request is being sent.
    sending: bool,
    executor: RequestExecutor,
    session: EnvironmentSession,
    files: Result<(Values, Values), String>,
    settings: Result<SharedSettings, String>,
    /// The run's own jar, and the app's jar that keeps its cookies afterward.
    cookies: Option<(CookieJar, CookieJar)>,
    /// `pm.variables`, which last for the whole run, as in Postman.
    locals: LocalVariables,
    task: Option<Task<()>>,
}

impl Run {
    pub fn duration(&self) -> Duration {
        self.elapsed
            + self
                .resumed_at
                .map_or(Duration::ZERO, |resumed| resumed.elapsed())
    }

    pub fn is_active(&self) -> bool {
        matches!(self.status, RunStatus::Running | RunStatus::Paused)
    }

    /// The request being sent now.
    pub fn in_flight(&self) -> Option<&RunRequest> {
        self.sending
            .then(|| self.cursor.next())
            .flatten()
            .map(|position| &self.requests[position.index])
    }

    /// The iteration being sent, or the last one once the run ends.
    pub fn current_iteration(&self) -> usize {
        self.cursor
            .next()
            .or_else(|| self.results.last().map(|result| result.position))
            .map_or(0, |position| position.iteration)
    }

    /// How many requests the run sends when no script chooses another.
    pub fn planned(&self) -> usize {
        self.requests.len() * self.iterations
    }

    /// The iteration's data file row. Iterations past the last row reuse it.
    fn data_row(&self, iteration: usize) -> DataRow {
        self.data
            .as_ref()
            .and_then(|rows| rows.get(iteration).or(rows.last()))
            .cloned()
            .unwrap_or_default()
    }

    fn variables(&self, position: Position) -> RequestVariables {
        let request = &self.requests[position.index];
        let ((collection, environment), error) = match &self.files {
            Ok((collection, environment)) => ((collection.clone(), environment.clone()), None),
            Err(error) => (Default::default(), Some(error.clone())),
        };
        let (auth, scripts) = match &self.settings {
            Ok(settings) => (settings.auth.clone(), Ok(settings.scripts.clone())),
            Err(error) => (Default::default(), Err(error.clone())),
        };

        RequestVariables::with_environment_session(
            collection,
            environment,
            error,
            self.session.clone(),
        )
        .with_collection_auth(auth)
        .with_collection_scripts(scripts)
        .with_local_variables(self.locals.clone())
        .with_iteration_data(self.data_row(position.iteration))
        .with_info(ExecutionInfo {
            request_name: request.name.to_string(),
            request_id: request.id.to_string(),
            iteration: position.iteration,
            iteration_count: self.iterations,
        })
    }

    fn pause_clock(&mut self) {
        if let Some(resumed) = self.resumed_at.take() {
            self.elapsed += resumed.elapsed();
        }
    }

    fn flush_cookies(&mut self) -> bool {
        let Some((jar, kept)) = self.cookies.take() else {
            return false;
        };
        kept.extend(&jar);
        true
    }
}

/// A collection's or folder's requests, run one after another in the order
/// the run sequence gives them, as Postman's Collection Runner does.
pub struct CollectionRunner {
    /// The collection or folder whose requests run.
    pub path: PathBuf,
    pub(super) name: SharedString,
    /// The directory of the collection, whose variables and scripts apply.
    pub(super) collection: PathBuf,
    pub(super) sequence: Vec<SequenceItem>,
    pub(super) sequence_scroll: UniformListScrollHandle,
    /// The sequence as the collection orders it, which Reset restores.
    original: Vec<RunRequest>,
    /// gRPC and WebSocket requests, which do not run.
    pub(super) other_protocols: usize,
    pub(super) iterations: Option<Entity<InputState>>,
    pub(super) delay: Option<Entity<InputState>>,
    /// The chosen data file, or why it could not be read.
    pub(super) data: Option<Result<DataFile, SharedString>>,
    pub(super) options: RunOptions,
    pub(super) advanced: bool,
    pub(super) run: Option<Run>,
    /// Reads the saved requests before a run starts.
    pub(super) preparing: Option<Task<()>>,
    /// Why the last run could not start.
    pub(super) start_error: Option<SharedString>,
    /// Where the run's results were exported, or why they could not be.
    pub(super) exported: Option<Result<PathBuf, SharedString>>,
    pub(super) results: ResultsState,
    sessions: EnvironmentSessions,
    environments: Entity<Environments>,
    _subscriptions: Vec<Subscription>,
}

impl CollectionRunner {
    /// `requests` are the collection's or folder's saved requests in tree
    /// order, each with the folders that contain it.
    pub fn new(
        path: PathBuf,
        name: SharedString,
        collection: PathBuf,
        requests: impl IntoIterator<Item = (FileEntry, Vec<SharedString>)>,
        sessions: EnvironmentSessions,
        environments: Entity<Environments>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (original, other_protocols) = runnable(requests);
        let subscriptions = vec![
            // The summary names the environment the run uses.
            cx.observe(&environments, |_, _, cx| cx.notify()),
            // A run that ends with its tab still saves its cookies.
            cx.on_release(|this: &mut Self, cx| {
                if this.run.as_mut().is_some_and(Run::flush_cookies) {
                    Cookies::changed(cx);
                }
            }),
        ];

        Self {
            path,
            name,
            collection,
            sequence: selected_sequence(&original),
            sequence_scroll: UniformListScrollHandle::new(),
            original,
            other_protocols,
            iterations: None,
            delay: None,
            data: None,
            options: RunOptions::default(),
            advanced: true,
            run: None,
            preparing: None,
            start_error: None,
            exported: None,
            results: ResultsState::default(),
            sessions,
            environments,
            _subscriptions: subscriptions,
        }
    }

    /// The collection's or folder's name, which the tab shows.
    pub fn name(&self) -> &SharedString {
        &self.name
    }

    /// The collection's name, followed by the folder's when a folder runs.
    pub(super) fn title(&self) -> SharedString {
        if self.path == self.collection {
            self.name.clone()
        } else {
            format!("{} › {}", ui::file_name(&self.collection), self.name).into()
        }
    }

    /// How many of a request's folders are the run's own: the folder that
    /// runs and the folders it is in.
    pub(super) fn folder_depth(&self) -> usize {
        self.path
            .strip_prefix(&self.collection)
            .map_or(0, |folder| folder.components().count())
    }

    fn all_requests_mut(&mut self) -> impl Iterator<Item = &mut RunRequest> {
        self.sequence
            .iter_mut()
            .map(|item| &mut item.request)
            .chain(self.original.iter_mut())
    }

    /// Show the collection's or folder's requests as the sidebar has them
    /// now. Requests keep their place and selection; new ones are added at
    /// the end, selected.
    pub fn refresh(
        &mut self,
        requests: impl IntoIterator<Item = (FileEntry, Vec<SharedString>)>,
        cx: &mut Context<Self>,
    ) {
        let (original, other_protocols) = runnable(requests);
        let mut remaining: HashMap<_, _> = original
            .iter()
            .map(|request| (request.id.clone(), request))
            .collect();
        let mut sequence: Vec<_> = self
            .sequence
            .iter()
            .filter_map(|item| {
                Some(SequenceItem {
                    request: remaining.remove(&item.request.id).cloned()?,
                    selected: item.selected,
                })
            })
            .collect();
        sequence.extend(
            original
                .iter()
                .filter(|request| remaining.contains_key(&request.id))
                .cloned()
                .map(SequenceItem::selected),
        );

        self.sequence = sequence;
        self.original = original;
        self.other_protocols = other_protocols;
        cx.notify();
    }

    /// Follow a request renamed or moved in the sidebar. One moved out of
    /// the collection or folder no longer runs here.
    pub fn relocate_request(
        &mut self,
        id: &str,
        path: &Path,
        name: SharedString,
        folders: Vec<SharedString>,
        cx: &mut Context<Self>,
    ) {
        if !path.starts_with(&self.path) {
            self.sequence.retain(|item| item.request.id.as_ref() != id);
            self.original.retain(|request| request.id.as_ref() != id);
        } else {
            for request in self
                .all_requests_mut()
                .filter(|request| request.id.as_ref() == id)
            {
                request.path = path.to_path_buf();
                request.name = name.clone();
                request.folders = folders.clone();
            }
        }
        cx.notify();
    }

    /// Follow a collection or folder renamed or moved in the sidebar.
    /// `collection` is the directory of the collection it is in now.
    pub fn relocate(
        &mut self,
        previous: &Path,
        path: &Path,
        name: SharedString,
        collection: &Path,
        cx: &mut Context<Self>,
    ) {
        let moved = |old: &Path| {
            let inner = old.strip_prefix(previous).ok()?;
            // Joining an empty path would add a trailing separator.
            Some(if inner.as_os_str().is_empty() {
                path.to_path_buf()
            } else {
                path.join(inner)
            })
        };
        let Some(source) = moved(&self.path) else {
            return;
        };

        if self.path == previous {
            self.name = name;
        }
        self.path = source;
        self.collection = collection.to_path_buf();

        for request in self.all_requests_mut() {
            if let Some(path) = moved(&request.path) {
                request.path = path;
            }
        }
        cx.notify();
    }

    pub fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.iterations_state(window, cx);
        self.delay_state(window, cx);
    }

    pub(super) fn iterations_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        self.iterations
            .get_or_insert_with(|| number_input("1", 1., window, cx))
            .clone()
    }

    pub(super) fn delay_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        self.delay
            .get_or_insert_with(|| number_input("0", 0., window, cx))
            .clone()
    }

    /// How many times the sequence runs. An empty or zero field runs it once.
    fn iteration_count(&self, cx: &App) -> usize {
        parsed_input(&self.iterations, cx)
            .filter(|&count| count > 0)
            .unwrap_or(1)
    }

    fn delay_value(&self, cx: &App) -> Duration {
        Duration::from_millis(parsed_input(&self.delay, cx).unwrap_or(0))
    }

    pub(super) fn selected_count(&self) -> usize {
        self.sequence.iter().filter(|item| item.selected).count()
    }

    /// Whether the sequence is the collection's order with every request
    /// selected, which Reset restores.
    pub(super) fn is_original(&self) -> bool {
        self.sequence.len() == self.original.len()
            && self
                .sequence
                .iter()
                .zip(&self.original)
                .all(|(item, request)| item.selected && item.request.id == request.id)
    }

    pub(super) fn select_all(&mut self, selected: bool, cx: &mut Context<Self>) {
        for item in &mut self.sequence {
            item.selected = selected;
        }
        cx.notify();
    }

    /// Restore the collection's order with every request selected.
    pub(super) fn reset_sequence(&mut self, cx: &mut Context<Self>) {
        self.sequence = selected_sequence(&self.original);
        cx.notify();
    }

    pub(super) fn move_item(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from == to || from >= self.sequence.len() || to >= self.sequence.len() {
            return;
        }

        let item = self.sequence.remove(from);
        self.sequence.insert(to, item);
        cx.notify();
    }

    /// Choose a CSV or JSON file whose rows give each iteration its values,
    /// and run as many iterations as it has, as Postman does.
    pub(super) fn choose_data_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        ui::pick_path(false, "Select", window, cx, |_, path, window, cx| {
            let read = path.clone();
            let rows = cx.background_spawn(async move {
                std::fs::read(&read)
                    .map_err(|error| format!("The data file cannot be read: {error}"))
                    .and_then(|bytes| data_file::parse(&read, &bytes))
            });

            cx.spawn_in(window, async move |this, cx| {
                let rows = rows.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    let data = rows
                        .map(|rows| {
                            let count = rows.len();
                            this.iterations_state(window, cx).update(cx, |input, cx| {
                                input.set_value(count.to_string(), window, cx)
                            });
                            DataFile {
                                name: ui::file_name(&path),
                                rows: rows.into(),
                            }
                        })
                        .map_err(SharedString::from);
                    this.data = Some(data);
                    cx.notify();
                });
            })
            .detach();
        });
    }

    /// Start a run of the selected requests with the run configuration.
    /// Each runs as it is saved now, which is read off the UI thread first.
    pub(super) fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preparing.is_some() || self.run.as_ref().is_some_and(Run::is_active) {
            return;
        }

        let selected: Vec<_> = self
            .sequence
            .iter()
            .filter(|item| item.selected)
            .map(|item| item.request.clone())
            .collect();
        if selected.is_empty() {
            return;
        }

        analytics::capture(
            "collection_run_started",
            serde_json::json!({ "requests": selected.len() }),
            cx,
        );

        // What the run uses is taken now, so changing the environment or
        // moving the source while it prepares changes nothing about it.
        let collection = self.collection.clone();
        let (environment, environment_path) = {
            let environments = self.environments.read(cx);
            (environments.active().cloned(), environments.active_path())
        };
        let snapshot = cx.background_spawn(async move {
            let mut requests = Vec::new();
            let mut missing = Vec::new();
            for request in &selected {
                match saved(request, &collection) {
                    Some(request) => requests.push(request),
                    None => missing.push(request.name.clone()),
                }
            }

            Snapshot {
                requests,
                missing,
                files: read_entries(&collection.join("environment.toml")).and_then(|values| {
                    let environment = environment_path
                        .as_deref()
                        .map_or_else(|| Ok(HashMap::new()), read_entries)?;
                    Ok((values, environment))
                }),
                settings: Collection::load_settings(&collection).map_err(|error| error.to_string()),
                collection,
                environment,
            }
        });

        self.start_error = None;
        self.preparing = Some(cx.spawn_in(window, async move |this, cx| {
            let snapshot = snapshot.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.preparing = None;
                this.begin(snapshot, window, cx);
            });
        }));
        cx.notify();
    }

    fn begin(&mut self, snapshot: Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        let Snapshot {
            requests,
            missing,
            files,
            settings,
            collection,
            environment,
        } = snapshot;
        if requests.is_empty() {
            self.start_error = Some("The selected requests are no longer saved.".into());
            cx.notify();
            return;
        }

        let options = self.options;
        let preferences = request_settings::preferences(cx);
        let collection_environment = collection.join("environment.toml");

        // Without Keep variable values, the run changes a copy of the session.
        let session = self.sessions.for_path(Some(&collection_environment));
        let session = if options.keep_variables {
            session
        } else {
            session.fork()
        };

        // The run's jar: the app's own, a copy whose changes are dropped, or
        // an empty jar whose cookies the app's jar takes afterward.
        let (jar, cookies) = match preferences.cookie_jar.then(|| Cookies::jar(cx)) {
            None => (None, None),
            Some(shared) if options.without_cookies => {
                let jar = CookieJar::new();
                let kept = options.save_cookies.then(|| (jar.clone(), shared));
                (Some(jar), kept)
            }
            Some(shared) if options.save_cookies => (Some(shared), None),
            Some(shared) => (Some(shared.copy()), None),
        };

        let mut executor = match RequestExecutor::new(&preferences) {
            Ok(executor) => executor,
            Err(error) => {
                self.start_error = Some(error.to_string().into());
                cx.notify();
                return;
            }
        };
        if let Some(jar) = jar {
            executor = executor.with_cookie_jar(jar);
        }

        let iterations = self.iteration_count(cx);
        self.exported = None;
        self.run = Some(Run {
            cursor: Cursor::new(requests.len(), iterations),
            requests,
            results: Vec::new(),
            totals: Totals::default(),
            kept_bytes: KEPT_BODY_LIMIT,
            notes: Vec::new(),
            missing,
            status: RunStatus::Running,
            iterations,
            delay: self.delay_value(cx),
            data: self
                .data
                .as_ref()
                .and_then(|data| data.as_ref().ok())
                .map(|data| data.rows.clone()),
            options,
            environment,
            started_at: chrono::Local::now(),
            elapsed: Duration::ZERO,
            resumed_at: None,
            sending: false,
            executor,
            session,
            files,
            settings,
            cookies,
            locals: LocalVariables::default(),
            task: None,
        });
        self.close_detail(cx);
        self.reset_results(cx);
        self.resume(window, cx);
    }

    /// Show the run configuration to start another run.
    pub(super) fn new_run(&mut self, cx: &mut Context<Self>) {
        if self.run.as_ref().is_some_and(Run::is_active) {
            return;
        }

        self.run = None;
        self.close_detail(cx);
    }

    pub(super) fn resume(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(run) = self.run.as_mut().filter(|run| run.is_active()) else {
            return;
        };

        run.status = RunStatus::Running;
        run.resumed_at.get_or_insert_with(Instant::now);

        // A request sent before pausing finishes in the task that sent it,
        // which then goes on.
        if run.sending {
            cx.notify();
            return;
        }

        run.task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok(Some(delay)) = this.update(cx, |this, _| this.delay()) else {
                    return;
                };
                if !delay.is_zero() {
                    cx.background_executor().timer(delay).await;
                }

                // Pausing during the delay keeps the request from going out.
                let Ok(Some((position, send))) = this.update(cx, |this, cx| this.send(cx)) else {
                    return;
                };
                let result = send.await;

                let Ok(true) = this.update_in(cx, |this, window, cx| {
                    this.record(position, result, window, cx)
                }) else {
                    return;
                };
            }
        }));
        cx.notify();
    }

    /// Finish the request being sent, then wait.
    pub(super) fn pause(&mut self, cx: &mut Context<Self>) {
        if let Some(run) = &mut self.run
            && run.status == RunStatus::Running
        {
            run.status = RunStatus::Paused;
            run.pause_clock();
            cx.notify();
        }
    }

    /// End the run, cancelling the request being sent.
    pub(super) fn stop(&mut self, cx: &mut Context<Self>) {
        if self.run.as_ref().is_some_and(Run::is_active) {
            self.finish(RunStatus::Stopped, cx);
        }
    }

    /// How long to wait before the next request, while the run goes on.
    /// Like Postman, the delay comes between requests.
    fn delay(&self) -> Option<Duration> {
        let run = self
            .run
            .as_ref()
            .filter(|run| run.status == RunStatus::Running)?;
        run.cursor.next()?;

        Some(if run.results.is_empty() {
            Duration::ZERO
        } else {
            run.delay
        })
    }

    fn send(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(Position, Task<Result<Execution, ExecutionFailure>>)> {
        let run = self
            .run
            .as_mut()
            .filter(|run| run.status == RunStatus::Running)?;
        let position = run.cursor.next()?;
        let send = run.executor.execute(
            run.requests[position.index].request.clone(),
            run.variables(position),
        );
        run.sending = true;
        // The header names the request being sent.
        cx.notify();

        Some((position, cx.background_spawn(send)))
    }

    /// Keep a request's result and move on. Returns whether the run goes on.
    fn record(
        &mut self,
        position: Position,
        result: Result<Execution, ExecutionFailure>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(run) = &mut self.run else {
            return false;
        };
        run.sending = false;

        let result = RunResult::new(
            position,
            run.requests[position.index].request.method,
            result,
            run.options.persist_responses.then_some(&mut run.kept_bytes),
            !run.options.logs_off,
        );
        run.totals.add(&result);
        if result.is_error() && run.options.stop_on_error {
            run.cursor.finish();
        } else if let Some(note) = run
            .cursor
            .advance(chosen_request(&result.scripts), &run.requests)
        {
            run.notes.push((run.results.len(), note.into()));
        }
        run.results.push(result);
        let more = run.cursor.next().is_some();
        let running = run.status == RunStatus::Running;

        self.result_added(cx);
        // Responses may have set cookies, and scripts changed variables that
        // other tabs show.
        Cookies::changed(cx);
        window.refresh();

        if !more {
            self.finish(RunStatus::Complete, cx);
            return false;
        }

        cx.notify();
        running
    }

    fn finish(&mut self, status: RunStatus, cx: &mut Context<Self>) {
        let Some(run) = &mut self.run else {
            return;
        };

        run.status = status;
        run.sending = false;
        run.pause_clock();
        // Ending the task cancels a request that is being sent.
        run.task = None;

        run.flush_cookies();
        Cookies::changed(cx);
        cx.notify();
    }
}

/// What a run reads from the collection before it starts.
struct Snapshot {
    requests: Vec<RunRequest>,
    missing: Vec<SharedString>,
    files: Result<(Values, Values), String>,
    settings: Result<SharedSettings, String>,
    collection: PathBuf,
    environment: Option<SharedString>,
}

fn selected_sequence(requests: &[RunRequest]) -> Vec<SequenceItem> {
    requests
        .iter()
        .cloned()
        .map(SequenceItem::selected)
        .collect()
}

/// The HTTP requests that run, and how many requests of other protocols
/// are left out.
fn runnable(
    requests: impl IntoIterator<Item = (FileEntry, Vec<SharedString>)>,
) -> (Vec<RunRequest>, usize) {
    let mut other_protocols = 0;
    let requests = requests
        .into_iter()
        .filter_map(|(file, folders)| match file.request {
            Request::Http(request) => Some(RunRequest {
                path: file.path,
                id: file.id.into(),
                name: file.name.into(),
                folders,
                request,
            }),
            _ => {
                other_protocols += 1;
                None
            }
        })
        .collect();

    (requests, other_protocols)
}

/// The request as its file holds it now, with its files resolved from the
/// collection. None once it is no longer saved as this HTTP request.
fn saved(request: &RunRequest, collection: &Path) -> Option<RunRequest> {
    let Ok(FileEntry {
        id,
        name,
        request: Request::Http(saved),
        ..
    }) = FileEntry::from_path(&request.path)
    else {
        return None;
    };

    (id == request.id.as_ref()).then(|| RunRequest {
        name: name.into(),
        request: match Request::Http(saved).resolved_from(collection) {
            Request::Http(request) => request,
            _ => unreachable!("resolving keeps the protocol"),
        },
        ..request.clone()
    })
}

fn parsed_input<T: FromStr>(input: &Option<Entity<InputState>>, cx: &App) -> Option<T> {
    input.as_ref()?.read(cx).value().trim().parse().ok()
}

fn number_input(
    value: &str,
    min: f64,
    window: &mut Window,
    cx: &mut Context<CollectionRunner>,
) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(value)
            .validate(|value, _| value.bytes().all(|byte| byte.is_ascii_digit()))
            .min(min)
    })
}

impl Render for CollectionRunner {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(run) = &self.run {
            self.results_page(run, cx)
        } else {
            self.setup(window, cx)
        }
    }
}
