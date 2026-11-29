use std::{
    mem,
    path::{Path, PathBuf},
};

use gpui_kit::base::{Tab, Tabs};
use gpui_kit::component::{
    button::*,
    menu::{DropdownMenu, PopupMenuItem},
    *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::actions::{CloseTab, NewGrpcTab, NewTab, NewWebSocketTab, RenameTab, SaveRequest};
use crate::environment_picker::{CreateEnvironmentRequested, EnvironmentPicker};
use crate::flow_panel::FlowPanel;
use crate::history_panel::{HistoryPanel, short_address};
use crate::placeholder::placeholder;
use crate::save_request;
use crate::session::{SavedFile, SavedTab};
use crate::sidebar_ui::{InlineRename, render_rename_input};
use collection::{
    CollectionEditError, Collections, CollectionsEvent, SavedLocation, directory_name,
};
use flow::FlowLibraryError;
use request_eagle_theme::{method_label, protocol_icon};
use tab_ui::{
    CiteOrigin, CollectionPage, CollectionRunner, CookiePage, CreateHttpRequest, EnvironmentEditor,
    Environments, EnvironmentsEvent, FlowEditor, GrpcDraft, RequestDraft, RequestEnded,
    RequestSent, RunCollection, SaveCollection, SaveEnvironment, Storage, WebSocketDraft,
};

// Rendering and virtualization share the same relative geometry at every zoom.
const TAB_WIDTH: Rems = rems(12.);
const TAB_HEIGHT: Rems = rems(2.);
pub(crate) const TAB_BAR_HEIGHT: Rems = rems(2.5);

/// The content of a tab. Each tab owns its page entity, preserving page state
/// when switching tabs.
#[derive(Clone)]
pub(crate) enum Page {
    Request(Entity<RequestDraft>),
    Grpc(Entity<GrpcDraft>),
    WebSocket(Entity<WebSocketDraft>),
    Flow(Entity<FlowEditor>),
    Collection(Entity<CollectionPage>),
    Runner(Entity<CollectionRunner>),
    Environment(Entity<EnvironmentEditor>),
    Cookies(Entity<CookiePage>),
}

macro_rules! dispatch_page {
    ($page:expr, $entity:ident => $body:expr) => {
        match $page {
            Page::Request($entity) => $body,
            Page::Grpc($entity) => $body,
            Page::WebSocket($entity) => $body,
            Page::Flow($entity) => $body,
            Page::Collection($entity) => $body,
            Page::Runner($entity) => $body,
            Page::Environment($entity) => $body,
            Page::Cookies($entity) => $body,
        }
    };
}

macro_rules! dispatch_request {
    ($page:expr, $draft:ident => $body:expr, $($rest:tt)+) => {
        match $page {
            Page::Request($draft) => $body,
            Page::Grpc($draft) => $body,
            Page::WebSocket($draft) => $body,
            $($rest)+
        }
    };
    ($page:expr, $draft:ident => $body:expr $(,)?) => {
        match $page {
            Page::Request($draft) => $body,
            Page::Grpc($draft) => $body,
            Page::WebSocket($draft) => $body,
            _ => {}
        }
    };
}

impl Page {
    fn is_dirty(&self, cx: &App) -> bool {
        dispatch_request!(
            self,
            draft => draft.read(cx).is_dirty(),
            Page::Flow(editor) => editor.read(cx).is_dirty(),
            Page::Collection(page) => page.read(cx).is_dirty(),
            Page::Environment(editor) => editor.read(cx).is_dirty(),
            // A run's results are not saved.
            Page::Runner(_) | Page::Cookies(_) => false,
        )
    }

    /// The method or protocol shown before a request tab's title.
    fn label(&self, cx: &App) -> Option<&'static str> {
        match self {
            Page::Request(draft) => Some(draft.read(cx).request.method.as_str()),
            Page::Grpc(_) => Some("gRPC"),
            Page::WebSocket(_) => Some("WS"),
            _ => None,
        }
    }

    /// Where a request tab's file is saved.
    pub(crate) fn location<'a>(&self, cx: &'a App) -> Option<&'a SavedLocation> {
        dispatch_request!(self, draft => draft.read(cx).storage.location(), _ => None)
    }

    /// The page's entity, which cites name it by.
    fn entity_id(&self) -> EntityId {
        dispatch_page!(self, entity => entity.entity_id())
    }

    pub(crate) fn is_request(&self) -> bool {
        matches!(self, Page::Request(_) | Page::Grpc(_) | Page::WebSocket(_))
    }

    /// Requests and flows are named in their tabs; other tabs after what
    /// they show.
    fn is_renamable(&self) -> bool {
        self.is_request() || matches!(self, Page::Flow(_))
    }

    /// HTTP requests copy as cURL and gRPC requests as grpcurl.
    pub(crate) fn can_copy_as_command(&self) -> bool {
        matches!(self, Page::Request(_) | Page::Grpc(_))
    }

    /// Name a request tab's request before it is saved.
    /// Flows are always saved, so they are renamed in the sidebar.
    fn set_name(&self, name: SharedString, cx: &mut App) {
        dispatch_request!(self, draft => draft.update(cx, |draft, cx| draft.set_name(name, cx)));
    }

    /// The tab as the next launch reopens it. `dirty` is the tab's marker of
    /// unsaved changes. The session is saved while tabs are edited, so a
    /// request is copied only when the session keeps it.
    fn saved(&self, title: &SharedString, dirty: bool, cx: &App) -> SavedTab {
        fn request<R: Clone + Into<request::Request>>(
            title: &SharedString,
            storage: &Storage,
            request: &R,
            dirty: bool,
        ) -> SavedTab {
            SavedTab::Request {
                title: title.to_string(),
                file: storage.location().map(|location| SavedFile {
                    path: location.path.clone(),
                    id: location.id.clone(),
                    collection: location.collection.clone(),
                }),
                name: match storage {
                    Storage::Unsaved { name } => name.as_ref().map(ToString::to_string),
                    Storage::Saved(_) => None,
                },
                draft: (storage.location().is_none() || dirty).then(|| request.clone().into()),
            }
        }

        dispatch_request!(
            self,
            draft => {
                let draft = draft.read(cx);
                request(title, &draft.storage, &draft.request, dirty)
            },
            Page::Flow(editor) => {
                let editor = editor.read(cx);
                SavedTab::Flow {
                    path: editor.path.clone(),
                    id: editor.id.to_string(),
                    draft: dirty.then(|| Box::new(editor.flow().clone())),
                }
            }
            Page::Collection(page) => SavedTab::Collection {
                path: page.read(cx).path.clone(),
            },
            Page::Runner(runner) => SavedTab::Runner {
                path: runner.read(cx).path.clone(),
            },
            Page::Environment(editor) => SavedTab::Environment {
                name: editor.read(cx).name.to_string(),
            },
            Page::Cookies(_) => SavedTab::Cookies,
        )
    }

    /// The name a page gives its tab. Pages without one keep the title their
    /// tab opened with, such as Untitled 2.
    fn title(&self, cx: &App) -> Option<SharedString> {
        dispatch_request!(
            self,
            draft => draft.read(cx).storage.name(),
            Page::Flow(editor) => Some(editor.read(cx).name.clone()),
            Page::Collection(page) => Some(page.read(cx).name().to_owned().into()),
            Page::Runner(runner) => Some(runner.read(cx).name().clone()),
            Page::Environment(editor) => Some(editor.read(cx).name.clone()),
            Page::Cookies(_) => None,
        )
    }

    /// A request tab's request, as edited.
    fn request(&self, cx: &App) -> Option<request::Request> {
        dispatch_request!(self, draft => Some(draft.read(cx).request.clone().into()), _ => None)
    }

    /// What the page edits, as the prompts about saving it call it.
    fn kind(&self) -> &'static str {
        match self {
            Page::Request(_) | Page::Grpc(_) | Page::WebSocket(_) => "request",
            Page::Flow(_) => "flow",
            Page::Collection(_) => "collection",
            Page::Environment(_) => "environment",
            Page::Runner(_) | Page::Cookies(_) => "tab",
        }
    }

    fn icon(&self) -> Option<&'static str> {
        match self {
            Page::Request(_) | Page::Grpc(_) | Page::WebSocket(_) => None,
            Page::Flow(_) => Some("icons/workflow.svg"),
            Page::Collection(_) => Some("icons/package.svg"),
            Page::Runner(_) => Some("icons/square-play.svg"),
            Page::Environment(_) => Some("icons/globe.svg"),
            Page::Cookies(_) => Some("icons/cookie.svg"),
        }
    }

    /// Redraw the tab strip only when the tab's title, label or dirty marker
    /// changes. Every change is reported, so the session can be saved.
    fn observe(&self, id: u64, cx: &mut Context<MainView>) -> Subscription {
        let on_change = move |this: &mut MainView, cx: &mut Context<MainView>| {
            let Some(index) = this.tab_by_id(id) else {
                return;
            };
            cx.emit(TabEdited);

            let tab = &mut this.tabs[index];
            let title = tab.page.title(cx).unwrap_or_else(|| tab.title.clone());
            let label = tab.page.label(cx);
            let dirty = tab.page.is_dirty(cx);

            if tab.title != title || tab.label != label || tab.dirty != dirty {
                tab.title = title;
                tab.label = label;
                tab.dirty = dirty;
                cx.notify();
            }
        };

        dispatch_page!(self, entity => cx.observe(entity, move |this, _, cx| on_change(this, cx)))
    }

    /// Keep the requests a request tab sends in history, and count them in
    /// usage data.
    fn record_history(
        &self,
        history: Entity<HistoryPanel>,
        cx: &mut Context<MainView>,
    ) -> Vec<Subscription> {
        fn record<T: EventEmitter<RequestSent>>(
            page: &Entity<T>,
            history: Entity<HistoryPanel>,
            cx: &mut Context<MainView>,
        ) -> Subscription {
            cx.subscribe(page, move |_, _, sent: &RequestSent, cx| {
                let protocol = match sent.record.request {
                    request::Request::Http(_) => "http",
                    request::Request::Grpc(_) => "grpc",
                    request::Request::WebSocket(_) => "websocket",
                };
                analytics::capture(
                    "request_sent",
                    serde_json::json!({ "protocol": protocol, "saved": sent.saved }),
                    cx,
                );

                history.update(cx, |history, cx| history.record(sent, cx));
            })
        }

        /// gRPC calls and WebSocket connections are kept when they start,
        /// and how they ended when they end, which `stopped` tells for one
        /// whose tab closes first.
        fn end<T: EventEmitter<RequestEnded>>(
            page: &Entity<T>,
            history: Entity<HistoryPanel>,
            stopped: fn(&T) -> Option<RequestEnded>,
            cx: &mut Context<MainView>,
        ) -> Subscription {
            // The tab's subscriptions end before its page is released, so
            // this one lasts until then.
            let closing = history.downgrade();
            cx.observe_release(page, move |_, page, cx| {
                if let Some(ended) = stopped(page) {
                    let _ = closing.update(cx, |history, cx| history.end(&ended, cx));
                }
            })
            .detach();

            cx.subscribe(page, move |_, _, ended: &RequestEnded, cx| {
                history.update(cx, |history, cx| history.end(ended, cx));
            })
        }

        match self {
            Page::Request(draft) => vec![record(draft, history, cx)],
            Page::Grpc(draft) => vec![
                record(draft, history.clone(), cx),
                end(draft, history, GrpcDraft::stopped, cx),
            ],
            Page::WebSocket(draft) => vec![
                record(draft, history.clone(), cx),
                end(draft, history, WebSocketDraft::stopped, cx),
            ],
            _ => Vec::new(),
        }
    }

    fn prepare(&self, window: &mut Window, cx: &mut App) {
        dispatch_page!(self, entity => entity.update(cx, |page, cx| page.prepare(window, cx)));
    }

    fn render(&self) -> AnyElement {
        fn cached<T: Render + 'static>(view: &Entity<T>) -> AnyElement {
            view.clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element()
        }

        match self {
            // Only the request editor's expensive children are cached; selecting
            // a response must not invalidate a cache around the entire page.
            Page::Request(draft) => draft.clone().into_any_element(),
            Page::Grpc(draft) => draft.clone().into_any_element(),
            // The message log changes while streaming; the draft caches its controls.
            Page::WebSocket(draft) => draft.clone().into_any_element(),
            // The canvas redraws while it is dragged or runs.
            Page::Flow(editor) => editor.clone().into_any_element(),
            Page::Collection(page) => cached(page),
            Page::Runner(runner) => cached(runner),
            Page::Environment(editor) => cached(editor),
            Page::Cookies(page) => cached(page),
        }
    }
}

