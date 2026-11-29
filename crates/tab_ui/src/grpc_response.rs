use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use gpui_kit::base::Tabs;
use gpui_kit::component::{
    button::*,
    input::{EditorState, Input, InputEvent, InputState},
    *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};
use request::{
    GrpcError, GrpcEvent, GrpcFailure, GrpcStatus, MethodKind, ScriptPhase, ScriptReport,
};

use crate::actions::SendRequest;
use crate::cite::{CiteSource, Quote, quote_editor};
use crate::response_view::{ShowScriptLine, script_results};
use crate::timeline::{ExpandableTimeline, TimelineDetail, TimelineRow, detail_box, timeline_row};
use crate::ui;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Response,
    Metadata,
    Trailers,
    Tests,
    Console,
}

enum CallState {
    Idle,
    /// Preparing the call, such as loading the service definition, with a
    /// title saying what for.
    Waiting(SharedString),
    Running,
    Finished {
        status: GrpcStatus,
        elapsed: Duration,
    },
    /// The call could not start, or ended without a status.
    Failed(SharedString),
    /// Its Before invoke script skipped the call, for this reason.
    Skipped(SharedString),
    Cancelled,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    Sent,
    Received,
    Info,
    Completed,
    Error,
}

/// One row of the message stream.
struct Entry {
    kind: EntryKind,
    at: SystemTime,
    /// A single line: compact JSON or an event description.
    summary: SharedString,
    /// Indented JSON or error details, shown when the row is expanded.
    detail: Option<SharedString>,
}

impl Entry {
    fn note(kind: EntryKind, summary: impl Into<SharedString>) -> Self {
        Self {
            kind,
            at: SystemTime::now(),
            summary: summary.into(),
            detail: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Sent,
    Received,
}

impl Filter {
    fn label(self) -> &'static str {
        match self {
            Self::All => "All Messages",
            Self::Sent => "Sent Messages",
            Self::Received => "Received Messages",
        }
    }
}

/// A virtualized key-value table's rows paired with its list state.
struct Pairs {
    rows: Arc<[(SharedString, SharedString)]>,
    list: ListState,
}

impl Pairs {
    fn new() -> Self {
        Self {
            rows: Arc::default(),
            list: ListState::new(0, ListAlignment::Top, px(0.)),
        }
    }

    fn clear(&mut self) {
        self.set(Vec::new());
    }

    fn set(&mut self, pairs: Vec<(String, String)>) {
        self.rows = pairs
            .into_iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
        self.list.reset(self.rows.len());
    }

    fn render(
        &self,
        id: &'static str,
        row_prefix: &'static str,
        empty: &'static str,
        cx: &App,
    ) -> AnyElement {
        ui::pairs_table(
            ui::PairsTable {
                id,
                row_prefix,
                key_header: "Key",
                empty,
            },
            self.rows.clone(),
            self.list.clone(),
            cx,
        )
    }
}

/// The result of a gRPC call: the response message for unary methods and a
/// message stream for streaming methods, with metadata and trailers.
pub(crate) struct GrpcResponse {
    state: CallState,
    kind: Option<MethodKind>,
    server: SharedString,
    section: Section,
    metadata: Pairs,
    trailers: Pairs,
    /// In the order the scripts ran.
    pub(crate) scripts: Vec<ScriptReport>,
    /// The unary response message.
    body: Option<Entity<EditorState>>,
    timeline: ExpandableTimeline<Entry>,
    /// Entries before this index were cleared from view and can be restored.
    hidden: usize,
    filter: Filter,
    search: Option<Entity<InputState>>,
    /// The lowercase search text.
    query: String,
    show_script_line: Option<ShowScriptLine>,
    _subscriptions: Vec<Subscription>,
}

impl GrpcResponse {
    pub(crate) fn new(_: &mut Context<Self>) -> Self {
        Self {
            state: CallState::Idle,
            kind: None,
            server: SharedString::default(),
            section: Section::Response,
            metadata: Pairs::new(),
            trailers: Pairs::new(),
            scripts: Vec::new(),
            body: None,
            timeline: ExpandableTimeline::new(),
            hidden: 0,
            filter: Filter::All,
            search: None,
            query: String::new(),
            show_script_line: None,
            _subscriptions: Vec::new(),
        }
    }

