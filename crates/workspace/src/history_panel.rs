use std::time::Duration;

use chrono::{DateTime, Datelike as _, Local, NaiveDate, NaiveTime};
use futures::{
    StreamExt as _,
    channel::{mpsc, oneshot},
};
use gpui_kit::component::{
    input::{Input, InputEvent, InputState},
    menu::ContextMenuExt,
    scroll::Scrollbar,
    tooltip::Tooltip,
    *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};
use request::{GrpcStatus, StatusCode, WebSocketClose};
use request_eagle_theme::method_label;
use request_history::{Change, Entry, History, Outcome, Record};
use tab_ui::{RequestEnded, RequestSent, status_color};

use crate::sidebar_ui::{
    confirm_row, empty_state, error_banner, list_nav_index, menu_item, row_box, sidebar_row,
};

/// Work on history's files, run off the UI thread.
type Job = Box<dyn FnOnce() + Send>;

pub(crate) enum HistoryPanelEvent {
    Open { entry: Entry, record: Record },
}

enum Row {
    Day(SharedString),
    /// An index into the history's entries.
    Entry(usize),
}

/// The sidebar section that lists sent requests by day, newest first.
pub(crate) struct HistoryPanel {
    history: History,
    rows: Vec<Row>,
    query: String,
    search: Entity<InputState>,
    /// The selected entry's id, which stays selected as requests arrive.
    selected: Option<String>,
    pending_clear: bool,
    error: Option<String>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// Jobs run one at a time, in order, so a request is read only after the
    /// changes made before it are saved.
    jobs: mpsc::UnboundedSender<Job>,
    _worker: Task<()>,
    /// Today and Yesterday move on at midnight.
    _midnight: Task<()>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<HistoryPanelEvent> for HistoryPanel {}

impl HistoryPanel {
    pub(crate) fn new(mut history: History, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let error = history
            .load()
            .err()
            .map(|error| format!("Could not read history: {error}"));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Filter history"));
        let search_subscription = cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.query = search.read(cx).value().trim().to_lowercase();
                this.refresh(cx);
                this.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
            }
        });

        let (jobs, mut queue) = mpsc::unbounded::<Job>();
        let worker = cx.background_executor().spawn(async move {
            while let Some(job) = queue.next().await {
                job();
            }
        });
        // Quitting waits for the changes already made to be saved.
        let quit = cx.on_app_quit(|this: &mut Self, _| {
            let saved = this.run(|| ());
            async move {
                let _ = saved.await;
            }
        });
        let midnight = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(until_midnight()).await;

                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    return;
                }
            }
        });

        let mut panel = Self {
            history,
            rows: Vec::new(),
            query: String::new(),
            search,
            selected: None,
            pending_clear: false,
            error,
            focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
            jobs,
            _worker: worker,
            _midnight: midnight,
            _subscriptions: [quit, search_subscription],
        };
        panel.refresh(cx);

        panel
    }

    /// Whether focus is in the filter or the list.
    pub(crate) fn contains_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx) || self.search.focus_handle(cx).is_focused(window)
    }

    pub(crate) fn count(&self) -> usize {
        self.history.entries().len()
    }

    pub(crate) fn record(&mut self, sent: &RequestSent, cx: &mut Context<Self>) {
        let change = self.history.add(sent.id, sent.record.clone(), sent.sent_at);
        self.save(change, cx);
        self.refresh(cx);
    }

    pub(crate) fn end(&mut self, ended: &RequestEnded, cx: &mut Context<Self>) {
        if let Some(change) = self
            .history
            .end(&ended.id.to_string(), ended.outcome.clone())
        {
            self.save(change, cx);
            cx.notify();
        }
    }

    /// Run `job` once the jobs before it are done.
    fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> oneshot::Receiver<T> {
        let (result, receiver) = oneshot::channel();
        let _ = self.jobs.unbounded_send(Box::new(move || {
            let _ = result.send(job());
        }));

        receiver
    }

    fn save(&self, change: Change, cx: &mut Context<Self>) {
        let added = change.added().map(ToOwned::to_owned);
        let saved = self.run(move || change.save());

        cx.spawn(async move |this, cx| {
            if let Ok(Err(error)) = saved.await {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(format!("Could not save history: {error}"));

                    // A request whose files were not written cannot be opened.
                    if let Some(id) = added {
                        let change = this.history.delete(&id);
                        this.save(change, cx);
                    }

                    this.refresh(cx);
                });
            }
        })
        .detach();
    }

    /// Ask to delete every entry. The section shows a confirmation first.
    pub(crate) fn request_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.count() == 0 {
            return;
        }

        self.pending_clear = true;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_clear = false;
        self.selected = None;
        self.error = None;
        let change = self.history.clear();
        self.save(change, cx);
        window.focus(&self.focus, cx);
        self.refresh(cx);
    }

    fn cancel_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_clear = false;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn delete(&mut self, id: &str, cx: &mut Context<Self>) {
        // Keep a selection in the same place, so the keyboard can delete
        // several entries in a row.
        if self.selected.as_deref() == Some(id) {
            let rows = self.entry_rows();
            let position = rows.iter().position(|&index| self.entry(index).id == id);
            self.selected = position
                .and_then(|position| {
                    rows.get(position + 1)
                        .or_else(|| rows.get(position.checked_sub(1)?))
                })
                .map(|&index| self.entry(index).id.clone());
        }

        let change = self.history.delete(id);
        self.save(change, cx);
        self.refresh(cx);
    }

    fn open(&mut self, id: &str, cx: &mut Context<Self>) {
        self.selected = Some(id.to_owned());

        cx.notify();

        let (Some(entry), Some(files)) = (
            self.history
                .entries()
                .iter()
                .find(|entry| entry.id == id)
                .cloned(),
            self.history.files(id),
        ) else {
            return;
        };
        let read = self.run(move || files.read());

        cx.spawn(async move |this, cx| {
            let Ok(result) = read.await else {
                return;
            };

            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(record) => {
                        this.error = None;
                        cx.emit(HistoryPanelEvent::Open { entry, record });
                    }
                    Err(error) => {
                        this.error = Some(format!("Could not open from history: {error}"))
                    }
                }

                cx.notify();
            });
        })
        .detach();
    }

    fn entry(&self, index: usize) -> &Entry {
        &self.history.entries()[index]
    }

    /// The entries shown, as indices into the history's entries.
    fn entry_rows(&self) -> Vec<usize> {
        self.rows
            .iter()
            .filter_map(|row| match row {
                Row::Entry(index) => Some(*index),
                Row::Day(_) => None,
            })
            .collect()
    }

    /// List the entries that match the filter under the day they were sent.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let today = Local::now().date_naive();
        let mut day = None;
        self.rows.clear();

        for (index, entry) in self.history.entries().iter().enumerate() {
            if !self.query.is_empty()
                && !entry.address.to_lowercase().contains(&self.query)
                && !entry.label.to_lowercase().contains(&self.query)
            {
                continue;
            }

            let date = DateTime::<Local>::from(entry.sent_at()).date_naive();
            if day != Some(date) {
                day = Some(date);
                self.rows.push(Row::Day(day_label(date, today).into()));
            }

            self.rows.push(Row::Entry(index));
        }

        if self
            .selected
            .as_ref()
            .is_some_and(|id| !self.history.entries().iter().any(|entry| &entry.id == id))
        {
            self.selected = None;
        }

        cx.notify();
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = Some(self.entry(index).id.clone());

        if let Some(row) = self
            .rows
            .iter()
            .position(|row| matches!(row, Row::Entry(entry) if *entry == index))
        {
            // Show the day above the first entry of the list.
            let row = if row == 1 { 0 } else { row };
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }

        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers != Modifiers::default() {
            return;
        }

        let key = event.keystroke.key.as_str();
        if self.pending_clear {
            match key {
                "enter" => self.clear(window, cx),
                "escape" => self.cancel_clear(window, cx),
                _ => return,
            }

            cx.stop_propagation();
            return;
        }

        let rows = self.entry_rows();
        if rows.is_empty() {
            return;
        }

        let position = self
            .selected
            .as_ref()
            .and_then(|id| rows.iter().position(|&index| &self.entry(index).id == id));
        let current = position.unwrap_or(0);

        if let Some(next) = list_nav_index(key, position, rows.len()) {
            self.select(rows[next], cx);
            cx.stop_propagation();
            return;
        }

        match key {
            "enter" => {
                let id = self.entry(rows[current]).id.clone();
                self.open(&id, cx);
            }
            "backspace" | "delete" if position.is_some() => {
                let id = self.entry(rows[current]).id.clone();
                self.delete(&id, cx);
            }
            _ => return,
        }

        cx.stop_propagation();
    }

    fn on_search_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers != Modifiers::default() {
            return;
        }

        if event.keystroke.key == "escape" {
            self.search
                .update(cx, |search, cx| search.clean(window, cx));
            window.focus(&self.focus, cx);
            cx.stop_propagation();
            return;
        }

        let rows = self.entry_rows();
        let index = match event.keystroke.key.as_str() {
            "down" | "enter" => rows.first(),
            "up" => rows.last(),
            _ => return,
        };

        if let Some(&index) = index {
            self.select(index, cx);
            window.focus(&self.focus, cx);
            cx.stop_propagation();
        }
    }

    fn row(&self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let index = match &self.rows[row] {
            Row::Day(label) => {
                return div()
                    .debug_selector(move || format!("history-day-{row}"))
                    .h_8()
                    .w_full()
                    .px_4()
                    .flex()
                    .items_end()
                    .pb_1()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(cx.theme().muted_foreground)
                    .child(label.clone())
                    .into_any_element();
            }
            Row::Entry(index) => *index,
        };

        let entry = self.entry(index);
        let id = entry.id.clone();
        let selected = self.selected.as_ref() == Some(&id);
        let label: SharedString = entry.label.clone().into();
        let address: SharedString = match short_address(&entry.address) {
            "" => "Untitled".into(),
            address => address.to_owned().into(),
        };
        let time = DateTime::<Local>::from(entry.sent_at())
            .format("%H:%M")
            .to_string();
        let view = cx.entity().downgrade();
        let focus = self.focus.clone();

        let content = row_box(selected, cx)
            .pr_2()
            .child(div().flex_none().child(method_label(label, cx)))
            .child(div().flex_1().min_w_0().text_ellipsis().child(address))
            .when_some(entry.outcome.as_ref(), |this, outcome| {
                this.child(outcome_badge(outcome, cx))
            })
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(time),
            );

        sidebar_row(
            ElementId::Name(id.clone().into()),
            move || format!("history-row-{row}"),
            content,
            &self.focus,
            cx.listener({
                let id = id.clone();
                move |this, _, _, cx| this.open(&id, cx)
            }),
            cx.listener({
                let id = id.clone();
                move |this, _, _, cx| {
                    this.selected = Some(id.clone());
                    cx.notify();
                }
            }),
        )
        .context_menu(move |menu, _, _| {
            menu.action_context(focus.clone())
                .item(menu_item("Open", &view, &id, |this, id, _, cx| {
                    this.open(&id, cx)
                }))
                .separator()
                .item(menu_item(
                    "Delete from History",
                    &view,
                    &id,
                    |this, id, _, cx| this.delete(&id, cx),
                ))
        })
        .into_any_element()
    }
}

