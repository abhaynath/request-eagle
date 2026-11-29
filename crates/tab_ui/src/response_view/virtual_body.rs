use std::ops::Range;

use gpui_kit::base::input;
use gpui_kit::component::{ActiveTheme, native_menu::NativeMenu};
use gpui_kit::*;

use super::search::Matches;
use crate::ui;

const FONT_SIZE: Rems = rems(0.875);
const ROW_HEIGHT: Rems = rems(1.25);
const GUTTER: Rems = rems(4.);
const SCROLLBAR: Rems = rems(0.75);

/// A read-only viewport over the complete response. A compact list of byte
/// offsets indexes wrapped rows; only visible rows become shaped glyph layouts.
/// In particular, a one-line JSON response never becomes one giant ShapedLine.
pub(crate) struct VirtualBody {
    pub(super) source: SharedString,
    /// Where each line of the source starts.
    lines: Vec<usize>,
    pub(super) focus: FocusHandle,
    rows: Vec<usize>,
    font: Font,
    rem_size: Pixels,
    pub(super) wrap: bool,
    layout_width: Option<Pixels>,
    bounds: Bounds<Pixels>,
    pub(super) scroll: Point<Pixels>,
    pub(super) selection: Range<usize>,
    anchor: usize,
    dragging: bool,
    dragging_scrollbar: bool,
    reveal: Option<usize>,
    pub(super) painted: Vec<PaintedRow>,
    max_line_bytes: usize,
    pub(super) matches: Matches,
}

pub(super) struct PaintedRow {
    pub(super) range: Range<usize>,
    pub(super) line: ShapedLine,
    origin: Point<Pixels>,
    number: Option<ShapedLine>,
}

impl VirtualBody {
    pub(crate) fn new(source: SharedString, wrap: bool, cx: &mut App) -> Self {
        let font = font(cx.theme().mono_font_family.clone());
        let lines = std::iter::once(0)
            .chain(source.match_indices('\n').map(|(offset, _)| offset + 1))
            .collect();
        let max_line_bytes = source.split('\n').map(str::len).max().unwrap_or(0);

        Self {
            source,
            lines,
            rows: vec![0],
            font,
            rem_size: cx.theme().font_size,
            wrap,
            focus: cx.focus_handle(),
            layout_width: None,
            bounds: Bounds::default(),
            scroll: point(px(0.), px(0.)),
            selection: 0..0,
            anchor: 0,
            dragging: false,
            dragging_scrollbar: false,
            reveal: None,
            painted: Vec::new(),
            max_line_bytes,
            matches: Matches::default(),
        }
    }

    pub(crate) fn set_wrap(&mut self, wrap: bool, cx: &mut Context<Self>) {
        self.reveal = Some(self.row_range(self.first_row()).start);
        self.wrap = wrap;
        self.layout_width = None;
        self.scroll.x = px(0.);
        cx.notify();
    }

    pub(super) fn search(&mut self, query: &str, case_sensitive: bool, cx: &mut Context<Self>) {
        self.matches.update(&self.source, query, case_sensitive);
        self.reveal_match(cx);
    }

    pub(super) fn step_match(&mut self, previous: bool, cx: &mut Context<Self>) {
        self.matches.step(previous);
        self.reveal_match(cx);
    }

    fn reveal_match(&mut self, cx: &mut Context<Self>) {
        if let Some(range) = self.matches.current() {
            self.reveal = Some(range.start);
        }
        cx.notify();
    }

    pub(super) fn clear_search(&mut self, cx: &mut Context<Self>) {
        self.matches = Matches::default();
        cx.notify();
    }

    fn row_height(&self) -> Pixels {
        ROW_HEIGHT.to_pixels(self.rem_size)
    }

    fn font_size(&self) -> Pixels {
        FONT_SIZE.to_pixels(self.rem_size)
    }

    /// The index of the line that contains `offset`.
    fn line_at(&self, offset: usize) -> usize {
        self.lines.partition_point(|start| *start <= offset) - 1
    }