    /// Link script errors to their line in the tab's script editor.
    pub(crate) fn on_show_script_line(
        mut self,
        show_line: impl Fn(ScriptPhase, usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.show_script_line = Some(Rc::new(show_line));
        self
    }

    /// The selection in a unary call's response message, or the whole
    /// message, while it has focus.
    pub(crate) fn quote(&self, window: &Window, cx: &App) -> Option<Quote> {
        quote_editor(
            self.body.as_ref(),
            None,
            CiteSource::ResponseBody,
            Some("json"),
            window,
            cx,
        )
    }

    /// How the call ended, such as `16 UNAUTHENTICATED`.
    pub(crate) fn final_status(&self) -> Option<String> {
        match &self.state {
            CallState::Finished { status, .. } => {
                Some(format!("{} {}", status.code, status.name()))
            }
            _ => None,
        }
    }

    fn reset(&mut self) {
        self.metadata.clear();
        self.trailers.clear();
        self.scripts.clear();
        self.body = None;
        self.timeline.clear();
        self.hidden = 0;
        self.section = Section::Response;
    }

    /// Preparing the call before it starts, as `title` says.
    pub(crate) fn wait(&mut self, title: SharedString, cx: &mut Context<Self>) {
        self.reset();
        self.state = CallState::Waiting(title);
        cx.notify();
    }

    pub(crate) fn start(
        &mut self,
        kind: MethodKind,
        server: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reset();
        self.kind = Some(kind);
        self.server = server;
        self.state = CallState::Running;
        self.push_note(EntryKind::Info, format!("Sent request to {}", self.server));

        if self.search.is_none() {
            let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
            self._subscriptions.push(cx.subscribe(
                &search,
                |this, search, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.query = search.read(cx).value().to_lowercase();
                        this.refresh_list();
                        cx.notify();
                    }
                },
            ));
            self.search = Some(search);
        }

        cx.notify();
    }

    /// A call that could not start, such as an invalid message.
    pub(crate) fn fail(&mut self, message: SharedString, cx: &mut Context<Self>) {
        self.reset();
        self.state = CallState::Failed(message);
        cx.notify();
    }

    /// A call that did not start. Its Before invoke script may have failed or
    /// skipped it, and its results show.
    pub(crate) fn fail_invoke(&mut self, failure: GrpcFailure, cx: &mut Context<Self>) {
        self.reset();

        self.state = match failure.error {
            GrpcError::Skipped { reason } => CallState::Skipped(reason.into()),
            GrpcError::Script { message } => CallState::Failed(message.into()),
            error => CallState::Failed(error.to_string().into()),
        };
        self.scripts = failure.scripts;

        self.show_failures();
        cx.notify();
    }

    /// Like an HTTP response, show the tests when a script or test failed.
    fn show_failures(&mut self) {
        if self.scripts.iter().any(|report| {
            report.error.is_some() || report.tests.iter().any(|test| test.error.is_some())
        }) {
            self.section = Section::Tests;
        }
    }

    /// A started call ends its stream with the cancellation. A call still
    /// being prepared leaves the response empty.
    pub(crate) fn cancel(&mut self, cx: &mut Context<Self>) {
        if matches!(self.state, CallState::Running) {
            self.push_note(EntryKind::Error, "Operation cancelled");
            self.state = CallState::Cancelled;
        } else {
            self.reset();
            self.state = CallState::Idle;
        }

        cx.notify();
    }

