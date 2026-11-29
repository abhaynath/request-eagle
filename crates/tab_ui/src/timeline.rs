//! Reverse-chronological expandable stream timeline shared by SSE events and
//! gRPC streaming responses.

use std::collections::HashMap;

use gpui_kit::base::SelectableText;
use gpui_kit::component::{button::*, *};
use gpui_kit::{prelude::FluentBuilder as _, *};

/// A reverse-chronological list of stream entries whose rows can expand in place.
/// `D` is the per-row expanded state (`()` when expansion only stores a flag).
pub(crate) struct ExpandableTimeline<E, D = ()> {
    pub entries: Vec<E>,
    /// Indices into `entries` that pass the current filter, oldest first.
    /// The list renders them newest first.
    pub shown: Vec<usize>,
    pub expanded: HashMap<usize, D>,
    pub list: ListState,
}

impl<E, D> Default for ExpandableTimeline<E, D> {
    fn default() -> Self {
        Self::new()
    }
}

impl<E, D> ExpandableTimeline<E, D> {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
            shown: Vec::new(),
            expanded: HashMap::new(),
            list: ListState::new(0, ListAlignment::Top, px(0.)),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.shown.clear();
        self.expanded.clear();
        self.list.reset(0);
    }

    /// Append `entry`, inserting it at the top of the list when `shows` returns
    /// true. Keeps the newest row in view unless the list was scrolled down.
    pub(crate) fn push(&mut self, entry: E, shows: impl FnOnce(usize, &E) -> bool) -> usize {
        let index = self.entries.len();
        self.entries.push(entry);

        if shows(index, &self.entries[index]) {
            self.shown.push(index);

            let top = self.list.logical_scroll_top();
            let at_top = top.item_ix == 0 && top.offset_in_item <= px(0.);
            self.list.splice(0..0, 1);

            if at_top {
                self.list.scroll_to(ListOffset::default());
            }
        }

        index
    }

    /// The entry index at `position` in the reverse-chronological list.
    pub(crate) fn entry_at(&self, position: usize) -> Option<usize> {
        self.shown
            .len()
            .checked_sub(position + 1)
            .map(|index| self.shown[index])
    }

    /// Re-filter all entries and reset the virtual list length.
    pub(crate) fn refresh(&mut self, shows: impl Fn(usize, &E) -> bool) {
        self.shown = (0..self.entries.len())
            .filter(|&index| shows(index, &self.entries[index]))
            .collect();
        self.list.reset(self.shown.len());
    }

    /// Toggle expansion for `index`, computing the expanded value lazily with
    /// `detail` when opening, and remeasuring the row's height in the list.
    pub(crate) fn toggle_with(&mut self, index: usize, detail: impl FnOnce(&E) -> D) -> bool {
        let opened = if self.expanded.remove(&index).is_none() {
            let value = detail(&self.entries[index]);
            self.expanded.insert(index, value);
            true
        } else {
            false
        };

        // Measure the row again at its new height.
        if let Ok(found) = self.shown.binary_search(&index) {
            let position = self.shown.len() - 1 - found;
            self.list.splice(position..position + 1, 1);
        }

        opened
    }

    /// Toggle expansion for `index` when `D` needs no per-row payload.
    pub(crate) fn toggle(&mut self, index: usize) -> bool
    where
        D: Default,
    {
        self.toggle_with(index, |_| D::default())
    }
}

/// Summary fields for one expandable timeline row.
pub(crate) struct TimelineRow {
    pub index: usize,
    pub position: usize,
    pub row_prefix: &'static str,
    pub summary_id: &'static str,
    pub summary_selector: String,
    pub icon: Icon,
    pub icon_color: Hsla,
    pub badge: Option<AnyElement>,
    pub summary: SharedString,
    pub mono: bool,
    pub error: bool,
    pub time: SharedString,
    pub expandable: bool,
    pub expanded: bool,
}

/// Expanded detail drawer shown beneath a timeline row.
pub(crate) struct TimelineDetail {
    pub body: AnyElement,
    pub copy_id: (&'static str, usize),
    pub copy_label: &'static str,
    pub copy_text: SharedString,
}

/// Render a timeline row: an `h_9` summary line with optional expandable detail
/// drawer and copy button.
pub(crate) fn timeline_row(
    row: TimelineRow,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    detail: Option<TimelineDetail>,
    cx: &App,
) -> AnyElement {
    let TimelineRow {
        index,
        position,
        row_prefix,
        summary_id,
        summary_selector,
        icon,
        icon_color,
        badge,
        summary,
        mono,
        error,
        time,
        expandable,
        expanded,
    } = row;

    v_flex()
        .id((row_prefix, index))
        .debug_selector(move || format!("{row_prefix}-{position}"))
        .w_full()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            h_flex()
                .id((summary_id, index))
                .h_9()
                .px_2()
                .gap_3()
                .rounded(cx.theme().radius_tokens().md)
                .border_1()
                .border_color(transparent_black())
                .when(expandable, |bar| {
                    // Enter or Space expands a focused row, as a click does.
                    bar.tab_index(0)
                        .cursor_pointer()
                        .hover(|bar| bar.bg(cx.theme().muted))
                        .focus_visible(|bar| bar.border_color(cx.theme().ring))
                        .on_click(on_toggle)
                })
                .child(icon.size_4().flex_none().text_color(icon_color))
                .when_some(badge, |bar, badge| bar.child(badge))
                .child(
                    div()
                        .debug_selector(move || summary_selector.clone())
                        .flex_1()
                        .min_w_0()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .when(mono, |text| {
                            text.font_family(cx.theme().mono_font_family.clone())
                                .text_xs()
                        })
                        .when(error, |text| text.text_color(cx.theme().danger))
                        .child(summary),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(time),
                )
                .child(div().flex_none().size_4().when(expandable, |slot| {
                    slot.child(
                        Icon::new(if expanded {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size_4()
                        .text_color(cx.theme().muted_foreground),
                    )
                })),
        )
        .when_some(detail, |row, detail| {
            let copied = detail.copy_text;

            row.child(
                h_flex()
                    .items_start()
                    .px_2()
                    .pb_2()
                    .gap_2()
                    .child(detail.body)
                    .child(
                        Button::new(detail.copy_id)
                            .ghost()
                            .xsmall()
                            .icon(IconName::Copy)
                            .accessibility_label(detail.copy_label)
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copied.to_string(),
                                ));
                            }),
                    ),
            )
        })
        .into_any_element()
}

/// Muted monospace `SelectableText` box for inline expanded timeline details.
pub(crate) fn detail_box(
    id: impl Into<ElementId>,
    selector: String,
    text: SharedString,
    cx: &App,
) -> Div {
    div()
        .debug_selector(move || selector.clone())
        .flex_1()
        .min_w_0()
        .p_2()
        .rounded(cx.theme().radius_tokens().md)
        .bg(cx.theme().muted)
        .font_family(cx.theme().mono_font_family.clone())
        .text_xs()
        .cursor_text()
        .child(SelectableText::new(id, text).document_order(1))
}
