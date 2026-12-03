use std::{
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use crate::actions::*;
use crate::{
    bottom_panel::BottomPanel,
    command_palette::CommandPalette,
    environment_panel::{EnvironmentPanel, EnvironmentPanelEvent},
    flow_panel::{FlowPanel, FlowPanelEvent},
    git_panel::GitPanel,
    git_state::{GitAction, GitEvent, GitState},
    history_panel::{HistoryPanel, HistoryPanelEvent},
    main_view::{MainView, Page, TabEdited},
    session::{SavedSidebar, SavedWindow, Session, SessionWriter},
    top_panel::TopPanel,
};
use agent_panel::{
    AgentPanel, AgentPanelEvent, Mention, MentionKind, OpenAgentSettings, ToggleAgentPanel,
};
use collection::{CollectionRegistry, Collections};
use collections_panel_ui::{CollectionPanel, CollectionPanelEvent};
use environment::GlobalEnvironments;
use flow::{FlowLibrary, SavedFlow};
use gpui_kit::base::{
    PANEL_MIN_SIZE,
    motion::{self, Transition},
};
use gpui_kit::component::{
    animation::ease_in_out_cubic,
    button::{Button, ButtonVariants},
    notification::Notification,
    resizable::{ResizablePanelEvent, ResizableState, h_resizable, resizable_panel},
    *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};
use request_history::History;
use settings_ui::{Settings, SettingsEvent, SettingsPage};
use tab_ui::{AddToAgent, Cite, CiteToAgent, Environments};
use updater::Updater;

/// How long after a tab changes its session is saved. Changes that follow
/// within the delay are saved together.
const CHECKPOINT_DELAY: Duration = Duration::from_secs(2);

/// Run `f` after the next frame is drawn. Next-frame callbacks run before the
/// frame is drawn, so work that needs newly shown views to be laid out runs
/// one frame later.
pub(crate) fn after_next_render<T: 'static>(
    window: &mut Window,
    cx: &Context<T>,
    f: impl FnOnce(&mut T, &mut Window, &mut Context<T>) + 'static,
) {
    cx.on_next_frame(window, move |_, window, cx| {
        cx.on_next_frame(window, f);
    });
}