    pub(crate) fn receive(
        &mut self,
        events: Vec<GrpcEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for event in events {
            match event {
                GrpcEvent::Metadata(metadata) => {
                    self.metadata.set(metadata);
                    self.push_note(
                        EntryKind::Info,
                        format!("Received response from {}", self.server),
                    );
                }
                GrpcEvent::Sent(message) => {
                    // Unary calls show only their response.
                    if self.kind != Some(MethodKind::Unary) {
                        self.push(message_entry(EntryKind::Sent, message));
                    }
                }
                GrpcEvent::Received(message) => {
                    if self.kind == Some(MethodKind::Unary) {
                        let text = message.json.clone();
                        self.body = Some(cx.new(|cx| {
                            EditorState::new(window, cx)
                                .language("json")
                                .line_number(true)
                                .soft_wrap(true)
                                .searchable(true)
                                .replaceable(false)
                                .default_value(text)
                        }));
                    }

                    self.push(message_entry(EntryKind::Received, message));
                }
                GrpcEvent::Finished {
                    status,
                    trailers,
                    elapsed,
                } => {
                    self.trailers.set(trailers);
                    let (kind, summary): (_, SharedString) = if status.is_ok() {
                        (EntryKind::Completed, "Call completed".into())
                    } else {
                        (EntryKind::Error, status.to_string().into())
                    };
                    self.push_note(kind, summary);
                    self.state = CallState::Finished { status, elapsed };
                    self.show_failures();
                }
                GrpcEvent::Failed(error) => {
                    let message: SharedString = error.to_string().into();
                    self.push_note(EntryKind::Error, message.clone());
                    self.state = CallState::Failed(message);
                    self.show_failures();
                }
                GrpcEvent::Script(report) => self.scripts.push(report),
            }
        }

        cx.notify();
    }

    fn push_note(&mut self, kind: EntryKind, summary: impl Into<SharedString>) {
        self.push(Entry::note(kind, summary));
    }

    fn push(&mut self, entry: Entry) {
        let (hidden, filter, query) = (self.hidden, self.filter, self.query.as_str());
        self.timeline.push(entry, |index, entry| {
            shows_entry(index, entry, hidden, filter, query)
        });
    }