pub(crate) struct PageTab {
    pub(crate) id: u64,
    pub(crate) title: SharedString,
    pub(crate) label: Option<&'static str>,
    dirty: bool,
    /// How many changes from outside the app the tab's saved request or flow
    /// had taken when the tab was opened from it or last saved.
    outside_changes: u64,
    pub(crate) page: Page,
    /// The history entry the tab was opened from.
    history: Option<String>,
    _subscriptions: Vec<Subscription>,
}

/// Why a tab was not saved.
enum SaveFailure {
    /// What the tab edits was changed outside the app, so the tab asks
    /// whose changes to keep.
    ChangedOnDisk,
    Error(String),
}

impl From<CollectionEditError> for SaveFailure {
    fn from(error: CollectionEditError) -> Self {
        match error {
            CollectionEditError::ChangedOnDisk => Self::ChangedOnDisk,
            error => Self::Error(error.to_string()),
        }
    }
}

impl From<FlowLibraryError> for SaveFailure {
    fn from(error: FlowLibraryError) -> Self {
        match error {
            FlowLibraryError::ChangedOnDisk => Self::ChangedOnDisk,
            error => Self::Error(error.to_string()),
        }
    }
}

enum TabFollow {
    Keep,
    Reopen,
    Close,
}

/// The page of a tab changed, such as a request being edited in it.
pub(crate) struct TabEdited;

impl EventEmitter<TabEdited> for MainView {}

pub(crate) struct MainView {
    pub(crate) tabs: Vec<PageTab>,
    pub(crate) selected: Option<usize>,
    next_id: u64,
    scroll: ScrollHandle,
    scroll_to_tab: Option<usize>,
    focus: FocusHandle,
    pending_close: Option<u64>,
    /// The tab that could not be saved, because what it edits was changed
    /// outside the app. It asks whose changes to keep.
    changed_on_disk: Option<u64>,
    rename: Option<InlineRename<u64>>,
    save_error: Option<String>,
    variable_sessions: environment::EnvironmentSessions,
    pub(crate) environments: Entity<Environments>,
    environment_picker: Entity<EnvironmentPicker>,
    collections: Entity<Collections>,
    /// Stores saved flows.
    flows: Entity<FlowPanel>,
    /// Keeps the requests that tabs send.
    history: Entity<HistoryPanel>,
    _subscriptions: [Subscription; 3],
}

impl MainView {
    /// Reopens `tabs`, the tabs open when the app last closed. Without any,
    /// the placeholder offers ways to open one.
    // The sidebar's sections are handed over once, at startup.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        environments: Entity<Environments>,
        collections: Entity<Collections>,
        flows: Entity<FlowPanel>,
        history: Entity<HistoryPanel>,
        tabs: Vec<SavedTab>,
        selected_tab: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let environment_picker =
            cx.new(|cx| EnvironmentPicker::new(environments.clone(), window, cx));
        let subscriptions = [
            cx.subscribe_in(
                &environment_picker,
                window,
                |this, _, _: &CreateEnvironmentRequested, window, cx| {
                    this.create_environment(window, cx)
                },
            ),
            cx.subscribe(&environments, Self::on_environments_event),
            cx.subscribe_in(&collections, window, Self::on_collections_event),
        ];

        let mut view = Self {
            tabs: Vec::new(),
            selected: None,
            next_id: 1,
            scroll: ScrollHandle::new(),
            scroll_to_tab: None,
            focus: cx.focus_handle(),
            pending_close: None,
            changed_on_disk: None,
            rename: None,
            save_error: None,
            variable_sessions: environment::EnvironmentSessions::default(),
            environments,
            environment_picker,
            collections,
            flows,
            history,
            _subscriptions: subscriptions,
        };

        let mut selected = None;
        for (index, tab) in tabs.into_iter().enumerate() {
            if view.restore_tab(tab, window, cx) && selected_tab == Some(index) {
                selected = view.selected;
            }
        }

        if let Some(index) = selected {
            view.select_tab(index, cx);
        }