    fn row_at(&self, offset: usize) -> usize {
        self.rows
            .partition_point(|start| *start <= offset)
            .saturating_sub(1)
    }

    fn first_row(&self) -> usize {
        (self.scroll.y / self.row_height()).floor() as usize
    }

    fn row_range(&self, row: usize) -> Range<usize> {
        let start = self.rows[row.min(self.rows.len() - 1)];
        let mut end = self.rows.get(row + 1).copied().unwrap_or(self.source.len());
        if end > start && self.source.as_bytes()[end - 1] == b'\n' {
            end -= 1;
            if end > start && self.source.as_bytes()[end - 1] == b'\r' {
                end -= 1;
            }
        }
        start..end
    }

    fn max_scroll_y(&self) -> Pixels {
        (self.row_height() * self.rows.len() - self.bounds.size.height).max(px(0.))
    }

    fn clamp_scroll(&mut self) {
        self.scroll.y = self.scroll.y.clamp(px(0.), self.max_scroll_y());
        self.scroll.x = if self.wrap {
            px(0.)
        } else {
            self.scroll
                .x
                .clamp(px(0.), self.font_size() * self.max_line_bytes)
        };
    }

    fn prepare(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let rem_size = window.rem_size();
        let width = (bounds.size.width - (GUTTER + SCROLLBAR).to_pixels(rem_size))
            .max(FONT_SIZE.to_pixels(rem_size));
        let font = font(cx.theme().mono_font_family.clone());
        let changed =
            self.layout_width != Some(width) || self.font != font || self.rem_size != rem_size;
        // Preserve a source offset before changing the row measurements.
        let anchor = self.row_range(self.first_row()).start;
        self.rem_size = rem_size;
        self.bounds = bounds;
        let font_size = self.font_size();
        let row_height = self.row_height();

        if changed {
            self.font = font;
            self.rows.clear();
            self.rows.push(0);
            let mut offset = 0;
            let mut wrapper = window
                .text_system()
                .line_wrapper(self.font.clone(), font_size);
            for line in self.source.split_inclusive('\n') {
                let content = line.strip_suffix('\n').unwrap_or(line);
                let content = content.strip_suffix('\r').unwrap_or(content);
                if self.wrap {
                    self.rows.extend(
                        wrapper
                            .wrap_line(
                                &[LineFragment::text(content)],
                                width,
                                IndentAdjustment::NoIndent,
                            )
                            .map(|boundary| offset + boundary.ix),
                    );
                }
                offset += line.len();
                if line.ends_with('\n') {
                    self.rows.push(offset);
                }
            }
            self.layout_width = Some(width);
            self.scroll.y = row_height * self.row_at(anchor);
        }

        if let Some(offset) = self.reveal.take() {
            self.scroll.y = row_height * self.row_at(offset) - bounds.size.height / 2.;
            if !self.wrap {
                let prefix = &self.source[self.lines[self.line_at(offset)]..offset];
                let cell = window
                    .text_system()
                    .advance(
                        window.text_system().resolve_font(&self.font),
                        font_size,
                        'm',
                    )
                    .map(|size| size.width)
                    .unwrap_or(rems(0.5).to_pixels(self.rem_size));
                self.scroll.x = (cell * prefix.chars().count() as f32 - width / 2.).max(px(0.));
            }
        }
        self.clamp_scroll();
        self.painted.clear();
        let start = self.first_row();
        let end =
            (start + (bounds.size.height / row_height).ceil() as usize + 1).min(self.rows.len());
        let mut wrapper = (!self.wrap).then(|| {
            window
                .text_system()
                .line_wrapper(self.font.clone(), font_size)
        });

        for row in start..end {
            let mut range = self.row_range(row);
            if let Some(wrapper) = &mut wrapper {
                // Clip before shaping, so horizontal scrolling also has bounded
                // glyph allocation. Work on borrowed text, never copy a full line.
                let text = &self.source[range.clone()];
                let left = if self.scroll.x > px(0.) {
                    wrapper
                        .should_truncate_line(text, self.scroll.x, "", TruncateFrom::End)
                        .unwrap_or(text.len())
                } else {
                    0
                };
                let right = wrapper
                    .should_truncate_line(&text[left..], width, "", TruncateFrom::End)
                    .unwrap_or(text.len() - left);
                range = range.start + left..range.start + left + right;
            }
            let text: SharedString = self.source[range.clone()].to_owned().into();
            let run = TextRun {
                len: text.len(),
                font: self.font.clone(),
                color: cx.theme().foreground,
                ..Default::default()
            };
            let line =
                window
                    .text_system()
                    .shape_line(text, font_size, std::slice::from_ref(&run), None);
            let line_index = self.line_at(range.start);
            let number = if self.lines[line_index] == range.start {
                let number: SharedString = (line_index + 1).to_string().into();
                Some(window.text_system().shape_line(
                    number.clone(),
                    font_size,
                    &[TextRun {
                        len: number.len(),
                        color: cx.theme().muted_foreground,
                        ..run
                    }],
                    None,
                ))
            } else {
                None
            };
            self.painted.push(PaintedRow {
                range,
                line,
                number,
                origin: point(
                    bounds.left() + GUTTER.to_pixels(self.rem_size),
                    bounds.top() + row_height * row - self.scroll.y,
                ),
            });
        }
    }