    /// Apply a changed filter, search or cleared history.
    fn refresh_list(&mut self) {
        let (hidden, filter, query) = (self.hidden, self.filter, self.query.as_str());
        self.timeline
            .refresh(|index, entry| shows_entry(index, entry, hidden, filter, query));
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let response_label = if self.kind == Some(MethodKind::Unary) {
            "Response"
        } else {
            "Responses"
        };

        h_flex()
            .flex_none()
            .min_w_0()
            .min_h_11()
            .gap_3()
            .flex_wrap()
            .child(
                Tabs::new("grpc-response-sections")
                    .flex()
                    .flex_row()
                    .flex_none()
                    .gap_1()
                    .children(
                        [
                            (Section::Response, response_label, 0),
                            (Section::Metadata, "Metadata", self.metadata.rows.len()),
                            (Section::Trailers, "Trailers", self.trailers.rows.len()),
                            (
                                Section::Tests,
                                "Tests",
                                self.scripts.iter().map(|report| report.tests.len()).sum(),
                            ),
                            (
                                Section::Console,
                                "Console",
                                self.scripts.iter().map(|report| report.logs.len()).sum(),
                            ),
                        ]
                        .into_iter()
                        .map(|(section, label, count)| {
                            let selected = self.section == section;

                            ui::section_tab(label, selected, cx)
                                .debug_selector(move || format!("grpc-response-section-{label}"))
                                .when(count > 0, |tab| {
                                    tab.child(ui::section_count(count, selected, cx))
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.section = section;
                                    cx.notify();
                                }))
                        }),
                    ),
            )
            .child(div().flex_1())
            .child(self.status(cx))
    }

    /// `Status code: 0 OK • 12 ms`, or a Streaming badge while a stream is open.
    fn status(&self, cx: &App) -> AnyElement {
        match &self.state {
            CallState::Running if self.kind != Some(MethodKind::Unary) => {
                ui::status_badge("STREAMING", cx.theme().info, cx)
                    .debug_selector(|| "grpc-streaming".into())
                    .into_any_element()
            }
            CallState::Finished { status, elapsed } => status_code(
                format!("{} {}", status.code, status.name()),
                status.is_ok(),
                Some(*elapsed),
                cx,
            ),
            CallState::Cancelled => status_code("1 CANCELLED".into(), false, None, cx),
            _ => div().into_any_element(),
        }
    }

    fn empty_state(&self, window: &Window, cx: &App) -> AnyElement {
        let tagged = |selector: &'static str, text: SharedString| {
            Some(
                div()
                    .debug_selector(move || selector.into())
                    .child(text)
                    .into_any_element(),
            )
        };
        let (media, title, description): (AnyElement, SharedString, Option<AnyElement>) =
            match &self.state {
                CallState::Waiting(_) | CallState::Running => (
                    ui::spinning_loader("grpc-response-loading").into_any_element(),
                    match &self.state {
                        CallState::Waiting(title) => title.clone(),
                        _ => "Waiting for the response…".into(),
                    },
                    None,
                ),
                CallState::Failed(message) => (
                    Icon::new(IconName::TriangleAlert)
                        .text_color(cx.theme().danger)
                        .into_any_element(),
                    "Call failed".into(),
                    tagged("grpc-error", message.clone()),
                ),
                CallState::Finished { status, .. } if !status.is_ok() => (
                    Icon::new(IconName::TriangleAlert)
                        .text_color(cx.theme().danger)
                        .into_any_element(),
                    format!("{} {}", status.code, status.name()).into(),
                    tagged("grpc-error", status_description(status).into()),
                ),
                CallState::Skipped(reason) => (
                    Icon::new(IconName::CircleX).into_any_element(),
                    "Call skipped".into(),
                    tagged("grpc-skipped", reason.clone()),
                ),
                CallState::Cancelled => (
                    Icon::new(IconName::CircleX)
                        .text_color(cx.theme().danger)
                        .into_any_element(),
                    "Operation cancelled".into(),
                    None,
                ),
                CallState::Finished { .. } => (
                    Icon::new(IconName::Inbox).into_any_element(),
                    "The server sent no message".into(),
                    None,
                ),
                CallState::Idle => (
                    Icon::default()
                        .path("icons/send-horizontal.svg")
                        .into_any_element(),
                    "Invoke a method to see the response".into(),
                    ui::shortcut_description(&SendRequest, "to invoke", window),
                ),
            };

        ui::empty_state(media, title, description)
            .debug_selector(|| "grpc-response-empty".into())
            .into_any_element()
    }

    /// Sent and received messages and call events, newest first, with
    /// search, a direction filter and Clear Messages.
    fn stream(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();

        v_flex()
            .debug_selector(|| "grpc-stream".into())
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(self.stream_toolbar(cx))
            .when(self.hidden > 0, |stream| {
                stream.child(
                    h_flex()
                        .debug_selector(|| "grpc-hidden-messages".into())
                        .flex_none()
                        .h_8()
                        .px_2()
                        .gap_2()
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .text_color(cx.theme().muted_foreground)
                        .child(Icon::new(IconName::EyeOff))
                        .child(div().flex_1().child(format!(
                            "{} {} hidden",
                            self.hidden,
                            if self.hidden == 1 {
                                "message"
                            } else {
                                "messages"
                            }
                        )))
                        .child(
                            Button::new("grpc-restore-messages")
                                .debug_selector(|| "grpc-restore-messages".into())
                                .ghost()
                                .xsmall()
                                .label("Restore")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.hidden = 0;
                                    this.refresh_list();
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(
                list(self.timeline.list.clone(), move |position, _, cx| {
                    // Rows are built as they scroll into view.
                    let Some(entity) = view.upgrade() else {
                        return div().into_any_element();
                    };
                    let this = entity.read(cx);
                    let Some(index) = this.timeline.entry_at(position) else {
                        return div().into_any_element();
                    };
                    let entry = &this.timeline.entries[index];
                    let expanded = this.timeline.expanded.contains_key(&index);
                    let (icon, icon_color) = match entry.kind {
                        EntryKind::Sent => (Icon::new(IconName::ArrowUp), cx.theme().warning),
                        EntryKind::Received => (Icon::new(IconName::ArrowDown), cx.theme().info),
                        EntryKind::Info => (Icon::new(IconName::Info), cx.theme().muted_foreground),
                        EntryKind::Completed => {
                            (Icon::new(IconName::CircleCheck), cx.theme().success)
                        }
                        EntryKind::Error => (
                            Icon::default().path("icons/circle-alert.svg"),
                            cx.theme().danger,
                        ),
                    };
                    let detail =
                        entry
                            .detail
                            .clone()
                            .filter(|_| expanded)
                            .map(|text| TimelineDetail {
                                body: detail_box(
                                    ("grpc-stream-detail", index),
                                    format!("grpc-stream-detail-{position}"),
                                    text.clone(),
                                    cx,
                                )
                                .into_any_element(),
                                copy_id: ("grpc-copy-message", index),
                                copy_label: "Copy message",
                                copy_text: text,
                            });
                    let toggle = view.clone();

                    timeline_row(
                        TimelineRow {
                            index,
                            position,
                            row_prefix: "grpc-stream-row",
                            summary_id: "grpc-stream-summary",
                            summary_selector: format!("grpc-stream-summary-{position}"),
                            icon,
                            icon_color,
                            badge: None,
                            summary: entry.summary.clone(),
                            mono: matches!(entry.kind, EntryKind::Sent | EntryKind::Received),
                            error: false,
                            time: time_label(entry.at).into(),
                            expandable: entry.detail.is_some(),
                            expanded,
                        },
                        move |_, _, cx| {
                            let _ = toggle.update(cx, |this, cx| {
                                this.timeline.toggle(index);
                                cx.notify();
                            });
                        },
                        detail,
                        cx,
                    )
                })
                .flex_1()
                .min_h_0(),
            )
            .into_any_element()
    }

    fn stream_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity().downgrade();
        let filter = self.filter;

        h_flex()
            .flex_none()
            .gap_2()
            .when_some(self.search.clone(), |toolbar, search| {
                toolbar.child(
                    div()
                        .debug_selector(|| "grpc-stream-search".into())
                        .w(rems(14.))
                        .child(Input::new(&search).small().aria_label("Search messages")),
                )
            })
            .child(ui::choice_menu(
                ui::dropdown_button("grpc-stream-filter", filter.label())
                    .debug_selector(|| "grpc-stream-filter".into()),
                vec![
                    (Filter::Sent, Filter::Sent.label().into()),
                    (Filter::Received, Filter::Received.label().into()),
                    (Filter::All, Filter::All.label().into()),
                ],
                Some(filter),
                move |option, _, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.filter = option;
                        this.refresh_list();
                        cx.notify();
                    });
                },
            ))
            .child(
                Button::new("grpc-clear-messages")
                    .debug_selector(|| "grpc-clear-messages".into())
                    .ghost()
                    .small()
                    .icon(Icon::default().path("icons/trash.svg"))
                    .label("Clear Messages")
                    .disabled(self.timeline.entries.len() == self.hidden)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hidden = this.timeline.entries.len();
                        this.timeline.expanded.clear();
                        this.refresh_list();
                        cx.notify();
                    })),
            )
    }
}