        view
    }

    fn tab_by_id(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    fn subscribe_save<T: EventEmitter<E> + 'static, E: 'static>(
        &mut self,
        index: usize,
        entity: &Entity<T>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.tabs[index].id;
        let subscription = cx.subscribe_in(entity, window, move |this, _, _: &E, window, cx| {
            if let Some(index) = this.tab_by_id(id) {
                this.save_tab(index, false, window, cx);
            }
        });
        self.tabs[index]._subscriptions.push(subscription);
    }

    /// Reopen a tab saved when the app closed, selecting it, and tell whether
    /// it opened. A saved request or collection that is gone stays closed,
    /// unless the tab kept unsaved changes to it.
    fn restore_tab(&mut self, tab: SavedTab, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match tab {
            SavedTab::Request {
                title,
                file,
                name: unsaved_name,
                draft,
            } => {
                // The file must still hold the same request, in the draft's
                // protocol.
                let saved = file.as_ref().and_then(|file| {
                    let (location, saved) = self.collections.read(cx).request(&file.path)?;
                    let same_protocol = draft.as_ref().is_none_or(|draft| {
                        mem::discriminant(draft) == mem::discriminant(&saved.request)
                    });

                    (location.id == file.id && same_protocol)
                        .then(|| (location, saved.request.clone()))
                });

                match (saved, draft) {
                    (Some((location, request)), draft) => {
                        let title = location.name.clone().into();
                        self.restore_request(title, draft, request, Storage::Saved(location), cx);
                    }
                    // Changes to a request whose file is gone reopen unsaved,
                    // still finding the files they refer to.
                    (None, Some(draft)) => {
                        let draft = match &file {
                            Some(file) => draft.resolved_from(&file.collection),
                            None => draft,
                        };
                        let name = unsaved_name.or_else(|| file.is_some().then(|| title.clone()));
                        self.open_unsaved_copy(title.into(), draft, name.map(Into::into), cx);
                    }
                    (None, None) => return false,
                }
            }
            SavedTab::Collection { path } => return self.open_collection(&path, window, cx),
            SavedTab::Runner { path } => return self.open_runner(&path, cx),
            SavedTab::Environment { name } => {
                let Some(name) = self
                    .environments
                    .read(cx)
                    .names()
                    .iter()
                    .find(|saved| **saved == name)
                    .cloned()
                else {
                    return false;
                };
                self.open_environment_tab(name, window, cx);
            }
            SavedTab::Flow { path, id, draft } => {
                let Some(saved) = self
                    .flows
                    .read(cx)
                    .get(&path)
                    .filter(|saved| saved.id == id)
                    .cloned()
                else {
                    return false;
                };

                let index = self.open_flow(saved, window, cx);
                if let (Some(draft), Page::Flow(editor)) = (draft, &self.tabs[index].page) {
                    editor.update(cx, |editor, cx| editor.restore_draft(*draft, cx));
                }
            }
            SavedTab::Cookies => self.open_cookies(cx),
        }

        true
    }

    /// Open a request tab that shows `draft`, or the saved request when there
    /// is no draft. Its changes are measured from `saved`.
    fn restore_request(
        &mut self,
        title: SharedString,
        draft: Option<request::Request>,
        saved: request::Request,
        storage: Storage,
        cx: &mut Context<Self>,
    ) -> usize {
        let index =
            self.open_request_draft(title, draft.unwrap_or_else(|| saved.clone()), storage, cx);

        match (&self.tabs[index].page, saved) {
            (Page::Request(draft), request::Request::Http(saved)) => {
                draft.update(cx, |draft, cx| draft.mark_saved(saved, cx));
            }
            (Page::Grpc(draft), request::Request::Grpc(saved)) => {
                draft.update(cx, |draft, cx| draft.mark_saved(saved, cx));
            }
            (Page::WebSocket(draft), request::Request::WebSocket(saved)) => {
                draft.update(cx, |draft, cx| draft.mark_saved(saved, cx));
            }
            _ => {}
        }

        index
    }

    /// Open a request's changes as an unsaved request, such as one whose file
    /// is gone. They are measured from an empty request of its protocol.
    fn open_unsaved_copy(
        &mut self,
        title: SharedString,
        draft: request::Request,
        name: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> usize {
        let empty = match &draft {
            request::Request::Http(_) => request::Request::Http(Default::default()),
            request::Request::Grpc(_) => request::Request::Grpc(Default::default()),
            request::Request::WebSocket(_) => request::Request::WebSocket(Default::default()),
        };

        self.restore_request(title, Some(draft), empty, Storage::Unsaved { name }, cx)
    }

    /// The open tabs, as the next launch reopens them.
    pub(crate) fn saved_tabs(&self, cx: &App) -> Vec<SavedTab> {
        self.tabs
            .iter()
            .map(|tab| tab.page.saved(&tab.title, tab.dirty, cx))
            .collect()
    }

    fn open_tab(
        &mut self,
        title: impl Into<SharedString>,
        page: Page,
        cx: &mut Context<Self>,
    ) -> usize {
        let id = self.next_id;
        let mut subscriptions = vec![page.observe(id, cx)];
        subscriptions.extend(page.record_history(self.history.clone(), cx));

        self.tabs.push(PageTab {
            id,
            title: page.title(cx).unwrap_or_else(|| title.into()),
            label: page.label(cx),
            dirty: page.is_dirty(cx),
            outside_changes: self.outside_changes(&page, cx),
            page,
            history: None,
            _subscriptions: subscriptions,
        });
        self.next_id += 1;

        let index = self.tabs.len() - 1;
        self.select_tab(index, cx);

        index
    }

    fn open_request_draft(
        &mut self,
        title: SharedString,
        request: request::Request,
        storage: Storage,
        cx: &mut Context<Self>,
    ) -> usize {
        let sessions = self.variable_sessions.clone();
        let environments = self.environments.clone();
        let page =
            match request {
                request::Request::Http(request) => Page::Request(cx.new(|cx| {
                    RequestDraft::new(request, storage, sessions, Some(environments), cx)
                })),
                request::Request::Grpc(request) => {
                    Page::Grpc(cx.new(|cx| {
                        GrpcDraft::new(request, storage, sessions, Some(environments), cx)
                    }))
                }
                request::Request::WebSocket(request) => Page::WebSocket(cx.new(|cx| {
                    WebSocketDraft::new(request, storage, sessions, Some(environments), cx)
                })),
            };

        self.open_tab(title, page, cx)
    }

    fn open_untitled(&mut self, request: request::Request, cx: &mut Context<Self>) -> usize {
        let title = format!("Untitled {}", self.next_id).into();
        self.open_request_draft(title, request, Storage::Unsaved { name: None }, cx)
    }

    /// How many changes from outside the app the saved request or flow of a
    /// page has taken so far.
    fn outside_changes(&self, page: &Page, cx: &App) -> u64 {
        match page {
            Page::Flow(editor) => self
                .flows
                .read(cx)
                .get(&editor.read(cx).path)
                .map_or(0, |saved| saved.outside_changes),
            Page::Collection(page) => self
                .collections
                .read(cx)
                .collection(&page.read(cx).path)
                .map_or(0, |collection| collection.outside_changes()),
            _ => page
                .location(cx)
                .and_then(|location| self.collections.read(cx).registry().file(&location.path))
                .map_or(0, |file| file.outside_changes()),
        }
    }

    /// Show the saved collection or request at `path`, reusing its tab when
    /// it is open.
    pub(crate) fn open_saved(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let request = self
            .collections
            .read(cx)
            .request(path)
            .map(|(location, file)| (location, file.request.clone()));

        match request {
            Some((location, request)) => self.open_request(location, &request, cx),
            None => {
                self.open_collection(path, window, cx);
            }
        }
    }

    /// Show a saved request, reusing its tab when it is open.
    fn open_request(
        &mut self,
        location: SavedLocation,
        request: &request::Request,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.request_tab(&location.path, &location.id, cx) {
            self.set_request_location(index, location, cx);
            self.select_tab(index, cx);
            return;
        }

        let title: SharedString = location.name.clone().into();
        self.open_request_draft(title, request.clone(), Storage::Saved(location), cx);
    }

    /// Follow collections, folders and requests renamed, moved or deleted in
    /// the sidebar or a tab.
    fn on_collections_event(
        &mut self,
        _: &Entity<Collections>,
        event: &CollectionsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            CollectionsEvent::CollectionRenamed {
                previous_path,
                path,
            } => self.relocate_collection(previous_path, path, window, cx),
            CollectionsEvent::FolderRelocated {
                previous_path,
                path,
                collection,
            } => self.relocate_runners(previous_path, path, collection, cx),
            CollectionsEvent::RequestRelocated {
                previous_path,
                location,
            } => self.relocate_request(previous_path, location.clone(), cx),
            CollectionsEvent::Deleted(path) => self.close_deleted(path, cx),
            CollectionsEvent::Reloaded => self.follow_reload(window, cx),
            CollectionsEvent::Created(_) | CollectionsEvent::RequestSaved(_) => {}
        }
    }

    fn relocate_request(
        &mut self,
        previous_path: &Path,
        location: SavedLocation,
        cx: &mut Context<Self>,
    ) {
        for tab in &self.tabs {
            if let Page::Runner(runner) = &tab.page {
                runner.update(cx, |runner, cx| {
                    runner.relocate_request(
                        &location.id,
                        &location.path,
                        location.name.clone().into(),
                        location.folders().into_iter().map(Into::into).collect(),
                        cx,
                    )
                });
            }
        }

        if let Some(index) = self.request_tab(previous_path, &location.id, cx) {
            self.set_request_location(index, location, cx);
            cx.notify();
        }
    }

    fn request_tab(&self, path: &Path, id: &str, cx: &App) -> Option<usize> {
        self.tabs.iter().position(|tab| {
            tab.page
                .location(cx)
                .is_some_and(|location| location.path == path && location.id == id)
        })
    }

    fn set_request_location(
        &mut self,
        index: usize,
        location: SavedLocation,
        cx: &mut Context<Self>,
    ) {
        dispatch_request!(
            &self.tabs[index].page,
            draft => draft.update(cx, |draft, cx| draft.set_location(location, cx))
        );
    }

    /// Show a saved flow, reusing its tab when it is open. Returns the tab's index.
    pub(crate) fn open_flow(
        &mut self,
        saved: flow::SavedFlow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        if let Some(index) = self.tabs.iter().position(|tab| match &tab.page {
            Page::Flow(editor) => {
                let editor = editor.read(cx);
                editor.path == saved.path && editor.id.as_ref() == saved.id
            }
            _ => false,
        }) {
            self.select_tab(index, cx);
            return index;
        }

        let collections = self.collections.clone();
        let sessions = self.variable_sessions.clone();
        let environments = self.environments.clone();
        let title = saved.name.clone();
        let editor =
            cx.new(|cx| FlowEditor::new(saved, collections, sessions, Some(environments), cx));
        let index = self.open_tab(title, Page::Flow(editor.clone()), cx);
        let subscription = cx.subscribe_in(
            &editor,
            window,
            |this, _, _: &CreateHttpRequest, window, cx| {
                this.new_tab(cx);
                this.focus(window, cx);
                this.focus_url(window, cx);
            },
        );
        self.tabs[index]._subscriptions.push(subscription);

        index
    }

    /// Follow a flow renamed in the sidebar or its tab.
    pub(crate) fn rename_flow(&mut self, path: &Path, name: SharedString, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            if let Page::Flow(editor) = &tab.page
                && editor.read(cx).path == path
            {
                editor.update(cx, |editor, cx| editor.set_name(name.clone(), cx));
            }
        }
    }

    /// Show the tab a cite comes from. When that tab was replaced, as after
    /// the agent changed its saved request, the request's tab is found by its
    /// file; a closed one opens again.
    pub(crate) fn show_cite(
        &mut self,
        origin: &CiteOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = self
            .tabs
            .iter()
            .position(|tab| tab.page.entity_id() == origin.page)
            .or_else(|| {
                let file = origin.file.as_ref()?;
                self.tabs.iter().position(|tab| {
                    tab.page
                        .location(cx)
                        .is_some_and(|location| &location.path == file)
                })
            });

        match (index, &origin.file) {
            (Some(index), _) => self.select_tab(index, cx),
            (None, Some(file)) => self.open_saved(file, window, cx),
            (None, None) => return,
        }
        self.prepare_active_tab(window, cx);
    }

    /// Close or reopen clean tabs according to `decide`, keeping the selected
    /// tab selected even when it is replaced.
    fn reopen_stale_tabs(
        &mut self,
        decide: impl Fn(&Self, &PageTab, &App) -> TabFollow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut selected = self.selected.map(|index| self.tabs[index].id);
        let mut index = 0;

        while index < self.tabs.len() {
            let tab = &self.tabs[index];
            if tab.page.is_dirty(cx) {
                index += 1;
                continue;
            }

            match decide(self, tab, cx) {
                TabFollow::Keep => {}
                TabFollow::Close => {
                    self.remove_tab(index, cx);
                    continue;
                }
                TabFollow::Reopen => {
                    let id = tab.id;
                    match self.reopen_tab(index, window, cx) {
                        Some(reopened) if selected == Some(id) => selected = Some(reopened),
                        Some(_) => {}
                        // The next tab moved into its place.
                        None => continue,
                    }
                }
            }

            index += 1;
        }

        self.selected = selected.and_then(|id| self.tab_by_id(id));
        self.scroll_to_tab = self.selected;
        cx.notify();
    }

    /// Follow flows read from disk again, as after an agent changed them.
    /// Tabs of flows that are gone close, and tabs without unsaved changes
    /// show the flow as it is saved now. Tabs with unsaved changes stay;
    /// saving them asks whose changes to keep.
    pub(crate) fn follow_flows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reopen_stale_tabs(
            |this, tab, cx| {
                let Page::Flow(editor) = &tab.page else {
                    return TabFollow::Keep;
                };
                let editor = editor.read(cx);
                let outside_changes = this
                    .flows
                    .read(cx)
                    .get(&editor.path)
                    .filter(|saved| saved.id == editor.id.as_ref())
                    .map(|saved| saved.outside_changes);

                match outside_changes {
                    None => TabFollow::Close,
                    Some(changes) if changes != tab.outside_changes => TabFollow::Reopen,
                    Some(_) => TabFollow::Keep,
                }
            },
            window,
            cx,
        );
    }

    /// Close the tab of a flow deleted in the sidebar.
    pub(crate) fn close_flow(&mut self, path: &Path, cx: &mut Context<Self>) {
        while let Some(index) = self.tabs.iter().position(|tab| match &tab.page {
            Page::Flow(editor) => editor.read(cx).path == path,
            _ => false,
        }) {
            self.remove_tab(index, cx);
        }
    }

    /// Show a collection's page, reusing its tab when it is open. Tells
    /// whether the collection exists.
    fn open_collection(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(index) = self.collection_tab(path, cx) {
            self.select_tab(index, cx);
            return true;
        }

        let Some(collection) = self.collections.read(cx).collection(path) else {
            return false;
        };
        let name: SharedString = directory_name(path).into();
        let variables = collection.local_env().entries.clone();
        let shared = collection::SharedSettings {
            scripts: collection.scripts().clone(),
            auth: collection.auth().clone(),
        };
        let sessions = self.variable_sessions.clone();
        let environments = self.environments.clone();
        let page = cx.new(|cx| {
            CollectionPage::new(
                path.to_path_buf(),
                name.to_string(),
                variables,
                shared,
                sessions,
                Some(environments),
                cx,
            )
        });
        let index = self.open_tab(name, Page::Collection(page.clone()), cx);
        self.subscribe_save::<_, SaveCollection>(index, &page, window, cx);
        let run_subscription = cx.subscribe_in(
            &page,
            window,
            |this, page, _: &RunCollection, window, cx| {
                let path = page.read(cx).path.clone();
                this.open_runner(&path, cx);
                this.prepare_active_tab(window, cx);
            },
        );
        self.tabs[index]._subscriptions.push(run_subscription);

        true
    }

    /// Show the Collection Runner for a collection's or folder's requests,
    /// reusing its tab when it is open. Tells whether the collection or
    /// folder exists.
    pub(crate) fn open_runner(&mut self, path: &Path, cx: &mut Context<Self>) -> bool {
        let collections = self.collections.read(cx);
        let (Some(collection), Some(requests)) =
            (collections.containing(path), collections.requests_in(path))
        else {
            return false;
        };
        let collection = collection.path.clone();
        let requests: Vec<_> = requests
            .into_iter()
            .map(|(location, file)| {
                let folders = location.folders().into_iter().map(Into::into).collect();
                (file.clone(), folders)
            })
            .collect();

        if let Some(index) = self
            .tabs
            .iter()
            .position(|tab| matches!(&tab.page, Page::Runner(r) if r.read(cx).path == path))
        {
            if let Page::Runner(runner) = &self.tabs[index].page {
                runner.update(cx, |runner, cx| runner.refresh(requests, cx));
            }
            self.select_tab(index, cx);
            return true;
        }

        let name: SharedString = directory_name(path).into();
        let sessions = self.variable_sessions.clone();
        let environments = self.environments.clone();
        let runner = cx.new(|cx| {
            CollectionRunner::new(
                path.to_path_buf(),
                name.clone(),
                collection,
                requests,
                sessions,
                environments,
                cx,
            )
        });
        self.open_tab(name, Page::Runner(runner), cx);

        true
    }

    fn collection_tab(&self, path: &Path, cx: &App) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| matches!(&tab.page, Page::Collection(p) if p.read(cx).path == path))
    }

    /// Close the tabs of a deleted collection, folder or request, so a later
    /// one at the same path cannot reuse their stale settings. Requests with
    /// unsaved changes stay open as unsaved requests instead.
    fn close_deleted(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Some(index) = self.collection_tab(path, cx) {
            self.remove_tab(index, cx);
        }

        // Its runners and those of what it holds end with it.
        while let Some(index) = self.tabs.iter().position(|tab| {
            matches!(&tab.page, Page::Runner(runner) if runner.read(cx).path.starts_with(path))
        }) {
            self.remove_tab(index, cx);
        }

        for index in (0..self.tabs.len()).rev() {
            let page = &self.tabs[index].page;
            let Some(location) = page
                .location(cx)
                .filter(|location| location.path.starts_with(path))
                .cloned()
            else {
                continue;
            };
            let Some(request) = page.request(cx).filter(|_| page.is_dirty(cx)) else {
                self.remove_tab(index, cx);
                continue;
            };

            // Reopen the changes unsaved in the same place, still finding the
            // files they refer to.
            let selected = self.selected;
            let copy = self.open_unsaved_copy(
                self.tabs[index].title.clone(),
                request.resolved_from(&location.collection),
                Some(location.name.into()),
                cx,
            );
            self.tabs[index] = self.tabs.remove(copy);
            self.selected = selected;
            self.scroll_to_tab = selected;
        }
    }

    fn relocate_collection(
        &mut self,
        previous_path: &Path,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.relocate_runners(previous_path, path, path, cx);

        if let Some(index) = self.collection_tab(previous_path, cx)
            && let Page::Collection(page) = &self.tabs[index].page
        {
            page.update(cx, |page, cx| {
                page.relocate(path.to_path_buf(), directory_name(path), window, cx)
            });
        }
    }

    /// Follow a collection or folder renamed or moved in the runners of it
    /// and of what it holds. `collection` is the directory of the collection
    /// it is in now.
    fn relocate_runners(
        &mut self,
        previous_path: &Path,
        path: &Path,
        collection: &Path,
        cx: &mut Context<Self>,
    ) {
        let name: SharedString = directory_name(path).into();
        for tab in &self.tabs {
            if let Page::Runner(runner) = &tab.page {
                runner.update(cx, |runner, cx| {
                    runner.relocate(previous_path, path, name.clone(), collection, cx)
                });
            }
        }
    }

    pub(crate) fn new_tab(&mut self, cx: &mut Context<Self>) {
        self.open_unsaved_request(Default::default(), cx);
    }

    /// Open an HTTP request that is not saved yet, such as an imported cURL
    /// command. Unless it is empty, closing its tab asks to save it.
    pub(crate) fn open_unsaved_request(
        &mut self,
        request: request::HttpRequest,
        cx: &mut Context<Self>,
    ) {
        let index = self.open_untitled(request.into(), cx);
        if let Page::Request(draft) = &self.tabs[index].page {
            draft.update(cx, |draft, cx| draft.mark_saved(Default::default(), cx));
        }
    }

    pub(crate) fn new_websocket_tab(&mut self, cx: &mut Context<Self>) {
        self.open_untitled(request::Request::WebSocket(Default::default()), cx);
    }

    pub(crate) fn new_grpc_tab(&mut self, cx: &mut Context<Self>) {
        self.open_untitled(request::Request::Grpc(Default::default()), cx);
    }

    /// Show a request from history as a new unsaved tab, with the response
    /// it received. Its tab is reused while it is open.
    pub(crate) fn open_history(
        &mut self,
        entry: &request_history::Entry,
        record: request_history::Record,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.history.as_ref() == Some(&entry.id))
        {
            self.select_tab(index, cx);
            return;
        }

        let title: SharedString = match short_address(&entry.address) {
            "" => format!("Untitled {}", self.next_id).into(),
            address => address.to_owned().into(),
        };
        let index =
            self.open_request_draft(title, record.request, Storage::Unsaved { name: None }, cx);

        if let Page::Request(draft) = &self.tabs[index].page {
            draft.update(cx, |draft, cx| {
                draft.show_recorded(record.response, record.error, window, cx)
            });
        }

        self.tabs[index].history = Some(entry.id.clone());
    }

    fn environment_tab(&self, name: &str, cx: &App) -> Option<(usize, Entity<EnvironmentEditor>)> {
        self.tabs
            .iter()
            .enumerate()
            .find_map(|(index, tab)| match &tab.page {
                Page::Environment(editor) if editor.read(cx).name == name => {
                    Some((index, editor.clone()))
                }
                _ => None,
            })
    }

    /// Show a global environment's editor, reusing its tab when it is open.
    pub(crate) fn open_environment(
        &mut self,
        name: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<EnvironmentEditor> {
        let editor = if let Some((index, editor)) = self.environment_tab(&name, cx) {
            self.select_tab(index, cx);
            editor
        } else {
            self.open_environment_tab(name, window, cx)
        };

        self.focus(window, cx);
        editor
    }

    /// Show a global environment's editor in a new tab, which its Save
    /// button saves.
    fn open_environment_tab(
        &mut self,
        name: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<EnvironmentEditor> {
        let environments = self.environments.clone();
        let editor = cx.new(|cx| EnvironmentEditor::new(name.clone(), environments, cx));
        let index = self.open_tab(name, Page::Environment(editor.clone()), cx);
        self.subscribe_save::<_, SaveEnvironment>(index, &editor, window, cx);

        editor
    }

    /// Show the cookie jar, reusing its tab when it is open.
    pub(crate) fn open_cookies(&mut self, cx: &mut Context<Self>) {
        match self
            .tabs
            .iter()
            .position(|tab| matches!(tab.page, Page::Cookies(_)))
        {
            Some(index) => self.select_tab(index, cx),
            None => {
                let page = cx.new(CookiePage::new);
                self.open_tab("Cookies", Page::Cookies(page), cx);
            }
        }
    }

    /// Open the environment's editor with its name selected for renaming.
    pub(crate) fn rename_environment(
        &mut self,
        name: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = self.open_environment(name, window, cx);
        editor.update(cx, |editor, cx| editor.focus_name(window, cx));
    }

    pub(crate) fn create_environment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(name) = self
            .environments
            .update(cx, |environments, cx| environments.create(cx))
        {
            self.rename_environment(name, window, cx);
        }
    }

    fn on_environments_event(
        &mut self,
        _: Entity<Environments>,
        event: &EnvironmentsEvent,
        cx: &mut Context<Self>,
    ) {
        // Only the environment's editor renames it, and its tab follows the editor's name.
        if let EnvironmentsEvent::Deleted(name) = event
            && let Some((index, _)) = self.environment_tab(name, cx)
        {
            self.remove_tab(index, cx);
        }

        cx.notify();
    }

    /// Select by zero-based position. Missing positions leave selection unchanged.
    pub(crate) fn select_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }

        if self.selected != Some(index) {
            self.pending_close = None;
            self.changed_on_disk = None;
            self.save_error = None;
        }

        self.selected = Some(index);
        self.scroll_to_tab = Some(index);
        cx.notify();
    }

    pub(crate) fn cycle_tab(&mut self, previous: bool, cx: &mut Context<Self>) {
        let Some(index) = self.selected else {
            return;
        };

        let count = self.tabs.len();
        let next = if previous {
            (index + count - 1) % count
        } else {
            (index + 1) % count
        };
        self.select_tab(next, cx);
    }

    pub(crate) fn select_last_tab(&mut self, cx: &mut Context<Self>) {
        self.select_tab(self.tabs.len().saturating_sub(1), cx);
    }

    pub(crate) fn close_active_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(index) = self.selected {
            if self.pending_close == Some(self.tabs[index].id) {
                self.remove_tab(index, cx);
            } else {
                self.close_tab(index, cx);
            }
        }
    }

    pub(crate) fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }

        if self.tabs[index].page.is_dirty(cx) {
            self.select_tab(index, cx);
            self.pending_close = Some(self.tabs[index].id);
            cx.notify();
            return;
        }

        self.remove_tab(index, cx);
    }

    fn remove_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        self.pending_close = None;
        self.changed_on_disk = None;
        self.save_error = None;
        self.tabs.remove(index);
        self.selected = self.selected.and_then(|selected| {
            if self.tabs.is_empty() {
                None
            } else if index < selected {
                Some(selected - 1)
            } else {
                Some(selected.min(self.tabs.len() - 1))
            }
        });
        self.scroll_to_tab = self.selected;
        cx.notify();
    }

    pub(crate) fn save_active_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.selected {
            self.save_tab(index, false, window, cx);
        }
    }

    fn finish_save(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs[index].outside_changes = self.outside_changes(&self.tabs[index].page, cx);
        self.close_saved_tab(index, window, cx);
    }

    /// `overwrite` saves the tab over the changes made outside the app to
    /// what it edits, once the user chose to.
    fn save_tab(
        &mut self,
        index: usize,
        overwrite: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Saving an unsaved request suggests the name being typed in its tab.
        // A rejected rename keeps its error.
        self.save_error = None;
        self.changed_on_disk = None;
        self.commit_rename(cx);

        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let id = tab.id;
        let outside_changes = tab.outside_changes;

        dispatch_request!(
            tab.page.clone(),
            draft => {
                let request = draft.read(cx).request.clone();
                let storage = draft.read(cx).storage.clone();

                if self.save_request_at(id, storage, request.clone().into(), overwrite, window, cx)
                {
                    draft.update(cx, |draft, cx| draft.mark_saved(request, cx));
                    self.close_saved_tab(index, window, cx);
                }
            },
            Page::Environment(editor) => {
                if !overwrite && editor.read(cx).changed_outside(cx) {
                    self.changed_on_disk = Some(id);
                } else {
                    // The editor shows its own save errors next to the variables.
                    let saved = editor.update(cx, |editor, cx| editor.save(cx)).is_ok();
                    if saved && self.pending_close == Some(id) {
                        self.remove_tab(index, cx);
                    }
                }
            }
            Page::Collection(page) => {
                let (path, settings) = {
                    let page = page.read(cx);
                    (page.path.clone(), page.settings())
                };
                let result = settings.map_err(SaveFailure::Error).and_then(|settings| {
                    let saved_path = self.collections.update(cx, |collections, cx| {
                        collections.save_collection(
                            &path,
                            &settings.name,
                            settings.variables.iter().cloned().collect(),
                            collection::SharedSettings {
                                scripts: settings.scripts.clone(),
                                auth: settings.auth.clone(),
                            },
                            outside_changes,
                            overwrite,
                            cx,
                        )
                    })?;
                    Ok((saved_path, settings))
                });

                match result {
                    Ok((path, settings)) => {
                        page.update(cx, |page, cx| page.mark_saved(path, settings, cx));
                        // The saved settings are the ones the tab edits from now on.
                        self.finish_save(index, window, cx);
                    }
                    Err(failure) => self.save_failed(id, "collection", failure),
                }
            }
            // The jar saves itself whenever it changes.
            Page::Runner(_) | Page::Cookies(_) => {}
            Page::Flow(editor) => {
                let (path, flow_id, flow, check) = {
                    let editor = editor.read(cx);
                    (
                        editor.path.clone(),
                        editor.id.clone(),
                        editor.flow().clone(),
                        editor.check(),
                    )
                };
                let result = check.map_err(SaveFailure::Error).and_then(|()| {
                    let flow = flow.clone();
                    self.flows.update(cx, |flows, _| {
                        if overwrite {
                            flows.overwrite(&path, &flow_id, flow)
                        } else {
                            flows.save(&path, &flow_id, outside_changes, flow)
                        }
                    })?;
                    Ok(())
                });

                match result {
                    Ok(()) => {
                        editor.update(cx, |editor, cx| editor.mark_saved(flow, cx));
                        // The saved flow is the one the tab edits from now on.
                        self.finish_save(index, window, cx);
                    }
                    Err(failure) => self.save_failed(id, "flow", failure),
                }
            }
        );

        cx.notify();
    }

    /// Save a request tab to its file. An unsaved request opens the dialog
    /// that chooses where, suggesting the name given in its tab; that dialog
    /// marks the tab saved itself. A request changed outside the app is
    /// saved only with `overwrite`; without it, the tab asks whose changes
    /// to keep.
    fn save_request_at(
        &mut self,
        tab_id: u64,
        storage: Storage,
        request: request::Request,
        overwrite: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let location = match storage {
            Storage::Saved(location) => location,
            Storage::Unsaved { name } => {
                save_request::open(
                    cx.entity(),
                    self.collections.clone(),
                    tab_id,
                    name,
                    request,
                    window,
                    cx,
                );
                return false;
            }
        };

        let tab = self.tab_by_id(tab_id);
        let outside_changes = tab.map_or(0, |tab| self.tabs[tab].outside_changes);
        let result = self.collections.update(cx, |collections, cx| {
            if overwrite {
                collections.overwrite_request(&location.path, &location.id, request, cx)
            } else {
                collections.update_request(
                    &location.path,
                    &location.id,
                    outside_changes,
                    request,
                    cx,
                )
            }
        });

        match result {
            // The saved request is the one the tab edits from now on.
            Ok(()) => {
                if let Some(tab) = tab {
                    self.tabs[tab].outside_changes = self.outside_changes(&self.tabs[tab].page, cx);
                }
                true
            }
            Err(error) => {
                self.save_failed(tab_id, "request", error.into());
                false
            }
        }
    }

    /// Show why a tab was not saved, or ask whose changes to keep.
    fn save_failed(&mut self, tab_id: u64, kind: &str, failure: SaveFailure) {
        match failure {
            SaveFailure::ChangedOnDisk => self.changed_on_disk = Some(tab_id),
            SaveFailure::Error(error) => {
                self.save_error = Some(format!("Could not save {kind}: {error}"));
            }
        }
    }

    /// Discard a tab's changes for the ones made outside the app to what it
    /// edits.
    fn reload_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &self.tabs[index];
        let page = tab.page.clone();
        let closing = self.pending_close == Some(tab.id);
        self.changed_on_disk = None;

        // What the tab opens from is read from its files again.
        let result = match &page {
            Page::Request(_) | Page::Grpc(_) | Page::WebSocket(_) => {
                page.location(cx).cloned().map_or(Ok(()), |location| {
                    self.collections
                        .update(cx, |collections, cx| {
                            collections.reload_request(&location.path, &location.id, cx)
                        })
                        .map_err(|error| error.to_string())
                })
            }
            Page::Flow(editor) => {
                let (path, id) = {
                    let editor = editor.read(cx);
                    (editor.path.clone(), editor.id.clone())
                };
                self.flows
                    .update(cx, |flows, cx| flows.reload(&path, &id, cx))
                    .map_err(|error| error.to_string())
            }
            Page::Collection(page) => {
                let path = page.read(cx).path.clone();
                self.collections
                    .update(cx, |collections, cx| {
                        collections.reload_collection(&path, cx)
                    })
                    .map_err(|error| error.to_string())
            }
            // Its editor reads the environment's file when it opens. A file
            // that cannot be read keeps the tab and its changes.
            Page::Environment(editor) => {
                let path = self.environments.read(cx).path(&editor.read(cx).name);
                environment::Environment::from_file(path)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            }
            Page::Runner(_) | Page::Cookies(_) => Ok(()),
        };

        if let Err(error) = result {
            self.save_error = Some(format!("Could not reload {}: {error}", page.kind()));
            cx.notify();
            return;
        }

        // A tab that was being closed has nothing left to save. Otherwise
        // another tab opens in its place, from what is saved now.
        if closing {
            self.remove_tab(index, cx);
        } else if self.reopen_tab(index, window, cx).is_some() {
            self.select_tab(index, cx);
        }

        self.focus(window, cx);
        cx.notify();
    }

    /// Replace a tab with a new one opened from what its page shows as it
    /// is saved now, in the same place. Returns the new tab's ID, or `None`
    /// when what it showed could not open again and the tab is gone.
    fn reopen_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let page = self.tabs[index].page.clone();
        self.remove_tab(index, cx);
        let count = self.tabs.len();

        match &page {
            Page::Request(_) | Page::Grpc(_) | Page::WebSocket(_) | Page::Collection(_) => {
                let path = match &page {
                    Page::Collection(page) => Some(page.read(cx).path.clone()),
                    _ => page.location(cx).map(|location| location.path.clone()),
                };
                if let Some(path) = path {
                    self.open_saved(&path, window, cx);
                }
            }
            Page::Flow(editor) => {
                let path = editor.read(cx).path.clone();
                if let Some(saved) = self.flows.read(cx).get(&path).cloned() {
                    self.open_flow(saved, window, cx);
                }
            }
            Page::Environment(editor) => {
                let name = editor.read(cx).name.clone();
                self.open_environment_tab(name, window, cx);
            }
            Page::Runner(_) | Page::Cookies(_) => {}
        }

        if self.tabs.len() > count
            && let Some(tab) = self.tabs.pop()
        {
            let id = tab.id;
            self.tabs.insert(index, tab);
            return Some(id);
        }

        None
    }

    /// Follow collections read from disk again, as after a Git pull. Tabs
    /// of what is gone close like those of deleted items, and tabs without
    /// unsaved changes show what is saved now. Tabs with unsaved changes
    /// stay; saving them asks whose changes to keep.
    fn follow_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let collections = self.collections.read(cx);
        let gone: Vec<PathBuf> = self
            .tabs
            .iter()
            .filter_map(|tab| match &tab.page {
                // Edits to a collection's settings stay, as it can come back
                // with the branch that holds it.
                Page::Collection(page) => {
                    let page = page.read(cx);
                    (!page.is_dirty() && collections.collection(&page.path).is_none())
                        .then(|| page.path.clone())
                }
                page => page
                    .location(cx)
                    .filter(|location| {
                        collections
                            .registry()
                            .file(&location.path)
                            .is_none_or(|file| file.id != location.id)
                    })
                    .map(|location| location.path.clone()),
            })
            .collect();
        for path in gone {
            self.close_deleted(&path, cx);
        }

        self.reopen_stale_tabs(
            |this, tab, cx| {
                let collections = this.collections.read(cx);
                let stale = match &tab.page {
                    Page::Request(_) | Page::Grpc(_) | Page::WebSocket(_) => tab
                        .page
                        .location(cx)
                        .and_then(|location| collections.registry().file(&location.path))
                        .is_some_and(|file| file.outside_changes() != tab.outside_changes),
                    Page::Collection(page) => collections
                        .collection(&page.read(cx).path)
                        .is_some_and(|collection| {
                            collection.outside_changes() != tab.outside_changes
                        }),
                    _ => false,
                };

                if stale {
                    TabFollow::Reopen
                } else {
                    TabFollow::Keep
                }
            },
            window,
            cx,
        );
    }

    /// Attach a new request draft to the file it was saved as.
    pub(crate) fn attach_saved_request(
        &mut self,
        tab_id: u64,
        location: SavedLocation,
        request: &request::Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_by_id(tab_id) else {
            return;
        };
        self.set_request_location(index, location, cx);

        match (&self.tabs[index].page, request) {
            (Page::Request(draft), request::Request::Http(request)) => {
                draft.update(cx, |draft, cx| {
                    // Saving can store body files relative to the collection.
                    draft.set_saved_files(request.body.clone(), window, cx);
                    draft.mark_saved(request.clone(), cx);
                });
            }
            (Page::Grpc(draft), request::Request::Grpc(request)) => {
                draft.update(cx, |draft, cx| {
                    // Saving can store `.proto` paths relative to the collection.
                    draft.set_definition(request.definition.clone(), window, cx);
                    draft.mark_saved(request.clone(), cx);
                });
            }
            (Page::WebSocket(draft), request::Request::WebSocket(request)) => {
                draft.update(cx, |draft, cx| draft.mark_saved(request.clone(), cx));
            }
            _ => {}
        }

        self.save_error = None;
        self.close_saved_tab(index, window, cx);
        cx.notify();
    }

    /// Finish closing a tab whose changes were saved from the close confirmation.
    fn close_saved_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_close == Some(self.tabs[index].id) && !self.tabs[index].page.is_dirty(cx) {
            self.remove_tab(index, cx);
            self.focus(window, cx);
        }
    }

    /// Edit a request tab's name in place. Other tabs are named after what
    /// they show.
    fn begin_rename(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &self.tabs[index];
        if !tab.page.is_renamable() {
            return;
        }

        let id = tab.id;
        let title = tab.title.clone();

        // Renaming the same tab again keeps the name being typed.
        if let Some(rename) = self.rename.as_ref().filter(|rename| rename.target == id) {
            rename.input.update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        self.commit_rename(cx);

        self.rename = Some(InlineRename::new(
            id,
            title,
            window,
            cx,
            |this, window, cx| {
                this.commit_rename(cx);
                this.focus(window, cx);
            },
            // Clicking elsewhere keeps the new name, as Enter does.
            |this, _, cx| this.commit_rename(cx),
        ));
        self.scroll_to_tab = Some(index);
        cx.notify();
    }

    /// Rename a saved request in its collection, as the sidebar does. An
    /// unsaved request keeps the name until it is saved.
    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        let Some(rename) = self.rename.take() else {
            return;
        };
        cx.notify();

        let Some(index) = self.tab_by_id(rename.target) else {
            return;
        };
        let name = rename.value(cx);
        if name.is_empty() || name == self.tabs[index].title.as_ref() {
            return;
        }

        if let Page::Flow(editor) = &self.tabs[index].page {
            // The tab follows the flow panel's rename event.
            let (path, id) = {
                let editor = editor.read(cx);
                (editor.path.clone(), editor.id.clone())
            };
            if let Err(error) = self
                .flows
                .update(cx, |flows, cx| flows.rename(&path, &id, &name, cx))
            {
                self.save_error = Some(format!("Could not rename flow: {error}"));
            }
            return;
        }

        match self.tabs[index].page.location(cx).cloned() {
            // The tab follows the relocation event.
            Some(location) => {
                if let Err(error) = self.collections.update(cx, |collections, cx| {
                    collections.rename_request(&location.path, &location.id, &name, cx)
                }) {
                    self.save_error = Some(format!("Could not rename request: {error}"));
                }
            }
            None => self.tabs[index].page.set_name(name.into(), cx),
        }
    }

    /// Asks whose changes to keep, after a save found what the tab edits
    /// changed outside the app.
    fn changed_on_disk_prompt(&self, cx: &Context<Self>) -> Div {
        let changed_tab = |this: &Self| this.changed_on_disk.and_then(|id| this.tab_by_id(id));
        let kind = changed_tab(self).map_or("tab", |index| self.tabs[index].page.kind());

        prompt_banner(
            "changed-on-disk-prompt",
            format!("This {kind} was changed outside Request Eagle. Keep your changes?"),
            [
                prompt_button(
                    "overwrite-changed-tab",
                    "Overwrite",
                    cx.listener(move |this, _, window, cx| {
                        if let Some(index) = changed_tab(this) {
                            this.save_tab(index, true, window, cx);
                        }
                    }),
                )
                .tooltip("Save your changes over the ones made outside"),
                prompt_button(
                    "reload-changed-tab",
                    "Reload",
                    cx.listener(move |this, _, window, cx| {
                        if let Some(index) = changed_tab(this) {
                            this.reload_tab(index, window, cx);
                        }
                    }),
                )
                .tooltip(format!(
                    "Discard your changes and open the {kind} as it is saved now"
                )),
                prompt_button(
                    "cancel-changed-tab",
                    "Cancel",
                    cx.listener(|this, _, window, cx| {
                        this.changed_on_disk = None;
                        this.focus(window, cx);
                        cx.notify();
                    }),
                ),
            ],
            cx,
        )
    }

    fn close_confirmation(&self, cx: &Context<Self>) -> Div {
        prompt_banner(
            "unsaved-request-prompt",
            "Save changes before closing this tab?",
            [
                prompt_button(
                    "save-and-close-request",
                    "Save",
                    cx.listener(|this, _, window, cx| this.save_active_request(window, cx)),
                )
                .primary()
                .tooltip_with_action(
                    "Save changes and close",
                    &SaveRequest,
                    Some("Workspace"),
                ),
                prompt_button(
                    "discard-request-changes",
                    "Discard",
                    cx.listener(|this, _, window, cx| {
                        if let Some(index) = this.pending_close.and_then(|id| this.tab_by_id(id)) {
                            this.remove_tab(index, cx);
                            this.focus(window, cx);
                        }
                    }),
                )
                .tooltip_with_action(
                    "Discard changes and close",
                    &CloseTab,
                    Some("Workspace"),
                ),
                prompt_button(
                    "cancel-close-request",
                    "Cancel",
                    cx.listener(|this, _, window, cx| {
                        this.pending_close = None;
                        this.save_error = None;
                        this.focus(window, cx);
                        cx.notify();
                    }),
                ),
            ],
            cx,
        )
    }

    pub(crate) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_active_tab(window, cx);
        window.focus(&self.focus, cx);
    }

    pub(crate) fn open_environment_picker(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.environment_picker
            .update(cx, |picker, cx| picker.open(window, cx));
    }

    pub(crate) fn prepare_active_tab(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.selected {
            self.tabs[index].page.prepare(window, cx);
        }
    }

    /// Send the active request. A WebSocket connects, or sends its message
    /// once connected.
    pub(crate) fn send_request(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = self.active_page() {
            dispatch_request!(
                page,
                draft => draft.update(cx, |draft, cx| draft.send(window, cx)),
                Page::Flow(editor) => editor.update(cx, |editor, cx| editor.run(window, cx)),
                _ => {}
            );
        }
    }

    pub(crate) fn active_page(&self) -> Option<&Page> {
        self.selected.map(|index| &self.tabs[index].page)
    }

    pub(crate) fn copy_as_command(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_page() {
            Some(Page::Request(draft)) => {
                draft.update(cx, |draft, cx| draft.copy_as_curl(window, cx))
            }
            Some(Page::Grpc(draft)) => {
                draft.update(cx, |draft, cx| draft.copy_as_grpcurl(window, cx))
            }
            _ => {}
        }
    }

    pub(crate) fn focus_url(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = self.active_page() {
            dispatch_request!(
                page,
                draft => draft.update(cx, |draft, cx| draft.focus_url(window, cx))
            );
        }
    }

    /// Choose the protocol of a new tab. The plus button opens HTTP requests.
    fn new_tab_menu(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity().downgrade();
        let focus = self.focus.clone();

        Button::new("new-tab-menu")
            .debug_selector(|| "new-tab-menu".into())
            .ghost()
            .small()
            .flex_none()
            .icon(Icon::new(IconName::ChevronDown).size_3())
            .accessibility_label("New tab of a type")
            .dropdown_menu(move |menu, _, cx| {
                let item = |label: &'static str,
                            protocol: &'static str,
                            action: Box<dyn Action>,
                            open: fn(&mut Self, &mut Context<Self>)| {
                    let view = view.clone();
                    PopupMenuItem::new(label)
                        .icon(protocol_icon(protocol, cx))
                        .action(action)
                        .on_click(move |_, window, cx| {
                            let _ = view.update(cx, |this, cx| {
                                open(this, cx);
                                this.focus(window, cx);
                            });
                        })
                };

                menu.action_context(focus.clone())
                    .item(item(
                        "HTTP Request",
                        "HTTP",
                        Box::new(NewTab),
                        Self::new_tab,
                    ))
                    .item(item(
                        "gRPC Request",
                        "gRPC",
                        Box::new(NewGrpcTab),
                        Self::new_grpc_tab,
                    ))
                    .item(item(
                        "WebSocket Request",
                        "WS",
                        Box::new(NewWebSocketTab),
                        Self::new_websocket_tab,
                    ))
            })
    }

    fn tab_strip(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let gap = window.rem_size() * 0.25;
        let tab_width = TAB_WIDTH.to_pixels(window.rem_size());
        let tab_height = TAB_HEIGHT.to_pixels(window.rem_size());
        let stride = tab_width + gap;
        let content_width = tab_width * self.tabs.len() + gap * self.tabs.len().saturating_sub(1);

        // Reserve the full scroll extent, but build and lay out only the
        // visible tabs. GPUI's uniform_list only supports vertical lists.
        let strip = canvas(
            cx.processor(move |this, bounds: Bounds<Pixels>, window, cx| {
                // The parent has its current viewport and clamped scroll
                // offset now, including on the first frame and after resize.
                let viewport = this.scroll.bounds();
                let mut left = -this.scroll.offset().x;

                if let Some(index) = this.scroll_to_tab.take() {
                    let tab_left = stride * index;
                    let tab_right = tab_left + tab_width;

                    if tab_left < left || tab_width > viewport.size.width {
                        left = tab_left;
                    } else if tab_right > left + viewport.size.width {
                        left = tab_right - viewport.size.width;
                    }
                }

                left = left.clamp(px(0.), (content_width - viewport.size.width).max(px(0.)));
                this.scroll.set_offset(point(-left, px(0.)));

                let first = (left / stride).floor() as usize;
                let end =
                    (((left + viewport.size.width) / stride).ceil() as usize).min(this.tabs.len());
                let mut tabs = Vec::with_capacity(end.saturating_sub(first));

                for index in first..end {
                    let mut tab = this.tab(index, &this.tabs[index], cx).into_any_element();
                    tab.layout_as_root(
                        size(
                            AvailableSpace::Definite(tab_width),
                            AvailableSpace::Definite(tab_height),
                        ),
                        window,
                        cx,
                    );
                    // Use the new offset immediately, so keyboard jumps
                    // reveal the selected tab in this frame.
                    tab.prepaint_at(
                        point(viewport.left() - left + stride * index, bounds.top()),
                        window,
                        cx,
                    );
                    tabs.push(tab);
                }

                tabs
            }),
            |_, tabs, window, cx| {
                for mut tab in tabs {
                    tab.paint(window, cx);
                }
            },
        )
        .flex_none()
        .w(content_width)
        .h(TAB_HEIGHT);

        Tabs::new("page-tabs")
            .min_w_0()
            .flex_shrink(1.)
            .flex()
            .overflow_x_scroll()
            .track_scroll(&self.scroll)
            .child(strip)
    }

    fn tab(&self, index: usize, tab: &PageTab, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let selected = self.selected == Some(index);
        let id = tab.id;

        let title = if let Some(rename) = self.rename.as_ref().filter(|rename| rename.target == id)
        {
            render_rename_input(
                "tab-rename-editor",
                &rename.input,
                Some("Request name"),
                cx.listener(|this, _, window, cx| {
                    this.rename = None;
                    this.focus(window, cx);
                    cx.notify();
                }),
            )
        } else {
            div()
                .flex_1()
                .min_w_0()
                .text_ellipsis()
                .child(tab.title.clone())
                .into_any_element()
        };

        let close_button = Button::new(("close-tab", id))
            .debug_selector(move || format!("close-tab-{id}"))
            .ghost()
            .xsmall()
            .size_5()
            .icon(Icon::new(IconName::Close).size_3())
            .accessibility_label(format!("Close {}", tab.title))
            .tooltip_with_action("Close tab", &CloseTab, Some("Workspace"))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.close_tab(index, cx);
                this.focus(window, cx);
            }));

        let close_slot = div()
            .relative()
            .flex_none()
            .size_5()
            .when(tab.dirty, |this| {
                this.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .group_hover("page-tab", |this| this.invisible())
                        .child(
                            div()
                                .debug_selector(move || format!("tab-dirty-{id}"))
                                .size_2()
                                .rounded(theme.radius_full())
                                .bg(theme.warning),
                        ),
                )
            })
            .child(
                div()
                    .size_full()
                    .invisible()
                    .group_hover("page-tab", |this| this.visible())
                    .child(close_button),
            );

        Tab::new(("page-tab", id))
            .debug_selector(move || format!("page-tab-{id}"))
            .group("page-tab")
            .selected(selected)
            .accessibility_label(if tab.dirty {
                format!("{}, unsaved changes", tab.title).into()
            } else {
                tab.title.clone()
            })
            .set_position(index + 1, self.tabs.len())
            .flex_none()
            .w(TAB_WIDTH)
            .h(TAB_HEIGHT)
            .px_2()
            .gap_2()
            .rounded(theme.radius_tokens().md)
            .text_sm()
            .text_color(theme.tab_foreground)
            .when(selected, |this| {
                this.bg(theme.tokens.tab_active.background)
                    .text_color(theme.tab_active_foreground)
            })
            .hover(|this| if selected { this } else { this.bg(theme.muted) })
            .when_some(tab.page.icon(), |this, icon| {
                this.child(
                    Icon::default()
                        .path(icon)
                        .size(rems(0.875))
                        .flex_none()
                        .text_color(theme.muted_foreground),
                )
            })
            .when_some(tab.label, |this, label| {
                this.child(
                    div()
                        .debug_selector(move || format!("tab-method-{id}"))
                        .flex_none()
                        .child(method_label(label, cx)),
                )
            })
            .child(title)
            .child(close_slot)
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.select_tab(index, cx);
                this.focus(window, cx);

                if event.click_count() == 2 {
                    this.begin_rename(index, window, cx);
                }
            }))
    }
}

