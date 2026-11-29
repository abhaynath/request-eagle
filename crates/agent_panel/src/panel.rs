use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ffi::OsString,
    ops::Range,
    path::PathBuf,
};

use agent::acp::Responder;
use agent::acp::schema::v1::{
    ContentBlock, PermissionOption, PermissionOptionKind, RequestPermissionOutcome,
    RequestPermissionResponse, SelectedPermissionOutcome, SessionConfigKind, SessionConfigOption,
    SessionConfigOptionCategory, SessionUpdate, StopReason, ToolCallStatus, ToolKind,
};
use agent::{AGENTS, Agent, Command, Connection, Event, Failure};
use futures::StreamExt as _;
use gpui_kit::component::{
    input::{InlineToken, InputContent, InputEvent, RopeExt as _, TextareaState},
    message_scroller::MessageScrollerState,
};
use gpui_kit::*;
use preferences::{Preferences, ProviderPreferences};
use tab_ui::{Cite, CiteOrigin};
use tempfile::TempPath;

use crate::mention::Mention;
use crate::mention_menu::MentionMenu;
use crate::option_menu::OptionMenu;
use crate::prompt::{Briefing, prompt};
use crate::thread::{Entry, Notice, Reference, Thread, UserMessage};

pub enum AgentPanelEvent {
    /// The agent may have changed saved requests or flows, so the app reads
    /// them again.
    FilesChanged,
    /// Show the tab a cite comes from, or its saved request.
    ShowCite(CiteOrigin),
    /// Open the saved request, flow or collection a mention names.
    OpenMention(Mention),
}