fn set_flag(flag: &Entity<bool>, value: bool, cx: &mut App) {
    flag.update(cx, |current, cx| {
        *current = value;
        cx.notify();
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarSection {
    Collections,
    Environments,
    Flows,
    History,
}

impl SidebarSection {
    const ALL: [Self; 4] = [
        Self::Collections,
        Self::Environments,
        Self::Flows,
        Self::History,
    ];

    const fn meta(self) -> (&'static str, &'static str, f32) {
        match self {
            Self::Collections => ("collections-section", "Collections", 2.),
            Self::Environments => ("environments-section", "Environments", 1.),
            Self::Flows => ("flows-section", "Flows", 1.),
            Self::History => ("history-section", "History", 1.),
        }
    }
}

struct SectionState {
    open: bool,
    header: FocusHandle,
}

struct Workspace {
    top_panel: Entity<TopPanel>,
    sidebar: Entity<CollectionPanel>,
    environment_panel: Entity<EnvironmentPanel>,
    flow_panel: Entity<FlowPanel>,
    history: Entity<HistoryPanel>,
    sections: [SectionState; 4],
    main_view: Entity<MainView>,
    bottom_panel: Entity<BottomPanel>,
    git: Entity<GitState>,
    git_panel: Entity<GitPanel>,
    collections: Entity<Collections>,
    agent_panel: Entity<AgentPanel>,
    agent_panel_visible: Entity<bool>,

    main_split: Entity<ResizableState>,
    /// Whether a divider of the main split has been dragged. Until then, a
    /// panel that has not been drawn holds a placeholder size.
    split_resized: bool,
    sidebar_visible: Entity<bool>,

    /// Built when first opened.
    settings: Option<Entity<Settings>>,
    settings_visible: bool,
    previous_focus: Option<FocusHandle>,
    updater: Entity<Updater>,

    command_palette: Option<WeakEntity<list::ListState<CommandPalette>>>,

    /// Where the window, sidebar and tabs are saved, shortly after tabs
    /// change and when the window closes.
    session_path: PathBuf,
    session_writer: Arc<SessionWriter>,
    /// Counts the sessions captured, so an earlier one never replaces a
    /// later one.
    sessions_captured: u64,
    /// Whether the session is about to be saved after a change to the tabs.
    checkpoint_scheduled: bool,

    _subscriptions: Vec<Subscription>,
    _settings_subscription: Option<Subscription>,
}

impl Workspace {
    // Each store is loaded once at startup and handed over here.
    #[allow(clippy::too_many_arguments)]
    fn new(
        collections: CollectionRegistry,
        environments: GlobalEnvironments,
        flows: FlowLibrary,
        history: History,
        updater: Entity<Updater>,
        session: Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let Session {
            path: session_path,
            sidebar: sidebar_state,
            tabs,
            selected_tab,
            agent_panel: agent_panel_open,
            ..
        } = session;
        let sidebar_visible = cx.new(|_| sidebar_state.visible);
        let collections = cx.new(|_| Collections::new(collections));
        let git = cx.new(|cx| GitState::new(collections.clone(), cx));
        let git_panel = cx.new(|cx| GitPanel::new(git.clone(), sidebar_state.git, window, cx));
        let agent_panel_visible = cx.new(|_| agent_panel_open);
        // The bottom panel is cached, so it observes what it shows itself.
        let bottom_panel = cx.new(|cx| {
            BottomPanel::new(
                sidebar_visible.clone(),
                agent_panel_visible.clone(),
                git.clone(),
                git_panel.clone(),
                cx,
            )
        });

        let sidebar = cx.new(|cx| {
            CollectionPanel::new(collections.clone(), sidebar_state.collapsed, window, cx)
        });
        let active_environment = cx
            .try_global::<preferences::Preferences>()
            .and_then(|preferences| preferences.active_environment.clone());
        let environments = cx.new(|_| Environments::new(environments, active_environment));
        let environment_panel = cx.new(|cx| EnvironmentPanel::new(environments.clone(), cx));
        let flow_panel = cx.new(|cx| FlowPanel::new(flows, cx));

        // The session file is in the app's data directory.
        let data_directory = session_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let agent_panel = cx.new(|cx| {
            let collections = collections.clone();
            let flows = flow_panel.clone();
            AgentPanel::new(
                data_directory,
                move |cx| mentionable(collections.read(cx), flows.read(cx).flows()),
                window,
                cx,
            )
        });

        let history = cx.new(|cx| HistoryPanel::new(history, window, cx));
        let main_view = cx.new(|cx| {
            MainView::new(
                environments,
                collections.clone(),
                flow_panel.clone(),
                history.clone(),
                tabs,
                selected_tab,
                window,
                cx,
            )
        });
        let main_split = cx.new(|_| ResizableState::default());

        let subscriptions = vec![
            cx.subscribe_in(&sidebar, window, |this, _, event, window, cx| match event {
                CollectionPanelEvent::Open(path) => {
                    this.open_in_tabs(window, cx, |view, w, cx| view.open_saved(path, w, cx));
                }
                CollectionPanelEvent::Run(path) => {
                    this.open_in_tabs(window, cx, |view, _, cx| {
                        view.open_runner(path, cx);
                    });
                }
                CollectionPanelEvent::OpenUnsavedRequest(request) => {
                    this.update_tabs(window, cx, |view, cx| {
                        view.open_unsaved_request(request.clone(), cx)
                    });
                }
                CollectionPanelEvent::EnvironmentsImported => {
                    // Show the imported environments in the sidebar.
                    this.sections[SidebarSection::Environments as usize].open = true;
                    let environments = this.main_view.read(cx).environments.clone();
                    environments.update(cx, |environments, cx| environments.refresh(cx));
                    cx.notify();
                }
            }),
            cx.subscribe_in(
                &environment_panel,
                window,
                |this, _, event: &EnvironmentPanelEvent, window, cx| {
                    this.main_view.update(cx, |view, cx| match event {
                        EnvironmentPanelEvent::Open(name) => {
                            view.open_environment(name.clone(), window, cx);
                        }
                        EnvironmentPanelEvent::Rename(name) => {
                            view.rename_environment(name.clone(), window, cx)
                        }
                    });
                },
            ),
            cx.subscribe_in(
                &flow_panel,
                window,
                |this, _, event: &FlowPanelEvent, window, cx| match event {
                    FlowPanelEvent::Open(saved) => this.open_flow(saved, window, cx),
                    FlowPanelEvent::Renamed { path, name } => {
                        this.main_view
                            .update(cx, |view, cx| view.rename_flow(path, name.clone(), cx));
                    }
                    FlowPanelEvent::Deleted { path } => {
                        this.main_view
                            .update(cx, |view, cx| view.close_flow(path, cx));
                    }
                    FlowPanelEvent::Refreshed => {
                        this.main_view
                            .update(cx, |view, cx| view.follow_flows(window, cx));
                    }
                },
            ),
            cx.subscribe_in(
                &agent_panel,
                window,
                |this, _, event: &AgentPanelEvent, window, cx| match event {
                    AgentPanelEvent::FilesChanged => {
                        this.collections
                            .update(cx, |collections, cx| collections.reload(cx));
                        this.flow_panel.update(cx, |flows, cx| flows.refresh(cx));
                    }
                    AgentPanelEvent::ShowCite(origin) => this
                        .main_view
                        .update(cx, |view, cx| view.show_cite(origin, window, cx)),
                    AgentPanelEvent::OpenMention(mention) => this.open_mention(mention, window, cx),
                },
            ),
            cx.subscribe_in(
                &history,
                window,
                |this, _, event: &HistoryPanelEvent, window, cx| match event {
                    HistoryPanelEvent::Open { entry, record } => {
                        this.open_in_tabs(window, cx, |view, w, cx| {
                            view.open_history(entry, record.clone(), w, cx)
                        });
                    }
                },
            ),
            // The tab strip redraws as tabs open, close and are selected; edits
            // inside a tab are reported apart, so they do not redraw it.
            cx.observe_in(&main_view, window, |this, _, window, cx| {
                this.checkpoint_session(window, cx);
                // The next thread works where the active tab's collection is.
                let directory = this.agent_directory(cx);
                this.agent_panel
                    .update(cx, |panel, cx| panel.set_directory(directory, cx));
            }),
            cx.subscribe_in(&main_view, window, |this, _, _: &TabEdited, window, cx| {
                this.checkpoint_session(window, cx)
            }),
            cx.subscribe_in(&git, window, |_, _, event: &GitEvent, window, cx| {
                let GitEvent::Finished { action, errors } = event;
                let notification = if errors.is_empty() {
                    Notification::success(action.success_message())
                } else {
                    Notification::error(errors.join("\n")).title(action.error_title())
                };
                window.push_notification(notification, cx);
            }),
            // The sidebar counts each collection's changes.
            cx.observe(&git, |this, git, cx| {
                let changes = git.read(cx).changes_by_collection();
                this.sidebar
                    .update(cx, |sidebar, cx| sidebar.set_git_changes(changes, cx));
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.git.update(cx, |git, cx| git.refresh_on_return(cx));
                }
            }),
            cx.subscribe(&main_split, |this, _, _: &ResizablePanelEvent, _| {
                this.split_resized = true;
            }),
        ];

        // Start in the collections tree, or in the tabs while it is hidden,
        // folded or in place of the Git panel.
        if sidebar_state.visible && sidebar_state.collections && !sidebar_state.git {
            window.focus(&sidebar.focus_handle(cx), cx);
            main_view.update(cx, |view, cx| view.prepare_active_tab(window, cx));
        } else {
            main_view.update(cx, |view, cx| view.focus(window, cx));
        }

        let sections = [
            sidebar_state.collections,
            sidebar_state.environments,
            sidebar_state.flows,
            sidebar_state.history,
        ]
        .map(|open| SectionState {
            open,
            header: cx.focus_handle(),
        });

        let mut workspace = Self {
            top_panel: cx.new(|_| TopPanel),
            sidebar,
            environment_panel,
            flow_panel,
            history,
            sections,
            main_view,
            bottom_panel,
            git,
            git_panel,
            collections,
            agent_panel,
            agent_panel_visible,
            main_split,
            split_resized: false,
            sidebar_visible,
            settings: None,
            settings_visible: false,
            previous_focus: None,
            updater,
            command_palette: None,
            session_path,
            session_writer: Arc::default(),
            sessions_captured: 0,
            checkpoint_scheduled: false,
            _subscriptions: subscriptions,
            _settings_subscription: None,
        };

        if agent_panel_open {
            workspace.prepare_agent(cx);
        }

        workspace
    }

    fn section_contains_focus(&self, section: SidebarSection, window: &Window, cx: &App) -> bool {
        match section {
            SidebarSection::Collections => self.sidebar.read(cx).contains_focus(window, cx),
            SidebarSection::Environments => self
                .environment_panel
                .focus_handle(cx)
                .contains_focused(window, cx),
            SidebarSection::Flows => self.flow_panel.read(cx).contains_focus(window, cx),
            SidebarSection::History => self.history.read(cx).contains_focus(window, cx),
        }
    }

    /// Save the window, sidebar and tabs for the next launch.
    fn save_session(&mut self, window: &Window, cx: &App) {
        let (number, session) = self.capture_session(window, cx);
        self.session_writer.save(number, &session);
    }

    /// Save the session shortly after the tabs change, so a crash or a forced
    /// exit keeps what was typed until then.
    fn checkpoint_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.checkpoint_scheduled {
            return;
        }
        self.checkpoint_scheduled = true;

        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(CHECKPOINT_DELAY).await;

            let Ok((number, session, writer)) = this.update_in(cx, |this, window, cx| {
                this.checkpoint_scheduled = false;
                let (number, session) = this.capture_session(window, cx);

                (number, session, this.session_writer.clone())
            }) else {
                return;
            };

            // Flushing the file to disk would hold up typing.
            cx.background_executor()
                .spawn(async move { writer.save(number, &session) })
                .await;
        })
        .detach();
    }

    /// The window, sidebar and tabs as they are now, and the session's place
    /// among those captured.
    fn capture_session(&mut self, window: &Window, cx: &App) -> (u64, Session) {
        self.sessions_captured += 1;

        let session = Session {
            path: self.session_path.clone(),
            window: SavedWindow::capture(window, cx),
            sidebar: SavedSidebar {
                visible: *self.sidebar_visible.read(cx),
                collections: self.sections[SidebarSection::Collections as usize].open,
                environments: self.sections[SidebarSection::Environments as usize].open,
                flows: self.sections[SidebarSection::Flows as usize].open,
                history: self.sections[SidebarSection::History as usize].open,
                git: self.git_panel.read(cx).open,
                // JSON holds only UTF-8 paths. Folders with other names
                // expand again, rather than failing the whole save.
                collapsed: self
                    .sidebar
                    .read(cx)
                    .collapsed_paths()
                    .into_iter()
                    .filter(|path| path.to_str().is_some())
                    .collect(),
            },
            tabs: self.main_view.read(cx).saved_tabs(cx),
            selected_tab: self.main_view.read(cx).selected,
            agent_panel: *self.agent_panel_visible.read(cx),
        };

        (self.sessions_captured, session)
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<Settings> {
        if !self.settings_visible {
            self.previous_focus = window.focused(cx);
            self.settings_visible = true;
        }

        // The pages list every installed font and shortcut, so launching
        // does not build them.
        let settings = match &self.settings {
            Some(settings) => settings.clone(),
            None => {
                let settings = cx.new(|cx| Settings::new(self.updater.clone(), window, cx));
                self._settings_subscription = Some(cx.subscribe_in(
                    &settings,
                    window,
                    |this, _, _: &SettingsEvent, window, cx| this.close_settings(window, cx),
                ));
                self.settings = Some(settings.clone());

                settings
            }
        };

        settings.update(cx, |settings, cx| settings.focus(window, cx));
        cx.notify();

        settings
    }

    fn open_settings_page(
        &mut self,
        page: SettingsPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings(window, cx)
            .update(cx, |settings, cx| settings.select_page(page, window, cx));
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.settings_visible {
            return;
        }

        self.settings_visible = false;
        if let Some(focus) = self.previous_focus.take() {
            window.focus(&focus, cx);
        } else {
            window.blur(cx);
        }
        cx.notify();
    }

    fn toggle_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .command_palette
            .as_ref()
            .is_some_and(|palette| palette.upgrade().is_some())
        {
            window.close_dialog(cx);
            return;
        }

        // Leave other dialogs, such as saving a request, uninterrupted.
        if window.has_active_dialog(cx) {
            return;
        }

        if self.settings_visible {
            self.close_settings(window, cx);
            // Commands are read from the rendered workspace, so open once it is drawn again.
            after_next_render(window, cx, Self::open_command_palette);
            return;
        }

        self.open_command_palette(window, cx);
    }

    fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Focus can stay on a row of the hidden sidebar, where workspace
        // commands do nothing. Run them from the tabs instead.
        if !window.is_action_available(&NewTab, cx) {
            self.main_view.update(cx, |view, cx| view.focus(window, cx));
        }

        let palette =
            CommandPalette::open(self.sidebar.clone(), self.main_view.clone(), window, cx);
        self.command_palette = Some(palette.downgrade());
    }

    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let visible = *self.sidebar_visible.read(cx);
        // A hidden sidebar is not drawn, so keys sent to it would miss the
        // workspace's shortcuts.
        if visible && self.sidebar_contains_focus(window, cx) {
            self.main_view.update(cx, |view, cx| view.focus(window, cx));
        }

        set_flag(&self.sidebar_visible, !visible, cx);
        cx.notify();
    }

    fn sidebar_contains_focus(&self, window: &Window, cx: &App) -> bool {
        self.git_panel.read(cx).focus.contains_focused(window, cx)
            || SidebarSection::ALL.into_iter().any(|section| {
                self.sections[section as usize].header.is_focused(window)
                    || self.section_contains_focus(section, window, cx)
            })
    }

    fn toggle_sidebar_section(
        &mut self,
        section: SidebarSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.sections[section as usize];
        state.open = !state.open;
        self.release_section_focus(section, window, cx);
        cx.notify();
    }

    /// Keys must not go to the rows of a folded section. Its header can open
    /// it again.
    fn release_section_focus(&self, section: SidebarSection, window: &mut Window, cx: &mut App) {
        let state = &self.sections[section as usize];
        if !state.open && self.section_contains_focus(section, window, cx) {
            window.focus(&state.header, cx);
        }
    }

    /// Show a sidebar section in place of the Git panel, optionally opening
    /// the sidebar too when the user must see what appears in it.
    fn reveal_section(
        &mut self,
        section: SidebarSection,
        show_sidebar: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if show_sidebar {
            set_flag(&self.sidebar_visible, true, cx);
        }
        if self.git_panel.read(cx).open {
            self.show_git_panel(false, window, cx);
        }
        self.sections[section as usize].open = true;
        cx.notify();
    }

    fn toggle_git_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = *self.sidebar_visible.read(cx) && self.git_panel.read(cx).open;
        self.show_git_panel(!shown, window, cx);
    }

    /// Show the Git panel in the sidebar, or the sidebar's sections again.
    fn show_git_panel(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Keys must not go to the rows of the view that leaves the sidebar.
        let focused = self.sidebar_contains_focus(window, cx);

        if open {
            set_flag(&self.sidebar_visible, true, cx);
        }
        self.git_panel
            .update(cx, |panel, cx| panel.set_open(open, cx));

        if focused {
            if open {
                let focus = self.git_panel.read(cx).focus.clone();
                window.focus(&focus, cx);
            } else if self.sections[SidebarSection::Collections as usize].open {
                window.focus(&self.sidebar.focus_handle(cx), cx);
            } else {
                self.main_view.update(cx, |view, cx| view.focus(window, cx));
            }
        }

        cx.notify();
    }

    fn toggle_agent_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if *self.agent_panel_visible.read(cx) {
            // A hidden panel is not drawn, so keys sent to it would miss the
            // workspace's shortcuts.
            if self
                .agent_panel
                .focus_handle(cx)
                .contains_focused(window, cx)
            {
                self.main_view.update(cx, |view, cx| view.focus(window, cx));
            }
            set_flag(&self.agent_panel_visible, false, cx);
            cx.notify();
            return;
        }

        self.show_agent_panel(window, cx);
    }

    /// Show the agent panel with its message box focused.
    fn show_agent_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = *self.agent_panel_visible.read(cx);
        set_flag(&self.agent_panel_visible, true, cx);
        self.prepare_agent(cx);

        let panel = self.agent_panel.clone();
        if shown {
            panel.update(cx, |panel, cx| panel.focus_composer(window, cx));
        } else {
            // The panel is drawn from the next frame.
            after_next_render(window, cx, move |_, window, cx| {
                panel.update(cx, |panel, cx| panel.focus_composer(window, cx));
            });
        }
        cx.notify();
    }

    /// Start the agent where it should work, unless it runs.
    fn prepare_agent(&mut self, cx: &mut Context<Self>) {
        let directory = self.agent_directory(cx);
        self.agent_panel.update(cx, |panel, cx| {
            panel.set_directory(directory, cx);
            panel.shown(cx);
        });
    }

    fn cite_to_agent(&mut self, cite: &Cite, window: &mut Window, cx: &mut Context<Self>) {
        self.show_agent_panel(window, cx);
        self.agent_panel
            .update(cx, |panel, cx| panel.add_cite(cite.clone(), window, cx));
    }

    /// Where the agent works: the Git repository of the collection in the
    /// active tab, so it can read the code its requests call, or the folder
    /// of a collection opened from elsewhere. Otherwise the app's data.
    fn agent_directory(&self, cx: &App) -> PathBuf {
        let collection = self
            .main_view
            .read(cx)
            .active_page()
            .and_then(|page| page.location(cx))
            .map(|location| location.collection.clone());
        let data = self
            .session_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();

        let Some(collection) = collection else {
            return data;
        };
        if let Some(root) = self
            .git
            .read(cx)
            .repositories
            .iter()
            .map(|known| known.repository.root())
            .filter(|root| collection.starts_with(root))
            .max_by_key(|root| root.components().count())
        {
            return root.to_path_buf();
        }
        if collection.starts_with(&data) {
            data
        } else {
            collection
        }
    }

    /// Open the saved request, flow or collection a mention in the agent
    /// panel names, unless it is gone.
    fn open_mention(&mut self, mention: &Mention, window: &mut Window, cx: &mut Context<Self>) {
        match mention.kind {
            MentionKind::Flow => {
                if let Some(saved) = self.flow_panel.read(cx).get(&mention.path).cloned() {
                    self.open_flow(&saved, window, cx);
                }
            }
            MentionKind::Request { .. } | MentionKind::Collection => {
                self.open_in_tabs(window, cx, |view, w, cx| {
                    view.open_saved(&mention.path, w, cx)
                });
            }
        }
    }

    fn create_collection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal_section(SidebarSection::Collections, true, window, cx);
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.create_collection(window, cx));
    }

    fn import_collection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal_section(SidebarSection::Collections, true, window, cx);
        let environments = self
            .main_view
            .read(cx)
            .environments
            .read(cx)
            .catalog()
            .clone();
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.open_import_dialog(environments, window, cx)
        });
    }

    fn open_collection_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal_section(SidebarSection::Collections, true, window, cx);
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.open_folder(window, cx));
    }

    /// Run a Git action in every repository that holds collections. Without
    /// any, the Git panel opens to start one.
    fn run_git(&mut self, action: GitAction, window: &mut Window, cx: &mut Context<Self>) {
        if self.git.read(cx).repositories.is_empty() {
            self.show_git_panel(true, window, cx);
            return;
        }

        self.git
            .update(cx, |git, cx| git.run(action, None, None, cx));
    }

    fn create_environment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal_section(SidebarSection::Environments, false, window, cx);
        self.main_view
            .update(cx, |view, cx| view.create_environment(window, cx));
    }

    /// Create a flow, open it, and name it in the sidebar.
    fn create_flow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal_section(SidebarSection::Flows, true, window, cx);

        let Some(path) = self.flow_panel.update(cx, |flows, cx| flows.create(cx)) else {
            return;
        };
        if let Some(saved) = self.flow_panel.read(cx).get(&path).cloned() {
            self.open_flow(&saved, window, cx);
        }

        // Opening the tab focuses its canvas, so the name is edited after.
        self.flow_panel
            .update(cx, |flows, cx| flows.begin_rename(path, window, cx));
    }

    fn open_flow(&mut self, saved: &SavedFlow, window: &mut Window, cx: &mut Context<Self>) {
        self.open_in_tabs(window, cx, |view, w, cx| {
            view.open_flow(saved.clone(), w, cx);
        });
    }

    fn clear_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The confirmation shows in the section, so it must be visible.
        self.reveal_section(SidebarSection::History, false, window, cx);
        self.history
            .update(cx, |history, cx| history.request_clear(window, cx));
    }

    /// How far a section is open, from 0 when folded to 1 when open.
    fn section_progress(&self, section: SidebarSection, window: &mut Window, cx: &mut App) -> f32 {
        let (id, _, _) = section.meta();
        motion::transition(
            (id, "fold"),
            if self.sections[section as usize].open {
                1.0
            } else {
                0.0
            },
            Transition::new(Duration::from_millis(200)).ease(ease_in_out_cubic),
            window,
            cx,
        )
    }

    /// How far the panel at `ix` of the main split slides out. It is also
    /// the panel's initial size, which a panel without a size of its own is
    /// drawn at, so the panel always slides by the width it is drawn at.
    fn side_panel_width(
        &self,
        ix: usize,
        default: Pixels,
        range: Range<Pixels>,
        cx: &App,
    ) -> Pixels {
        let size = match self.main_split.read(cx).sizes().get(ix).copied() {
            Some(size) if self.split_resized || size != PANEL_MIN_SIZE => size,
            _ => default,
        };

        size.clamp(range.start, range.end)
    }

    fn section_header(
        &self,
        section: SidebarSection,
        progress: f32,
        count: usize,
        buttons: Vec<Button>,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (id, label, _) = section.meta();
        let state = &self.sections[section as usize];
        let focus_visible = state.header.is_focused(window) && window.last_input_was_keyboard();

        let toggle = gpui_kit::base::Button::new(id)
            .debug_selector(move || id.into())
            .track_focus(&state.header)
            .accessibility_label(label)
            .aria_expanded(state.open)
            .flex_1()
            .min_w_0()
            .h_full()
            .justify_start()
            .pl_2()
            .gap_2()
            .rounded(theme.radius_tokens().md)
            .cursor_default()
            .when(focus_visible, |this| this.focus_ring_style(window, cx))
            // Clicking keeps focus where it is, like other buttons.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.toggle_sidebar_section(section, window, cx)
            }))
            .child(
                Icon::new(IconName::ChevronRight)
                    .size_3p5()
                    .flex_none()
                    .rotate(percentage(progress / 4.)),
            )
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label.to_uppercase()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(count.to_string()),
            );

        div().flex_none().h_8().w_full().px_2().child(
            h_flex()
                .size_full()
                .rounded(theme.radius_tokens().md)
                .pr_1()
                .hover(|style| style.bg(theme.sidebar_accent.opacity(0.55)))
                .child(toggle)
                .children(buttons.into_iter().map(|button| button.ghost().xsmall())),
        )
    }

    fn sidebar(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let frame = v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .border_r_1()
            .border_color(cx.theme().sidebar_border);
        if self.git_panel.read(cx).open {
            return frame.child(self.git_panel.clone()).into_any_element();
        }

        let border = cx.theme().sidebar_border;
        let mut panel = frame.pt_1();

        for (index, section) in SidebarSection::ALL.into_iter().enumerate() {
            let progress = self.section_progress(section, window, cx);
            // A folding section's rows stay on screen, where a click can still
            // focus them.
            self.release_section_focus(section, window, cx);

            let btn =
                |id: &'static str,
                 icon: Icon,
                 tip: &'static str,
                 action: Option<&'static dyn Action>,
                 handler: fn(&mut Self, &mut Window, &mut Context<Self>)| {
                    Button::new(id)
                        .debug_selector(move || id.into())
                        .icon(icon)
                        .map(|b| match action {
                            Some(a) => b.tooltip_with_action(tip, a, Some("Workspace")),
                            None => b.tooltip(tip),
                        })
                        .on_click(cx.listener(move |this, _, window, cx| handler(this, window, cx)))
                };

            let (count, view, buttons): (usize, AnyView, Vec<Button>) = match section {
                SidebarSection::Collections => (
                    self.sidebar.read(cx).collection_count(),
                    self.sidebar.clone().into(),
                    vec![
                        btn(
                            "new-collection",
                            Icon::new(IconName::Plus),
                            "New Collection",
                            Some(&NewCollection),
                            Self::create_collection,
                        ),
                        btn(
                            "open-collection-folder",
                            Icon::new(IconName::FolderOpen),
                            "Open Folder as Collection",
                            Some(&OpenCollectionFolder),
                            Self::open_collection_folder,
                        ),
                        btn(
                            "import-collection",
                            Icon::default().path("icons/import.svg"),
                            "Import Collection",
                            Some(&ImportCollection),
                            Self::import_collection,
                        ),
                    ],
                ),
                SidebarSection::Environments => (
                    self.main_view.read(cx).environments.read(cx).names().len(),
                    self.environment_panel.clone().into(),
                    vec![btn(
                        "new-environment",
                        Icon::new(IconName::Plus),
                        "New Environment",
                        None,
                        Self::create_environment,
                    )],
                ),
                SidebarSection::Flows => (
                    self.flow_panel.read(cx).count(),
                    self.flow_panel.clone().into(),
                    vec![btn(
                        "new-flow",
                        Icon::new(IconName::Plus),
                        "New Flow",
                        Some(&NewFlow),
                        Self::create_flow,
                    )],
                ),
                SidebarSection::History => {
                    let count = self.history.read(cx).count();
                    (
                        count,
                        self.history.clone().into(),
                        vec![
                            btn(
                                "clear-history",
                                Icon::default().path("icons/trash.svg"),
                                "Clear History",
                                None,
                                Self::clear_history,
                            )
                            .disabled(count == 0),
                        ],
                    )
                }
            };

            if index > 0 {
                panel = panel.child(div().flex_none().mx_2().h(px(1.)).bg(border));
            }
            panel = panel.child(self.section_header(section, progress, count, buttons, window, cx));

            // Open sections share the height, like the sections of an editor sidebar,
            // and collections, the main one, get twice the share of the others.
            // A folding section gives its share away and clips its rows. An open
            // one does not clip, so focus rings at its edges stay whole.
            if progress > 0.0 {
                let (_, _, share) = section.meta();
                panel = panel.child(
                    div()
                        .w_full()
                        .flex_basis(relative(0.))
                        .flex_grow(progress * share)
                        .min_h_0()
                        .when(progress < 1.0, |this| this.overflow_hidden())
                        .child(view.cached(StyleRefinement::default().size_full())),
                );
            }
        }

        panel.into_any_element()
    }

    fn open_in_tabs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        open: impl FnOnce(&mut MainView, &mut Window, &mut Context<MainView>),
    ) {
        self.main_view.update(cx, |view, cx| {
            open(view, window, cx);
            view.prepare_active_tab(window, cx);
        });
    }

    fn update_tabs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut MainView, &mut Context<MainView>),
    ) {
        self.main_view.update(cx, |view, cx| {
            update(view, cx);
            view.focus(window, cx);
        });
    }
}