/// How a request ended, in little room: the status code in the color its
/// response shows it in, or an icon for a WebSocket connection that closed
/// or a request that failed. The tooltip has the details.
fn outcome_badge(outcome: &Outcome, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    let details: SharedString = outcome_details(outcome).into();
    let tooltip = details.clone();
    let badge = div()
        .id("history-outcome")
        .flex_none()
        .flex()
        .items_center()
        .tooltip(move |window, cx| {
            let tooltip = tooltip.clone();
            Tooltip::element(move |_, _| div().max_w(rems(20.)).child(tooltip.clone()))
                .build(window, cx)
        });

    let code = |badge: Stateful<Div>, code: String, color: Hsla| {
        badge
            .role(Role::Label)
            .aria_label(details.clone())
            .px_1()
            .rounded(theme.radius_tokens().sm)
            .bg(color.opacity(0.15))
            .text_color(color)
            .text_xs()
            .font_family(theme.mono_font_family.clone())
            .child(code)
    };
    let icon = |badge: Stateful<Div>, name: IconName, color: Hsla, label: SharedString| {
        badge
            .role(Role::Image)
            .aria_label(label)
            .child(Icon::new(name).size(rems(0.875)).text_color(color))
    };

    match outcome {
        Outcome::Status(status) => code(
            badge,
            status.to_string(),
            StatusCode::from_u16(*status).map_or(theme.danger, |status| status_color(status, cx)),
        ),
        Outcome::Grpc { code: 0, .. } => code(badge, "0".into(), theme.success),
        Outcome::Grpc { code: status, .. } => code(badge, status.to_string(), theme.danger),
        Outcome::Closed { .. } => icon(
            badge,
            IconName::CircleX,
            theme.muted_foreground,
            details.clone(),
        ),
        Outcome::Failed(_) => icon(
            badge,
            IconName::TriangleAlert,
            theme.danger,
            format!("Failed: {details}").into(),
        ),
    }
}