fn prompt_button(
    id: &'static str,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    Button::new(id)
        .debug_selector(move || id.into())
        .small()
        .label(label)
        .on_click(on_click)
}

fn prompt_banner(
    selector: &'static str,
    message: impl Into<SharedString>,
    buttons: [Button; 3],
    cx: &App,
) -> Div {
    h_flex()
        .debug_selector(move || selector.into())
        .flex_none()
        .px_3()
        .py_2()
        .gap_2()
        .bg(cx.theme().muted)
        .child(div().flex_1().child(message.into()))
        .children(buttons)
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Only request tabs can be renamed, so other tabs leave Rename tab
        // out of the palette.
        let renamable = self
            .selected
            .filter(|&index| self.tabs[index].page.is_renamable());

        let tab_bar = h_flex()
            .debug_selector(|| "main-tab-bar".into())
            .flex_none()
            .h(TAB_BAR_HEIGHT)
            // The environment picker runs to the edge.
            .pl_1()
            .gap_1()
            .bg(cx.theme().tab_bar)
            .border_b_1()
            .border_color(cx.theme().border)
            .child(self.tab_strip(window, cx))
            .child(
                Button::new("new-tab")
                    .debug_selector(|| "new-tab".into())
                    .ghost()
                    .small()
                    .flex_none()
                    .icon(IconName::Plus)
                    .accessibility_label("New tab")
                    .tooltip_with_action("New tab", &NewTab, Some("Workspace"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.new_tab(cx);
                        this.focus(window, cx);
                    })),
            )
            .child(self.new_tab_menu(cx))
            .child(div().flex_1())
            .child(self.environment_picker.clone());

        v_flex()
            .debug_selector(|| "main-view".into())
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .track_focus(&self.focus)
            .when_some(renamable, |this, index| {
                this.on_action(cx.listener(move |this, _: &RenameTab, window, cx| {
                    this.begin_rename(index, window, cx);
                }))
            })
            .bg(cx.theme().background)
            .child(tab_bar)
            // Saving from the close confirmation can find the request changed.
            .when(self.changed_on_disk.is_some(), |this| {
                this.child(self.changed_on_disk_prompt(cx))
            })
            .when(
                self.pending_close.is_some() && self.changed_on_disk.is_none(),
                |this| this.child(self.close_confirmation(cx)),
            )
            .when_some(self.save_error.clone(), |this, error| {
                this.child(
                    div()
                        .debug_selector(|| "request-save-error".into())
                        .flex_none()
                        .px_3()
                        .py_2()
                        .text_color(cx.theme().danger)
                        .child(error),
                )
            })
            .child(
                div()
                    .id("tab-content")
                    .debug_selector(|| "tab-content".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    // Focus the page before its controls handle the click, so
                    // clicking an input can keep focus instead of losing it here.
                    .capture_any_mouse_down(cx.listener(
                        |this, event: &MouseDownEvent, window, cx| {
                            if event.button == MouseButton::Left {
                                this.focus(window, cx);
                            }
                        },
                    ))
                    .map(|this| match self.selected {
                        Some(index) => this
                            .role(Role::TabPanel)
                            .aria_label(self.tabs[index].title.clone())
                            .child(self.tabs[index].page.render()),
                        None => this.child(placeholder(&self.focus, window, cx)),
                    }),
            )
    }
}
