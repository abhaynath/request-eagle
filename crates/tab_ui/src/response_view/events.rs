use std::time::SystemTime;

use aho_corasick::AhoCorasick;
use gpui_kit::base::SelectableText;
use gpui_kit::component::{
    input::{Input, InputEvent, InputState},
    *,
};
use gpui_kit::*;
use request::ServerSentEvent;

use super::VirtualBody;
use crate::timeline::{ExpandableTimeline, TimelineDetail, TimelineRow, detail_box, timeline_row};
use crate::ui;

/// Larger event data shows in a scrolling viewer that lays out only the
/// visible lines, instead of as text in the row.
const INLINE_DETAIL_BYTES: usize = 16 * 1024;

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum StreamState {
    Open,
    /// Stop was requested, and the response is completing.
    Stopping,
    Ended,
    Stopped,
    Failed(SharedString),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    Event,
    Ended,
    Error,
}

struct Entry {
    kind: EntryKind,
    time: SharedString,
    /// The event type. Empty for the row that ends the stream.
    event: SharedString,
    id: SharedString,
    /// One line of the data, prepared once so rows render cheaply.
    preview: SharedString,
    data: SharedString,
}

/// An expanded event's data, indented when it is JSON.
#[derive(Clone)]
enum Detail {
    Inline(SharedString),
    Viewer(Entity<VirtualBody>),
}

/// The events of an event-stream response, newest first, with search and a
/// filter by event type.
pub(crate) struct EventLog {
    pub(super) state: StreamState,
    timeline: ExpandableTimeline<Entry, Detail>,
    /// Event types in the order they first arrived.
    types: Vec<SharedString>,
    /// How many entries are events, rather than the row that ends the stream.
    events: usize,
    /// The event type shown, or every type.
    filter: Option<SharedString>,
    matcher: Option<AhoCorasick>,
    search: Entity<InputState>,
    _search_subscription: Subscription,
}