/// What a message to the agent can mention: every saved request, in the
/// order the sidebar shows them, then the flows and the collections.
fn mentionable(collections: &Collections, flows: &[SavedFlow]) -> Vec<Mention> {
    let all = collections.registry().collections();
    let requests = all
        .iter()
        .flat_map(|collection| {
            collections
                .requests_in(&collection.path)
                .unwrap_or_default()
        })
        .map(|(location, file)| Mention {
            kind: MentionKind::Request {
                method: file.request.label(),
                url: file.request.url().to_owned(),
                collection: location.collection_name(),
                folders: location.folders(),
            },
            name: file.name.clone().into(),
            path: location.path,
        });
    let flows = flows.iter().map(|saved| Mention {
        kind: MentionKind::Flow,
        name: saved.name.clone().into(),
        path: saved.path.clone(),
    });
    let collections = all.iter().map(|collection| Mention {
        kind: MentionKind::Collection,
        name: collection::directory_name(&collection.path).into(),
        path: collection.path.clone(),
    });

    requests.chain(flows).chain(collections).collect()
}

/// Handle an app-level action in `workspace` regardless of where focus is.
fn on_window_action<A: Action>(
    workspace: &Entity<Workspace>,
    window: AnyWindowHandle,
    activate: bool,
    cx: &mut App,
    handler: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) {
    let workspace = workspace.downgrade();
    let handler = Rc::new(handler);

    cx.on_action(move |_: &A, cx| {
        let workspace = workspace.clone();
        let handler = handler.clone();

        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = workspace.update(cx, |this, cx| handler(this, window, cx));

                if activate {
                    window.activate_window();
                }
            });
        });
    });
}