/// How a request ended, in full: `404 Not Found`, a gRPC status with its
/// message, who closed a WebSocket connection, or why the request failed.
fn outcome_details(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Status(code) => match StatusCode::from_u16(*code)
            .ok()
            .and_then(|status| status.canonical_reason())
        {
            Some(reason) => format!("{code} {reason}"),
            None => code.to_string(),
        },
        Outcome::Grpc { code, message } => GrpcStatus {
            code: *code,
            message: message.clone(),
        }
        .to_string(),
        Outcome::Closed {
            code,
            reason,
            by_client,
        } => WebSocketClose {
            code: *code,
            reason: reason.clone(),
            by_client: *by_client,
        }
        .details(),
        Outcome::Failed(message) => message.clone(),
    }
}

/// The time until the next local midnight, and a moment past it.
pub(crate) fn until_midnight() -> Duration {
    let now = Local::now();

    now.date_naive()
        .succ_opt()
        .and_then(|tomorrow| {
            tomorrow
                .and_time(NaiveTime::MIN)
                .and_local_timezone(Local)
                .earliest()
        })
        .and_then(|midnight| (midnight - now).to_std().ok())
        .unwrap_or(Duration::from_secs(60 * 60))
        + Duration::from_secs(1)
}

/// The address without its scheme, which leaves room for the path.
pub(crate) fn short_address(address: &str) -> &str {
    address
        .split_once("://")
        .filter(|(scheme, _)| !scheme.contains(['/', '{']))
        .map_or(address, |(_, rest)| rest)
}