impl Render for GrpcResponse {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let started = !matches!(
            self.state,
            CallState::Idle | CallState::Waiting(_) | CallState::Failed(_) | CallState::Skipped(_)
        ) || !self.timeline.entries.is_empty();
        let unary = self.kind == Some(MethodKind::Unary);
        let has_results = started || !self.scripts.is_empty();

        let content = match self.section {
            Section::Tests | Section::Console if has_results => script_results(
                &self.scripts,
                self.section == Section::Console,
                "invoke the method",
                self.show_script_line.as_ref(),
                cx,
            ),
            _ if !started => self.empty_state(window, cx),
            Section::Metadata => {
                self.metadata
                    .render("grpc-response-metadata", "grpc-metadata", "No metadata", cx)
            }
            Section::Trailers => {
                self.trailers
                    .render("grpc-response-trailers", "grpc-trailers", "No trailers", cx)
            }
            Section::Response if unary => match &self.body {
                Some(body) => div()
                    .debug_selector(|| "grpc-response-body".into())
                    .flex_1()
                    .min_h_0()
                    .child(
                        ui::code_editor(body, cx)
                            .readonly(true)
                            .aria_label("Response message"),
                    )
                    .into_any_element(),
                None => self.empty_state(window, cx),
            },
            _ => self.stream(cx),
        };