macro_rules! bind_actions {
    ($el:expr, $cx:expr; $($kind:ident $action:ty => $target:expr),* $(,)?) => {
        $el $(.on_action(bind_actions!(@listener $cx, $kind, $action, $target)))*
    };
    (@listener $cx:expr, run, $action:ty, $method:expr) => {
        $cx.listener(|this, _: &$action, window, cx| $method(this, window, cx))
    };
    (@listener $cx:expr, git, $action:ty, $git_action:expr) => {
        $cx.listener(|this, _: &$action, window, cx| this.run_git($git_action, window, cx))
    };
    (@listener $cx:expr, view, $action:ty, $method:expr) => {
        $cx.listener(|this, _: &$action, window, cx| {
            this.main_view.update(cx, |view, cx| $method(view, window, cx));
        })
    };
    (@listener $cx:expr, tab, $action:ty, $method:expr) => {
        $cx.listener(|this, _: &$action, window, cx| this.update_tabs(window, cx, $method))
    };
    (@listener $cx:expr, select, $action:ty, $index:expr) => {
        $cx.listener(|this, _: &$action, window, cx| {
            this.update_tabs(window, cx, |view, cx| view.select_tab($index, cx));
        })
    };
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Keep the screen entities alive, but only lay out the visible screen.
        // GPUI still requests child layouts beneath display: none containers.
        if self.settings_visible
            && let Some(settings) = self.settings.clone()
        {
            return div()
                .size_full()
                .text_base()
                .child(settings)
                .into_any_element();
        }

        let panel_progress = |id, visible, window: &mut Window, cx: &mut App| {
            motion::transition(
                id,
                if visible { 1.0 } else { 0.0 },
                Transition::new(Duration::from_millis(150)).ease(ease_in_out_cubic),
                window,
                cx,
            )
        };
        let sidebar_progress = panel_progress(
            "sidebar-visibility",
            *self.sidebar_visible.read(cx),
            window,
            cx,
        );
        let agent_visible = *self.agent_panel_visible.read(cx);
        let agent_progress = panel_progress("agent-panel-visibility", agent_visible, window, cx);

        let rem_size = window.rem_size();
        let sidebar_range = rems(14.).to_pixels(rem_size)..rems(30.).to_pixels(rem_size);
        let sidebar_width =
            self.side_panel_width(0, rems(19.).to_pixels(rem_size), sidebar_range.clone(), cx);
        let agent_range = rems(18.).to_pixels(rem_size)..rems(48.).to_pixels(rem_size);
        let agent_width =
            self.side_panel_width(2, rems(24.).to_pixels(rem_size), agent_range.clone(), cx);

        // Commands that only apply to some tabs stay out of the palette for
        // the others. They are handled here, so they also work while the
        // sidebar has focus.
        let active_page = self.main_view.read(cx).active_page();
        let has_url = active_page.is_some_and(Page::is_request);
        let copyable = active_page.is_some_and(Page::can_copy_as_command);
        // Server-side decorations already draw the title and window buttons.
        // The in-app row would only repeat "Request Eagle" above the sidebar.
        let system_title_bar =
            cfg!(target_os = "linux") && matches!(window.window_decorations(), Decorations::Server);

        let workspace = bind_actions!(
            v_flex()
                .size_full()
                .key_context("Workspace")
                .on_action(cx.listener(|this, cite: &CiteToAgent, window, cx| {
                    this.cite_to_agent(&cite.0, window, cx);
                }))
                .on_action(cx.listener(|this, _: &FocusSidebarSearch, window, cx| {
                    this.reveal_section(SidebarSection::Collections, true, window, cx);
                    this.sidebar
                        .update(cx, |sidebar, cx| sidebar.focus_search(window, cx));
                }))
                .on_action(cx.listener(|this, _: &GitCommit, window, cx| {
                    this.show_git_panel(true, window, cx);
                    this.git_panel
                        .update(cx, |panel, cx| panel.begin_commit(window, cx));
                })),
            cx;
            // A tab quotes what has focus in it. Elsewhere there is nothing
            // to cite, so the agent is shown.
            run AddToAgent => Self::show_agent_panel,
            run NewCollection => Self::create_collection,
            run ImportCollection => Self::import_collection,
            run NewFlow => Self::create_flow,
            run OpenCollectionFolder => Self::open_collection_folder,
            git GitPull => GitAction::Pull,
            git GitPush => GitAction::Push,
            git GitSync => GitAction::Sync,
            view OpenEnvironmentSelector => MainView::open_environment_picker,
            view SendRequest => MainView::send_request,
            view SaveRequest => MainView::save_active_request,
            tab NewTab => MainView::new_tab,
            tab NewGrpcTab => MainView::new_grpc_tab,
            tab NewWebSocketTab => MainView::new_websocket_tab,
            tab CloseTab => MainView::close_active_tab,
            tab PreviousTab => |view, cx| view.cycle_tab(true, cx),
            tab NextTab => |view, cx| view.cycle_tab(false, cx),
            select SelectTab1 => 0,
            select SelectTab2 => 1,
            select SelectTab3 => 2,
            select SelectTab4 => 3,
            select SelectTab5 => 4,
            select SelectTab6 => 5,
            select SelectTab7 => 6,
            select SelectTab8 => 7,
            tab SelectLastTab => MainView::select_last_tab,
        )
        .when(has_url, |this| {
            this.on_action(cx.listener(|this, _: &FocusUrl, window, cx| {
                this.main_view
                    .update(cx, |view, cx| view.focus_url(window, cx));
            }))
        })
        .when(copyable, |this| {
            this.on_action(cx.listener(|this, _: &CopyAsCurl, window, cx| {
                this.main_view
                    .update(cx, |view, cx| view.copy_as_command(window, cx));
            }))
        })
        .when(!system_title_bar, |this| {
            // Keep the cached frame aligned with the native title-bar inset.
            this.child(
                self.top_panel
                    .clone()
                    .cached(StyleRefinement::default().w_full().h(px(34.)).flex_none()),
            )
        })
        .child(
            div().flex_1().min_h_0().overflow_hidden().child(
                h_resizable("main_split")
                    .with_state(&self.main_split)
                    .child(
                        resizable_panel()
                            .visible(sidebar_progress > 0.0)
                            .flex_none()
                            .ml(sidebar_width * (sidebar_progress - 1.0))
                            .size(sidebar_width)
                            .size_range(sidebar_range)
                            .child(self.sidebar(window, cx)),
                    )
                    .child(self.main_view.clone().into_any_element())
                    .child(
                        resizable_panel()
                            // Drawn from the frame it is shown, out of
                            // sight, so its message box can take focus.
                            .visible(agent_visible || agent_progress > 0.0)
                            .flex_none()
                            .mr(agent_width * (agent_progress - 1.0))
                            .size(agent_width)
                            .size_range(agent_range)
                            .child(self.agent_panel.clone()),
                    ),
            ),
        )
        .child(
            self.bottom_panel
                .clone()
                .cached(StyleRefinement::default().w_full().h_8().flex_none()),
        );

        div()
            .size_full()
            .text_base()
            .child(workspace)
            .into_any_element()
    }
}