/// The agent the panel talks to, and the thread with it. The agent runs as
/// a process of its own, started when the panel is first shown and ended
/// with the thread.
pub struct AgentPanel {
    pub(crate) agent: &'static Agent,
    /// The agents found on this computer and turned on in the settings, once
    /// looked for, and the `PATH` they run with.
    pub(crate) installed: Option<(Vec<&'static Agent>, OsString)>,
    looking: Option<Task<()>>,
    /// Reading the agent's environment variables before it starts.
    pub(crate) starting: Option<Task<()>>,
    pub(crate) briefing: Briefing,
    /// Where the next thread's agent works.
    pub(crate) directory: PathBuf,
    pub(crate) session: Option<Session>,
    pub(crate) failure: Option<Failure>,
    /// Whether the agent is answering a message.
    pub(crate) running: bool,
    /// A message sent while the agent was starting.
    queued: Option<(InputContent, Vec<(String, Reference)>)>,
    /// Whether the thread's first message, which briefs the agent, was sent.
    briefed: bool,
    /// Whether the prompt on its way to the agent carries the briefing.
    briefing_on_its_way: bool,
    /// Long cites saved for the agent to read, deleted with the thread.
    cite_files: Vec<TempPath>,

    pub(crate) thread: Thread,
    pub(crate) scroller: Entity<MessageScrollerState>,
    /// Sent messages, shown with their cites and mentions, by entry.
    pub(crate) messages: HashMap<usize, Entity<TextareaState>>,
    /// The thoughts and tool calls opened to show their text, by entry.
    pub(crate) expanded: HashSet<usize>,
    /// The focus of the rows that open them, by entry.
    pub(crate) disclosures: HashMap<usize, FocusHandle>,
    /// The tool calls the agent asks to run, by their ID.
    pub(crate) permissions: HashMap<String, Permission>,
    /// The menus of the agent's options in the message box, by option ID.
    pub(crate) option_menus: HashMap<String, OptionMenu>,

    pub(crate) composer: Entity<TextareaState>,
    /// The agent the message box's placeholder names.
    pub(crate) placeholder: Option<&'static Agent>,
    /// The cites and mentions in the message being written, by the ID of
    /// their token.
    pub(crate) references: Vec<(String, Reference)>,
    next_reference: usize,
    /// The menu that `@` opens in the message box.
    pub(crate) mention_menu: MentionMenu,
    pub(crate) focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

pub(crate) struct Session {
    connection: Connection,
    /// Where the agent works.
    pub(crate) directory: PathBuf,
    /// Whether the settings ask the agent to ask before running tools.
    ask_before_tools: bool,
    /// Whether the panel allows the tools the agent asks about, as it does
    /// while the agent runs in its mode that does not ask.
    auto_approve: bool,
    /// Set once the agent takes prompts.
    pub(crate) ready: Option<Ready>,
    _events: Task<()>,
}

pub(crate) struct Ready {
    embedded_context: bool,
    /// The agent's options as shown, with a change made here before the
    /// agent confirms it.
    pub(crate) options: Vec<SessionConfigOption>,
    /// The options as the agent last confirmed them.
    confirmed: Vec<SessionConfigOption>,
    /// The options set to an exact choice that the agent has not reported
    /// back yet, so an agent that keeps its default is not asked again.
    making_exact: HashSet<String>,
}

pub(crate) struct Permission {
    pub(crate) options: Vec<PermissionOption>,
    responder: Responder<RequestPermissionResponse>,
}

impl EventEmitter<AgentPanelEvent> for AgentPanel {}

impl AgentPanel {
    /// `data_directory` is where the app keeps collections and flows, and
    /// where the agent works unless told otherwise. `mentionable` lists the
    /// saved requests, flows and collections a message can mention.
    pub fn new(
        data_directory: PathBuf,
        mentionable: impl Fn(&App) -> Vec<Mention> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let agent = cx
            .try_global::<Preferences>()
            .and_then(|preferences| preferences.agents.selected.as_deref())
            .and_then(Agent::find)
            .unwrap_or(&AGENTS[0]);
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 10)
                .submit_on_enter(true)
        });
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        let subscriptions = vec![
            cx.subscribe_in(
                &composer,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                },
            ),
            // A typed `@` opens the mention menu, and the caret leaving it
            // closes the menu.
            cx.observe_in(&composer, window, |this, _, window, cx| {
                this.follow_composer(window, cx)
            }),
            cx.observe(&scroller, |_, _, cx| cx.notify()),
            // Agents turned on or off, or set up differently, in the settings.
            cx.observe_global::<Preferences>(|this, cx| {
                if this.installed.is_some() {
                    this.look_for_agents(false, cx);
                }
                cx.notify();
            }),
        ];

        Self {
            agent,
            installed: None,
            looking: None,
            starting: None,
            briefing: Briefing {
                data_directory: data_directory.clone(),
                cli: None,
            },
            directory: data_directory,
            session: None,
            failure: None,
            running: false,
            queued: None,
            briefed: false,
            briefing_on_its_way: false,
            cite_files: Vec::new(),
            thread: Thread::default(),
            scroller,
            messages: HashMap::new(),
            expanded: HashSet::new(),
            disclosures: HashMap::new(),
            permissions: HashMap::new(),
            option_menus: HashMap::new(),
            composer,
            placeholder: None,
            references: Vec::new(),
            next_reference: 1,
            mention_menu: MentionMenu::new(mentionable),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    /// Get the agent ready when the panel is shown. Finding the agents
    /// starts a login shell, so it waits until then.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        if self.installed.is_none() {
            self.look_for_agents(true, cx);
        } else if self.session.is_none() && self.failure.is_none() {
            self.start(cx);
        }
    }

    pub fn focus_composer(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |composer, cx| composer.focus(window, cx));
    }

    /// Where the next thread's agent works, such as the repository of the
    /// collection in the active tab.
    pub fn set_directory(&mut self, directory: PathBuf, cx: &mut Context<Self>) {
        if self.directory != directory {
            self.directory = directory;
            cx.notify();
        }
    }

    /// The settings of the agent the panel runs.
    pub(crate) fn provider(&self, cx: &App) -> ProviderPreferences {
        cx.try_global::<Preferences>()
            .map(|preferences| preferences.agents.provider(self.agent.id))
            .unwrap_or_default()
    }

    pub(crate) fn ready(&self) -> Option<&Ready> {
        self.session.as_ref()?.ready.as_ref()
    }

    fn ready_mut(&mut self) -> Option<&mut Ready> {
        self.session.as_mut()?.ready.as_mut()
    }

    pub(crate) fn installed_agents(&self) -> &[&'static Agent] {
        self.installed
            .as_ref()
            .map_or(&[], |(installed, _)| installed.as_slice())
    }

    /// Run the agent chosen before, or else one that is here, unless a thread
    /// with it is on.
    fn ensure_installed_agent(&mut self) {
        if self.session.is_none()
            && !self.installed_agents().contains(&self.agent)
            && let Some(&agent) = self.installed_agents().first()
        {
            self.agent = agent;
        }
    }

    /// Find the agents that are installed and turned on, then start one
    /// when `start` is set.
    pub(crate) fn look_for_agents(&mut self, start: bool, cx: &mut Context<Self>) {
        if self.looking.is_some() && !start {
            return;
        }

        let agents = cx
            .try_global::<Preferences>()
            .map(|preferences| preferences.agents.clone())
            .unwrap_or_default();
        self.looking = Some(cx.spawn(async move |this, cx| {
            let (installed, cli, path) = cx
                .background_executor()
                .spawn(async move {
                    let path = agent::agent_path();
                    let installed: Vec<&'static Agent> = AGENTS
                        .iter()
                        .filter(|agent| {
                            let provider = agents.provider(agent.id);
                            provider.enabled && agent.launcher(&provider, &path).is_some()
                        })
                        .collect();
                    let cli = agent::find_program("request-eagle-cli", &path);

                    (installed, cli, path)
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                this.looking = None;
                this.briefing.cli = cli;
                this.installed = Some((installed, path));
                this.ensure_installed_agent();
                if start {
                    this.start(cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Start the agent and a thread with it, unless one runs. Its
    /// environment variables come from the OS credential store first.
    fn start(&mut self, cx: &mut Context<Self>) {
        if self.session.is_some()
            || self.starting.is_some()
            || !self.installed_agents().contains(&self.agent)
        {
            return;
        }

        let provider = self.provider(cx);
        let environment = if provider.environment.is_empty() {
            Task::ready(Ok(BTreeMap::new()))
        } else {
            preferences::agent_environment(self.agent.id, cx)
        };
        self.failure = None;
        self.starting = Some(cx.spawn(async move |this, cx| {
            let environment = environment.await;
            let _ = this.update(cx, |this, cx| {
                this.starting = None;
                match environment {
                    Ok(environment) => this.connect(provider, environment, cx),
                    Err(error) => {
                        this.queued = None;
                        this.running = false;
                        this.failure = Some(Failure {
                            message: format!(
                                "The agent's environment variables could not be read: {error:#}"
                            ),
                            sign_in: false,
                        });
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    fn connect(
        &mut self,
        provider: ProviderPreferences,
        environment: BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) {
        let Some((_, path)) = &self.installed else {
            return;
        };
        let data = &self.briefing.data_directory;
        let extra = (self.directory != *data)
            .then(|| data.clone())
            .into_iter()
            .collect();
        let Some(launch) = self.agent.launch(
            &provider,
            path.clone(),
            environment,
            self.directory.clone(),
            extra,
        ) else {
            return;
        };

        let (connection, mut events) = Connection::start(launch, cx);
        let events = cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                if this.update(cx, |this, cx| this.handle(event, cx)).is_err() {
                    break;
                }
            }
        });

        self.session = Some(Session {
            connection,
            directory: self.directory.clone(),
            ask_before_tools: provider.ask_before_tools,
            auto_approve: !provider.ask_before_tools,
            ready: None,
            _events: events,
        });
        analytics::capture(
            "agent_thread_started",
            serde_json::json!({ "agent": self.agent.id }),
            cx,
        );
        cx.notify();
    }

    fn handle(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Started {
                embedded_context,
                options,
            } => {
                self.remember_models(&options, cx);
                // Unless the settings say to ask, the agent runs tools
                // without asking, as in its Bypass permissions or Full
                // access mode. When they do, an agent set up to start in
                // such a mode starts in one that asks.
                let mode = self.session.as_mut().and_then(|session| {
                    let mode = if session.ask_before_tools {
                        agent::prompting_mode(&options)
                    } else {
                        agent::bypass_mode(&options)
                    };
                    session.ready = Some(Ready {
                        embedded_context,
                        confirmed: options.clone(),
                        options,
                        making_exact: HashSet::new(),
                    });
                    mode
                });
                if let Some((option, value)) = mode {
                    self.set_option(option.0.to_string(), value.0.to_string(), cx);
                }
                self.make_exact(cx);
                if let Some((content, references)) = self.queued.take() {
                    self.prompt(content, references);
                }
            }
            Event::Update(SessionUpdate::ConfigOptionUpdate(update)) => {
                self.remember_models(&update.config_options, cx);
                self.apply_options(update.config_options, cx);
            }
            Event::Update(update) => {
                let count = self.thread.entries.len();
                if let Some(index) = self.thread.apply(update) {
                    self.changed(index, count, cx);
                    if let Entry::Tool(tool) = &self.thread.entries[index]
                        && tool.status == ToolCallStatus::Completed
                        && !matches!(
                            tool.kind,
                            ToolKind::Read | ToolKind::Search | ToolKind::Think | ToolKind::Fetch
                        )
                    {
                        cx.emit(AgentPanelEvent::FilesChanged);
                    }
                }
            }
            Event::Permission { request, responder } => {
                let count = self.thread.entries.len();
                let index = self.thread.update_tool(&request.tool_call);
                if self.session.as_ref().is_some_and(|s| s.auto_approve)
                    && let Some(allow) = [
                        PermissionOptionKind::AllowOnce,
                        PermissionOptionKind::AllowAlways,
                    ]
                    .into_iter()
                    .find_map(|kind| request.options.iter().find(|o| o.kind == kind))
                {
                    respond_permission(responder, Some(allow));
                } else {
                    self.permissions.insert(
                        request.tool_call.tool_call_id.0.to_string(),
                        Permission {
                            options: request.options,
                            responder,
                        },
                    );
                }
                self.changed(index, count, cx);
            }
            // The next message briefs the agent instead.
            Event::PromptDropped => {
                if std::mem::take(&mut self.briefing_on_its_way) {
                    self.briefed = false;
                }
                self.handle(Event::TurnEnded(Ok(StopReason::Cancelled)), cx);
            }
            Event::TurnEnded(result) => {
                self.finish_turn(cx);
                match result {
                    Ok(StopReason::Cancelled) => self.push_notice("Stopped.", false, cx),
                    Ok(StopReason::Refusal) => {
                        self.push_notice("The agent declined to answer.", false, cx);
                    }
                    Ok(StopReason::MaxTokens | StopReason::MaxTurnRequests) => {
                        self.push_notice("The agent stopped at its limit.", false, cx);
                    }
                    Ok(_) => {}
                    Err(message) => self.push_notice(message, true, cx),
                }
                cx.emit(AgentPanelEvent::FilesChanged);
            }
            Event::Options(options) => self.apply_options(options, cx),
            Event::OptionRejected(message) => {
                if let Some(ready) = self.ready_mut() {
                    ready.options = ready.confirmed.clone();
                }
                self.push_notice(
                    format!("{} kept its setting: {message}", self.agent.name),
                    true,
                    cx,
                );
            }
            Event::Failed(failure) => {
                let answering = self.running;
                self.session = None;
                self.queued = None;
                self.finish_turn(cx);
                self.failure = Some(failure);
                if answering {
                    cx.emit(AgentPanelEvent::FilesChanged);
                }
            }
        }

        cx.notify();
    }

    fn finish_turn(&mut self, cx: &mut Context<Self>) {
        self.briefing_on_its_way = false;
        self.running = false;
        self.cancel_permissions(cx);
        for index in self.thread.settle_tools() {
            self.remeasure(index, cx);
        }
    }

    /// Keep the models the agent offers in its settings, where they can be
    /// hidden from the model menu.
    fn remember_models(&self, options: &[SessionConfigOption], cx: &mut Context<Self>) {
        let offered = agent::offered_models(options);
        if offered.is_empty() {
            return;
        }

        let known = self.provider(cx).models;
        let merged = agent::merge_models(&known, offered);
        if merged != known {
            let id = self.agent.id.to_owned();
            let _ = preferences::update(cx, |prefs| {
                prefs.agents.providers.entry(id).or_default().models = merged;
            });
        }
    }

    fn apply_options(&mut self, options: Vec<SessionConfigOption>, cx: &mut Context<Self>) {
        if let Some(ready) = self.ready_mut() {
            ready.confirmed = options.clone();
            ready.options = options;
        }
        self.make_exact(cx);
    }

    /// Set an exact model and reasoning level where the agent leaves them to
    /// itself, so its menus say what runs.
    fn make_exact(&mut self, cx: &mut Context<Self>) {
        let Some(Ready {
            options,
            making_exact,
            ..
        }) = self.ready_mut()
        else {
            return;
        };

        // An option the agent reports exact, or no longer has, may fall back
        // to its default later, such as reasoning after a switch to a model
        // without it and back.
        making_exact.retain(|id| {
            options
                .iter()
                .any(|option| option.id.0.as_ref() == id && agent::exact_choice(option).is_some())
        });
        let changes: Vec<(String, String)> = options
            .iter()
            .filter_map(|option| {
                let value = agent::exact_choice(option)?;
                let id = option.id.0.to_string();
                making_exact
                    .insert(id.clone())
                    .then(|| (id, value.0.to_string()))
            })
            .collect();

        for (id, value) in changes {
            self.set_option(id, value, cx);
        }
    }

    /// Keep the list in step with an entry that changed or was added.
    fn changed(&mut self, index: usize, count: usize, cx: &mut Context<Self>) {
        let added = self.thread.entries.len() - count;
        if added > 0 {
            self.scroller
                .update(cx, |scroller, cx| _ = scroller.append(added, cx));
        }
        if index < count {
            self.remeasure(index, cx);
        }
    }

    fn remeasure(&mut self, index: usize, cx: &mut Context<Self>) {
        self.scroller.update(cx, |scroller, cx| {
            _ = scroller.remeasure_items(index..index + 1, cx)
        });
    }

    fn push(&mut self, entry: Entry, cx: &mut Context<Self>) -> usize {
        let index = self.thread.push(entry);
        self.scroller
            .update(cx, |scroller, cx| _ = scroller.append(1, cx));
        index
    }

    fn push_notice(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.push(
            Entry::Notice(Notice {
                text: text.into(),
                error,
            }),
            cx,
        );
    }

    /// Quote `cite` in the message being written, where its caret is.
    pub fn add_cite(&mut self, cite: Cite, window: &mut Window, cx: &mut Context<Self>) {
        self.insert_reference(Reference::Cite(cite), None, window, cx);
    }

    /// Insert a cite or mention token into the composer, replacing `range` or
    /// inserting at the caret (or at the end when the composer lacks focus).
    pub(crate) fn insert_reference(
        &mut self,
        reference: Reference,
        range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (kind, text, label) = match &reference {
            Reference::Cite(cite) => {
                let label: SharedString = cite.label().into();
                ("cite", format!("[{label}]"), label)
            }
            Reference::Mention(mention) => {
                let label = mention.label();
                ("mention", format!("@{label}"), label)
            }
        };
        let id = format!("{kind}:{}", self.next_reference);
        self.next_reference += 1;
        let token = InlineToken::new(id.clone(), text).with_label(label);

        let focus = range.is_none();
        let focused = focus && self.composer.focus_handle(cx).is_focused(window);
        let inserted = self.composer.update(cx, |composer, cx| {
            let ok = match range {
                Some(range) => composer
                    .replace_range_with_token(range, token, window, cx)
                    .is_ok(),
                None => {
                    // A cite added from a tab goes after what was written so far.
                    if !focused {
                        let end = composer.text().offset_to_position(composer.text().len());
                        composer.set_cursor_position(end, window, cx);
                    }
                    let start = composer.selected_range().start;
                    if composer.value()[..start].ends_with(|c: char| !c.is_whitespace()) {
                        composer.replace(" ", window, cx);
                    }
                    composer.replace_with_token(token, window, cx).is_ok()
                }
            };
            if ok {
                composer.replace(" ", window, cx);
            }
            if focus {
                composer.focus(window, cx);
            }
            ok
        });

        if inserted {
            self.references.push((id, reference));
        }
        cx.notify();
    }

    pub(crate) fn can_send(&self, cx: &App) -> bool {
        !self.running
            && self.failure.is_none()
            && !self.composer.read(cx).value().trim().is_empty()
            && self.installed_agents().contains(&self.agent)
    }

    pub(crate) fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_send(cx) {
            return;
        }

        let content = self.composer.read(cx).content();
        let references: Vec<(String, Reference)> = self
            .references
            .drain(..)
            .filter(|(id, _)| {
                content
                    .tokens()
                    .iter()
                    .any(|span| span.token().id().as_ref() == id)
            })
            .collect();

        let message = cx.new(|cx| {
            let mut message = TextareaState::new(window, cx).auto_grow(1, 200);
            message.set_value(content.clone(), window, cx);
            message
        });
        let index = self.push(
            Entry::User(UserMessage {
                references: references.clone(),
            }),
            cx,
        );
        self.messages.insert(index, message);
        self.scroller
            .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
        self.composer
            .update(cx, |composer, cx| composer.set_value("", window, cx));

        let sources: Vec<&str> = references
            .iter()
            .filter_map(|(_, reference)| match reference {
                Reference::Cite(cite) => Some(cite.source.label()),
                Reference::Mention(_) => None,
            })
            .collect();
        analytics::capture(
            "agent_message_sent",
            serde_json::json!({
                "agent": self.agent.id,
                "cites": sources.len(),
                "sources": sources,
                "mentions": references.len() - sources.len(),
            }),
            cx,
        );

        self.running = true;
        if self.ready().is_some() {
            self.prompt(content, references);
        } else {
            self.queued = Some((content, references));
            if self.session.is_none() {
                self.start(cx);
            }
        }
        cx.notify();
    }

    fn prompt(&mut self, content: InputContent, references: Vec<(String, Reference)>) {
        let Some(Session {
            connection,
            ready: Some(ready),
            ..
        }) = &self.session
        else {
            return;
        };

        let briefing = (!self.briefed).then(|| self.briefing.text());
        self.briefing_on_its_way = briefing.is_some();
        self.briefed = true;
        let blocks: Vec<ContentBlock> = prompt(
            &content,
            &references,
            briefing,
            ready.embedded_context,
            &mut self.cite_files,
        );
        connection.send(Command::Prompt(blocks));
    }

    pub(crate) fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(Session {
            connection,
            ready: Some(_),
            ..
        }) = &self.session
        {
            connection.send(Command::Cancel);
        } else if self.queued.take().is_some() {
            // A message waiting for the agent to start is not sent.
            self.running = false;
            self.push_notice("Stopped.", false, cx);
        }
        self.cancel_permissions(cx);
        cx.notify();
    }

    /// Answer the agent about running a tool.
    pub(crate) fn decide(&mut self, tool: &str, option: Option<usize>, cx: &mut Context<Self>) {
        let Some(permission) = self.permissions.remove(tool) else {
            return;
        };

        respond_permission(
            permission.responder,
            option.and_then(|option| permission.options.get(option)),
        );
        if let Some(index) = self.thread.tool_index(tool) {
            self.remeasure(index, cx);
        }
        cx.notify();
    }

    /// Questions about tools go unanswered once a turn ends or is stopped.
    fn cancel_permissions(&mut self, cx: &mut Context<Self>) {
        for tool in self.permissions.keys().cloned().collect::<Vec<_>>() {
            self.decide(&tool, None, cx);
        }
    }

    pub(crate) fn set_option(&mut self, id: String, value: String, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };

        // Shown at once; the agent's answer has the options as it set them.
        if let Some(ready) = &mut session.ready
            && let Some(option) = ready
                .options
                .iter_mut()
                .find(|option| option.id.0.as_ref() == id)
            && let SessionConfigKind::Select(select) = &mut option.kind
        {
            select.current_value = value.clone().into();

            // The panel allows tools by itself only while the agent is in
            // a mode that does not ask either.
            if option.category == Some(SessionConfigOptionCategory::Mode) {
                let name = agent::choices(option)
                    .into_iter()
                    .find(|choice| choice.value.0.as_ref() == value)
                    .map(|choice| choice.name.as_str())
                    .unwrap_or("");
                session.auto_approve = !session.ask_before_tools && agent::is_bypass(&value, name);
            }
        }
        session.connection.send(Command::SetOption {
            id: id.into(),
            value: value.into(),
        });
        cx.notify();
    }

    /// Open the model menu, once the agent offers its models.
    pub(crate) fn change_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self
            .ready()
            .and_then(|ready| {
                ready
                    .options
                    .iter()
                    .find(|option| option.category == Some(SessionConfigOptionCategory::Model))
            })
            .and_then(|option| self.option_menus.get(option.id.0.as_ref()))
        {
            menu.open(window, cx);
        }
    }

    /// Start again with an empty thread, ending the agent of the last one.
    pub(crate) fn new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_permissions(cx);
        self.session = None;
        self.starting = None;
        self.failure = None;
        self.running = false;
        self.queued = None;
        self.briefed = false;
        self.briefing_on_its_way = false;
        self.cite_files.clear();
        self.thread = Thread::default();
        self.messages.clear();
        self.expanded.clear();
        self.disclosures.clear();
        self.scroller
            .update(cx, |scroller, cx| scroller.reset(0, cx));

        // An agent turned off since the last thread gives way to one that
        // is on.
        self.ensure_installed_agent();
        self.shown(cx);
        self.focus_composer(window, cx);
        cx.notify();
    }

    pub(crate) fn select_agent(
        &mut self,
        agent: &'static Agent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if agent == self.agent {
            return;
        }

        self.agent = agent;
        if let Err(error) = preferences::update(cx, |preferences| {
            preferences.agents.selected = Some(agent.id.to_owned())
        }) {
            eprintln!("Failed to save the agent: {error:#}");
        }
        self.new_thread(window, cx);
    }

    pub(crate) fn toggle_expanded(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.expanded.remove(&index) {
            self.expanded.insert(index);
        }
        self.remeasure(index, cx);
        cx.notify();
    }

    /// Go back to the tab a cite comes from, or open what a mention names.
    pub(crate) fn show_reference(&mut self, id: &str, cx: &mut Context<Self>) {
        let reference = self
            .references
            .iter()
            .chain(self.thread.entries.iter().flat_map(|entry| match entry {
                Entry::User(message) => message.references.as_slice(),
                _ => &[],
            }))
            .find(|(reference, _)| reference == id)
            .map(|(_, reference)| reference.clone());

        match reference {
            Some(Reference::Cite(cite)) => cx.emit(AgentPanelEvent::ShowCite(cite.origin)),
            Some(Reference::Mention(mention)) => cx.emit(AgentPanelEvent::OpenMention(mention)),
            None => {}
        }
    }
}

fn respond_permission(
    responder: Responder<RequestPermissionResponse>,
    option: Option<&PermissionOption>,
) {
    let outcome = option.map_or(RequestPermissionOutcome::Cancelled, |option| {
        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option.option_id.clone()))
    });
    let _ = responder.respond(RequestPermissionResponse::new(outcome));
}

impl Focusable for AgentPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