        v_flex()
            .debug_selector(|| "grpc-response".into())
            .key_context("Response")
            .size_full()
            .min_h_0()
            .min_w_0()
            .pt_2()
            .gap_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .on_mouse_move(ui::repaint_on_drag(cx))
            .when(has_results, |view| view.child(self.toolbar(cx)))
            .child(content)
    }
}

/// Whether the stream shows `entry` with the current clear watermark, filter and search.
fn shows_entry(index: usize, entry: &Entry, hidden: usize, filter: Filter, query: &str) -> bool {
    index >= hidden
        && match filter {
            Filter::All => true,
            Filter::Sent => entry.kind == EntryKind::Sent,
            Filter::Received => entry.kind == EntryKind::Received,
        }
        && (query.is_empty() || entry.summary.to_lowercase().contains(query))
}

/// `Status code: 0 OK • 12 ms`, as Postman shows it.
fn status_code(text: String, ok: bool, elapsed: Option<Duration>, cx: &App) -> AnyElement {
    let color = if ok {
        cx.theme().success
    } else {
        cx.theme().danger
    };

    h_flex()
        .debug_selector(|| "grpc-status".into())
        .gap_2()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child("Status code:")
        .child(ui::status_badge(text, color, cx).debug_selector(|| "grpc-status-code".into()))
        .when_some(elapsed, |row, elapsed| {
            row.child("•").child(
                div()
                    .debug_selector(|| "grpc-elapsed".into())
                    .child(format!("{} ms", elapsed.as_millis())),
            )
        })
        .into_any_element()
}

fn message_entry(kind: EntryKind, message: request::GrpcMessage) -> Entry {
    // The summary is the message on one line, like Postman's stream.
    let summary = serde_json::from_str::<serde_json::Value>(&message.json)
        .map(|value| value.to_string())
        .unwrap_or_else(|_| message.json.clone());

    Entry {
        kind,
        at: message.at,
        summary: summary.into(),
        detail: Some(message.json.into()),
    }
}

/// Local wall-clock time, as the stream shows it.
fn time_label(at: SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(at)
        .format("%H:%M:%S")
        .to_string()
}

/// The server's message, or what the status usually means.
fn status_description(status: &GrpcStatus) -> String {
    if !status.message.is_empty() {
        return status.message.clone();
    }

    match status.name() {
        "UNAVAILABLE" => {
            "The service is unavailable. Check the URL, and whether the server requires TLS."
        }
        "UNIMPLEMENTED" => "The server does not implement this method.",
        "UNAUTHENTICATED" => "The server requires credentials. Add them in Metadata.",
        "PERMISSION_DENIED" => "The credentials do not allow this call.",
        "DEADLINE_EXCEEDED" => "The call did not finish in time.",
        "INVALID_ARGUMENT" => "The server rejected the message.",
        _ => "The server ended the call with an error.",
    }
    .to_owned()
}