    fn scrollbar_thumb(&self) -> Bounds<Pixels> {
        let total = (self.row_height() * self.rows.len()).max(self.bounds.size.height);
        let height = (self.bounds.size.height * (self.bounds.size.height / total))
            .max(rems(1.5).to_pixels(self.rem_size))
            .min(self.bounds.size.height);
        let travel = self.bounds.size.height - height;
        let y = if self.max_scroll_y() > px(0.) {
            travel * (self.scroll.y / self.max_scroll_y())
        } else {
            px(0.)
        };
        Bounds::new(
            point(
                self.bounds.right() - rems(0.5).to_pixels(self.rem_size),
                self.bounds.top() + y,
            ),
            size(rems(0.25).to_pixels(self.rem_size), height),
        )
    }

    fn paint(&self, window: &mut Window, cx: &mut App) {
        let row_height = self.row_height();

        window.with_content_mask(
            Some(ContentMask {
                bounds: self.bounds,
            }),
            |window| {
                for row in &self.painted {
                    let mut highlight = |range: Range<usize>, color: Hsla| {
                        let start = range.start.max(row.range.start);
                        let end = range.end.min(row.range.end);
                        if start < end {
                            let left = row.line.x_for_index(start - row.range.start);
                            let right = row.line.x_for_index(end - row.range.start);
                            window.paint_quad(fill(
                                Bounds::new(
                                    row.origin + point(left, px(0.)),
                                    size(right - left, row_height),
                                ),
                                color,
                            ));
                        }
                    };

                    // The same colors as search matches in the Pretty editor.
                    for (range, current) in self.matches.within(row.range.clone()) {
                        highlight(
                            range,
                            cx.theme().yellow.alpha(if current { 0.6 } else { 0.3 }),
                        );
                    }
                    highlight(self.selection.clone(), cx.theme().selection);

                    let _ =
                        row.line
                            .paint(row.origin, row_height, TextAlign::Left, None, window, cx);
                    if let Some(number) = &row.number {
                        let origin = point(
                            self.bounds.left() + (GUTTER - rems(1.)).to_pixels(self.rem_size)
                                - number.width(),
                            row.origin.y,
                        );
                        let _ = number.paint(origin, row_height, TextAlign::Left, None, window, cx);
                    }
                }
                if self.max_scroll_y() > px(0.) {
                    window.paint_quad(fill(
                        self.scrollbar_thumb(),
                        cx.theme().muted_foreground.opacity(0.5),
                    ));
                }
            },
        );
    }