/// How the history names the day a request was sent.
pub(crate) fn day_label(date: NaiveDate, today: NaiveDate) -> String {
    if date == today {
        "Today".into()
    } else if today.pred_opt() == Some(date) {
        "Yesterday".into()
    } else if date.year() == today.year() {
        date.format("%B %-d").to_string()
    } else {
        date.format("%B %-d, %Y").to_string()
    }
}

impl Focusable for HistoryPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for HistoryPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.rows.is_empty();

        v_flex()
            .debug_selector(|| "history-sidebar".into())
            .size_full()
            .child(
                div()
                    .debug_selector(|| "history-search".into())
                    .flex_none()
                    .px_2()
                    .pb_2()
                    .capture_key_down(cx.listener(Self::on_search_key_down))
                    .child(
                        Input::new(&self.search)
                            .small()
                            .prefix(IconName::Search)
                            .cleanable(true),
                    ),
            )
            .when_some(self.error.clone(), |this, error| {
                this.child(error_banner(error, cx))
            })
            .when(self.pending_clear, |this| {
                this.child(
                    confirm_row(
                        "history-clear",
                        "Clear all history?",
                        "Clear",
                        (
                            "Delete every request in history (Enter)",
                            "Keep history (Escape)",
                        ),
                        cx.listener(|this, _, window, cx| this.clear(window, cx)),
                        cx.listener(|this, _, window, cx| this.cancel_clear(window, cx)),
                        cx,
                    )
                    .flex_none(),
                )
            })
            .child(
                div()
                    .id("history-list")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::on_key_down))
                    .child(if empty {
                        let (title, body) = if self.count() == 0 {
                            (
                                "No requests yet",
                                "Requests you send appear here, with their responses.",
                            )
                        } else {
                            ("No matching requests", "Try a method or URL.")
                        };

                        empty_state(title, body, cx).into_any_element()
                    } else {
                        uniform_list(
                            "history-scroll",
                            self.rows.len(),
                            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                range.map(|row| this.row(row, cx)).collect()
                            }),
                        )
                        .size_full()
                        .track_scroll(&self.scroll)
                        .into_any_element()
                    })
                    .when(!empty, |this| this.child(Scrollbar::vertical(&self.scroll))),
            )
    }
}