/// Save the session as the window closes, while its bounds can still be
/// read, or when the app quits with the window open.
fn save_session_on_close(workspace: &Entity<Workspace>, window: &Window, cx: &mut App) {
    let save = |workspace: &WeakEntity<Workspace>, window: &Window, cx: &mut App| {
        if let Some(workspace) = workspace.upgrade() {
            workspace.update(cx, |workspace, cx| workspace.save_session(window, cx));
        }
    };
    let closing = workspace.downgrade();
    window.on_window_should_close(cx, move |window, cx| {
        save(&closing, window, cx);
        true
    });

    let workspace = workspace.downgrade();
    let handle = window.window_handle();
    cx.on_app_quit(move |cx| {
        let _ = handle.update(cx, |_, window, cx| save(&workspace, window, cx));
        async {}
    })
    .detach();
}

/// `cookies` is the jar that every request shares, or why it could not be
/// read. `session` is how the workspace last looked; it is saved again
/// shortly after tabs change and when the window closes.
// Each store is loaded once at startup and handed over here.
#[allow(clippy::too_many_arguments)]
pub fn init(
    collections: CollectionRegistry,
    environments: GlobalEnvironments,
    flows: FlowLibrary,
    cookies: Result<request::CookieJar, String>,
    history: History,
    updater: Entity<Updater>,
    session: Session,
    window: &mut Window,
    cx: &mut App,
) -> AnyView {
    crate::actions::init(cx);
    agent_panel::init(cx);
    tab_ui::Cookies::init(cookies, cx);

    let workspace = cx.new(|cx| {
        Workspace::new(
            collections,
            environments,
            flows,
            history,
            updater,
            session,
            window,
            cx,
        )
    });
    save_session_on_close(&workspace, window, cx);

    let handle = window.window_handle();
    macro_rules! bind {
        ($action:ty, $activate:expr, $handler:expr) => {
            on_window_action::<$action>(&workspace, handle, $activate, cx, $handler)
        };
    }
    bind!(ToggleLeftSidebar, false, Workspace::toggle_sidebar);
    bind!(ToggleAgentPanel, false, Workspace::toggle_agent_panel);
    bind!(ToggleGitPanel, false, Workspace::toggle_git_panel);
    bind!(
        ToggleCommandPalette,
        false,
        Workspace::toggle_command_palette
    );
    bind!(OpenCookies, false, |this, w, cx| {
        this.close_settings(w, cx);
        this.update_tabs(w, cx, MainView::open_cookies);
    });
    bind!(OpenGeneralSettings, true, |this, w, cx| {
        this.open_settings_page(SettingsPage::General, w, cx)
    });
    bind!(OpenAgentSettings, false, |this, w, cx| {
        this.open_settings_page(SettingsPage::Agents, w, cx)
    });
    bind!(OpenSettings, true, |this, w, cx| {
        this.open_settings(w, cx);
    });

    workspace.into()
}