    fn offset_at(&self, position: Point<Pixels>) -> usize {
        let half_row = self.row_height() / 2.;
        let Some(row) = self
            .painted
            .iter()
            .min_by_key(|row| ((row.origin.y + half_row - position.y).abs() / px(1.)) as usize)
        else {
            return 0;
        };
        row.range.start + row.line.closest_index_for_x(position.x - row.origin.x)
    }

    fn select_to(&mut self, offset: usize) {
        self.selection = self.anchor.min(offset)..self.anchor.max(offset);
    }

    fn scroll_to_pointer(&mut self, position: Point<Pixels>) {
        let thumb = self.scrollbar_thumb();
        let travel = self.bounds.size.height - thumb.size.height;
        if travel > px(0.) {
            let ratio =
                ((position.y - self.bounds.top() - thumb.size.height / 2.) / travel).clamp(0., 1.);
            self.scroll.y = self.max_scroll_y() * ratio;
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if event.position.x >= self.bounds.right() - SCROLLBAR.to_pixels(self.rem_size) {
            self.dragging_scrollbar = true;
            self.scroll_to_pointer(event.position);
        } else {
            let offset = self.offset_at(event.position);
            if !event.modifiers.shift {
                self.anchor = offset;
            }
            self.select_to(offset);
            self.dragging = true;
        }
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        if self.dragging_scrollbar {
            self.scroll_to_pointer(event.position);
        } else if self.dragging {
            self.select_to(self.offset_at(event.position));
            if event.position.y < self.bounds.top() {
                self.scroll.y -= self.row_height();
            }
            if event.position.y > self.bounds.bottom() {
                self.scroll.y += self.row_height();
            }
            self.clamp_scroll();
        }
        cx.notify();
    }

    fn end_drag(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.dragging = false;
        self.dragging_scrollbar = false;
    }

    fn scroll_page(&mut self, direction: f32, cx: &mut Context<Self>) {
        self.scroll.y += self.bounds.size.height * direction;
        self.clamp_scroll();
        cx.notify();
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selection = offset..offset;
        self.anchor = offset;
        self.reveal = Some(offset);
        cx.notify();
    }
}

impl Render for VirtualBody {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let prepare = cx.entity();
        let paint = cx.entity();
        div()
            .id("virtual-response")
            .debug_selector(|| "response-virtual-text".into())
            .size_full()
            .overflow_hidden()
            .key_context("Input")
            .track_focus(&self.focus)
            .aria_label("Response body")
            .cursor_text()
            .bg(ui::editor_bg(cx))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                let delta = event.delta.pixel_delta(this.row_height());
                this.scroll.y -= delta.y;
                this.scroll.x -= delta.x;
                this.clamp_scroll();
                cx.notify();
                cx.stop_propagation();
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    crate::cite::field_menu(NativeMenu::new(), false, !this.selection.is_empty())
                        .show(event.position, window, cx);
                    cx.stop_propagation();
                }),
            )
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::end_drag))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::end_drag))
            .on_action(cx.listener(|this, _: &input::Copy, _, cx| {
                if !this.selection.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        this.source[this.selection.clone()].to_owned(),
                    ));
                }
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &input::SelectAll, _, cx| {
                this.anchor = 0;
                this.selection = 0..this.source.len();
                cx.notify();
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &input::MoveToStart, _, cx| this.move_to(0, cx)))
            .on_action(
                cx.listener(|this, _: &input::MoveToEnd, _, cx| {
                    this.move_to(this.source.len(), cx)
                }),
            )
            .on_action(cx.listener(|this, _: &input::MovePageDown, _, cx| this.scroll_page(1., cx)))
            .on_action(cx.listener(|this, _: &input::MovePageUp, _, cx| this.scroll_page(-1., cx)))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        prepare.update(cx, |this, cx| this.prepare(bounds, window, cx))
                    },
                    move |_, _, window, cx| paint.update(cx, |this, cx| this.paint(window, cx)),
                )
                .size_full(),
            )
    }
}