impl EventLog {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search events"));
        let subscription = cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.matcher = ui::case_insensitive_matcher(&search.read(cx).value());
                this.refresh_list(cx);
            }
        });

        Self {
            state: StreamState::Open,
            timeline: ExpandableTimeline::new(),
            types: Vec::new(),
            events: 0,
            filter: None,
            matcher: None,
            search,
            _search_subscription: subscription,
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        matches!(self.state, StreamState::Open | StreamState::Stopping)
    }

    pub(super) fn failed(&self) -> bool {
        matches!(self.state, StreamState::Failed(_))
    }

    pub(super) fn push(&mut self, events: Vec<ServerSentEvent>, cx: &mut Context<Self>) {
        for event in events {
            let event_type: SharedString = event.event.into();
            if !self.types.contains(&event_type) {
                self.types.push(event_type.clone());
            }

            self.events += 1;
            self.add(Entry {
                kind: EntryKind::Event,
                time: time_label(event.time),
                event: event_type,
                id: event.id.into(),
                preview: ui::preview(&event.data).into(),
                data: event.data.into(),
            });
        }

        cx.notify();
    }

    pub(super) fn stop(&mut self, cx: &mut Context<Self>) {
        if self.state == StreamState::Open {
            self.state = StreamState::Stopping;
            cx.notify();
        }
    }

    /// The stream ended, or broke with `error`.
    pub(super) fn finish(&mut self, error: Option<SharedString>, cx: &mut Context<Self>) {
        let (state, kind, message) = match error {
            Some(error) => (StreamState::Failed(error.clone()), EntryKind::Error, error),
            None if self.state == StreamState::Stopping => {
                (StreamState::Stopped, EntryKind::Ended, "Stopped".into())
            }
            None => (
                StreamState::Ended,
                EntryKind::Ended,
                "The server ended the stream".into(),
            ),
        };

        self.state = state;
        self.add(Entry {
            kind,
            time: time_label(SystemTime::now()),
            event: SharedString::default(),
            id: SharedString::default(),
            preview: message.clone(),
            data: message,
        });
        cx.notify();
    }

    fn add(&mut self, entry: Entry) {
        let (filter, matcher) = (self.filter.as_ref(), self.matcher.as_ref());
        self.timeline
            .push(entry, |_, entry| shows_entry(entry, filter, matcher));
    }

    fn refresh_list(&mut self, cx: &mut Context<Self>) {
        let (filter, matcher) = (self.filter.as_ref(), self.matcher.as_ref());
        self.timeline
            .refresh(|_, entry| shows_entry(entry, filter, matcher));
        cx.notify();
    }

    fn toggle(&mut self, index: usize, cx: &mut Context<Self>) {
        self.timeline.toggle_with(index, |entry| {
            let text: SharedString =
                ui::pretty_json(&entry.data).map_or_else(|| entry.data.clone(), Into::into);

            if text.len() > INLINE_DETAIL_BYTES {
                Detail::Viewer(cx.new(|cx| {
                    let mut viewer = VirtualBody::new(text, true, cx);
                    // Tab reaches the viewer, so the keyboard can scroll the rest.
                    viewer.focus = viewer.focus.clone().tab_stop(true);
                    viewer
                }))
            } else {
                Detail::Inline(text)
            }
        });

        cx.notify();
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity().downgrade();
        let filter = self.filter.clone();
        let options = [None]
            .into_iter()
            .chain(self.types.iter().cloned().map(Some))
            .map(|option| {
                let label = option.clone().unwrap_or_else(|| "All events".into());
                (option, label)
            })
            .collect();
        let events = self.events;

        h_flex()
            .flex_none()
            .gap_2()
            .child(
                div()
                    .debug_selector(|| "response-events-search".into())
                    .w(rems(14.))
                    .min_w_0()
                    .child(
                        Input::new(&self.search)
                            .small()
                            .prefix(IconName::Search)
                            .cleanable(true)
                            .aria_label("Search events"),
                    ),
            )
            .child(ui::choice_menu(
                ui::dropdown_button(
                    "response-events-filter",
                    filter.clone().unwrap_or_else(|| "All events".into()),
                )
                .debug_selector(|| "response-events-filter".into()),
                options,
                Some(filter),
                move |option, _, cx| {
                    let _ = view.update(cx, |log, cx| {
                        log.filter = option;
                        log.refresh_list(cx);
                    });
                },
            ))
            .child(div().flex_1())
            .child(
                div()
                    .debug_selector(|| "response-events-count".into())
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(match events {
                        1 => "1 event".to_owned(),
                        count => format!("{count} events"),
                    }),
            )
    }

    fn list(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();

        list(self.timeline.list.clone(), move |position, _, cx| {
            // Rows are built as they scroll into view.
            let Some(entity) = view.upgrade() else {
                return div().into_any_element();
            };
            let log = entity.read(cx);
            let Some(index) = log.timeline.entry_at(position) else {
                return div().into_any_element();
            };
            let entry = &log.timeline.entries[index];
            let detail = log.timeline.expanded.get(&index).cloned();
            let is_event = entry.kind == EntryKind::Event;
            let (icon, icon_color) = match entry.kind {
                EntryKind::Event => (Icon::new(IconName::ArrowDown), cx.theme().info),
                EntryKind::Ended => (
                    Icon::new(IconName::CircleCheck),
                    cx.theme().muted_foreground,
                ),
                EntryKind::Error => (
                    Icon::default().path("icons/circle-alert.svg"),
                    cx.theme().danger,
                ),
            };
            let badge = is_event.then(|| {
                div()
                    .debug_selector(move || format!("response-event-type-{position}"))
                    .flex_none()
                    .max_w(rems(10.))
                    .px_1()
                    .rounded(cx.theme().radius_tokens().sm)
                    .bg(cx.theme().muted)
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(entry.event.clone())
                    .into_any_element()
            });
            let expanded = detail.is_some();
            let detail = detail.map(|detail| {
                let payload = match detail {
                    Detail::Inline(text) => detail_box(
                        ("response-event-detail", index),
                        format!("response-event-detail-{position}"),
                        text,
                        cx,
                    )
                    .overflow_hidden(),
                    Detail::Viewer(viewer) => div()
                        .debug_selector(move || format!("response-event-detail-{position}"))
                        .flex_1()
                        .min_w_0()
                        .h(rems(20.))
                        .rounded(cx.theme().radius_tokens().md)
                        .overflow_hidden()
                        .child(viewer),
                };
                let body = if entry.id.is_empty() {
                    payload.into_any_element()
                } else {
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .debug_selector(move || format!("response-event-id-{position}"))
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .cursor_text()
                                .child(SelectableText::new(
                                    ("response-event-id", index),
                                    format!("ID: {}", entry.id),
                                )),
                        )
                        .child(h_flex().child(payload))
                        .into_any_element()
                };

                TimelineDetail {
                    body,
                    copy_id: ("response-event-copy", index),
                    copy_label: "Copy event data",
                    copy_text: entry.data.clone(),
                }
            });
            let toggle = view.clone();

            timeline_row(
                TimelineRow {
                    index,
                    position,
                    row_prefix: "response-event",
                    summary_id: "response-event-summary",
                    summary_selector: format!("response-event-data-{position}"),
                    icon,
                    icon_color,
                    badge,
                    summary: entry.preview.clone(),
                    mono: is_event,
                    error: entry.kind == EntryKind::Error,
                    time: entry.time.clone(),
                    expandable: is_event,
                    expanded,
                },
                move |_, _, cx| {
                    let _ = toggle.update(cx, |log, cx| log.toggle(index, cx));
                },
                detail,
                cx,
            )
        })
        .flex_1()
        .min_h_0()
        .into_any_element()
    }

    fn empty_state(&self) -> AnyElement {
        let (media, title) = if self.is_open() && self.timeline.entries.is_empty() {
            (
                ui::spinning_loader("response-events-waiting").into_any_element(),
                "Waiting for events…",
            )
        } else {
            (
                Icon::new(IconName::Search).into_any_element(),
                "No matching events",
            )
        };

        ui::empty_state(media, title, None)
            .debug_selector(|| "response-events-empty".into())
            .into_any_element()
    }
}

impl Render for EventLog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .debug_selector(|| "response-events".into())
            .flex_1()
            .size_full()
            .min_h_0()
            .gap_2()
            .child(self.toolbar(cx))
            .child(if self.timeline.shown.is_empty() {
                self.empty_state()
            } else {
                self.list(cx)
            })
    }
}

fn shows_entry(
    entry: &Entry,
    filter: Option<&SharedString>,
    matcher: Option<&AhoCorasick>,
) -> bool {
    // The row that ends the stream, or reports its error, always shows.
    entry.kind != EntryKind::Event
        || filter.is_none_or(|filter| *filter == entry.event)
            && matcher.is_none_or(|matcher| {
                matcher.is_match(entry.event.as_ref()) || matcher.is_match(entry.data.as_ref())
            })
}

/// Local wall-clock time with milliseconds, since events often arrive close together.
fn time_label(time: SystemTime) -> SharedString {
    chrono::DateTime::<chrono::Local>::from(time)
        .format("%H:%M:%S%.3f")
        .to_string()
        .into()
}
