use gpui_kit::component::{
    button::*,
    select::{SearchableVec, Select, SelectEvent, SelectState},
    *,
};
use gpui_kit::{prelude::*, *};
use preferences::{AppearanceMode, AppearancePreferences, Preferences};

use super::theme_preview::ThemePreview;
use crate::layout::{self, SelectOptions, error_text, page_header, page_shell, save_preferences};

const THEME_CARD_WIDTH: Rems = rems(12.);

#[derive(Clone)]
enum PageRow {
    Header,
    Heading(bool),
    Themes(Vec<usize>),
}

pub(crate) struct AppearanceSettings {
    font: Entity<SelectState<SelectOptions>>,
    previews: Vec<ThemePreview>,
    theme_focus: Vec<FocusHandle>,
    list: gpui_kit::ListState,
    rows: Vec<PageRow>,
    columns: usize,
    layout_font_size: Pixels,
    error: Option<String>,
    _font_subscription: Subscription,
}

impl AppearanceSettings {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor_font = cx.global::<Preferences>().appearance.editor_font.clone();

        let mut names = cx.text_system().all_font_names();
        names.sort_by_key(|name| name.to_lowercase());
        names.dedup();

        if !editor_font.is_empty() && !names.contains(&editor_font) {
            names.insert(0, editor_font.clone());
        }

        let mut fonts = vec![SharedString::from("Default monospace")];
        fonts.extend(names.into_iter().map(SharedString::from));

        let selected = fonts
            .iter()
            .position(|font| font.as_ref() == editor_font)
            .unwrap_or(0);
        let font = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(fonts),
                Some(IndexPath::new(selected)),
                window,
                cx,
            )
            .searchable(true)
        });

        let subscription =
            cx.subscribe(&font, |this, _, event: &SelectEvent<SelectOptions>, cx| {
                if let SelectEvent::Confirm(Some(font)) = event {
                    let font = if font == "Default monospace" {
                        String::new()
                    } else {
                        font.to_string()
                    };

                    this.save(|appearance| appearance.editor_font = font, cx);
                }
            });

        let previews = ThemePreview::catalog(cx);
        let theme_focus = previews.iter().map(|_| cx.focus_handle()).collect();

        Self {
            font,
            previews,
            theme_focus,
            // Measure row heights once so fast scrolling and the scrollbar know
            // the full catalog extent. Subsequent frames render only visible rows.
            list: gpui_kit::ListState::new(0, ListAlignment::Top, px(0.)).measure_all(),
            rows: Vec::new(),
            columns: 0,
            layout_font_size: px(0.),
            error: None,
            _font_subscription: subscription,
        }
    }

    fn save(&mut self, change: impl FnOnce(&mut AppearancePreferences), cx: &mut Context<Self>) {
        let had_error = self.error.is_some();
        self.error = save_preferences("appearance settings", |p| change(&mut p.appearance), cx);

        if had_error != self.error.is_some() && !self.rows.is_empty() {
            self.list.remeasure_items(0..1);
        }

        cx.notify();
    }

    fn mode_buttons(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let selected = cx.global::<Preferences>().appearance.mode;

        h_flex().gap_2().children(
            [
                (AppearanceMode::Light, "Light", IconName::Sun),
                (AppearanceMode::Dark, "Dark", IconName::Moon),
                (AppearanceMode::System, "System", IconName::Settings2),
            ]
            .into_iter()
            .map(|(mode, label, icon)| {
                Button::new(label)
                    .debug_selector(move || format!("appearance-{label}"))
                    .flex_1()
                    .icon(icon)
                    .label(label)
                    .outline()
                    .selected(selected == mode)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.save(|appearance| appearance.mode = mode, cx);
                    }))
            }),
        )
    }

    fn theme_cards(&self, indices: &[usize], cx: &Context<Self>) -> impl IntoElement + use<> {
        let appearance = &cx.global::<Preferences>().appearance;

        h_flex().gap_3().children(indices.iter().map(|&index| {
            let preview = &self.previews[index];
            let dark = preview.dark;
            let name = preview.name.clone();

            let selected = if dark {
                &appearance.dark_theme
            } else {
                &appearance.light_theme
            };
            let active = selected == name.as_ref();

            gpui_kit::base::Button::new(name.clone())
                .track_focus(&self.theme_focus[index])
                .on_key_down(cx.listener(move |this, event, window, cx| {
                    this.navigate_themes(index, event, window, cx);
                }))
                .accessibility_label(format!(
                    "{}{}",
                    name,
                    if active { ", selected" } else { "" }
                ))
                .debug_selector({
                    let name = name.clone();
                    move || format!("theme-{name}")
                })
                .border_1()
                .cursor_default()
                .bg(cx.theme().background)
                .hover(|style| style.bg(cx.theme().muted))
                .focus_visible(|style| style.border_color(cx.theme().ring))
                .w(THEME_CARD_WIDTH)
                .h_auto()
                .p_2()
                .rounded(cx.theme().radius_tokens().lg)
                .border_color(if active {
                    cx.theme().link
                } else {
                    cx.theme().border
                })
                .child(preview.render(active, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.save(
                        |appearance| {
                            if dark {
                                appearance.dark_theme = name.to_string();
                            } else {
                                appearance.light_theme = name.to_string();
                            }
                        },
                        cx,
                    );
                }))
        }))
    }

    fn navigate_themes(
        &mut self,
        index: usize,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta = match event.keystroke.key.as_str() {
            "left" => -1,
            "right" => 1,
            "up" => -(self.columns as isize),
            "down" => self.columns as isize,
            "tab" if event.keystroke.modifiers.shift => -1,
            "tab" => 1,
            _ => return,
        };

        let order = self
            .rows
            .iter()
            .enumerate()
            .flat_map(|(row, item)| {
                let indices = match item {
                    PageRow::Themes(indices) => indices.as_slice(),
                    _ => &[],
                };
                indices.iter().map(move |&index| (row, index))
            })
            .collect::<Vec<_>>();

        let Some(position) = order.iter().position(|&(_, candidate)| candidate == index) else {
            return;
        };

        let Some(target) = position
            .checked_add_signed(delta)
            .and_then(|position| order.get(position))
        else {
            return;
        };

        let viewport = self.list.viewport_bounds();
        if self.list.bounds_for_item(target.0).is_none_or(|bounds| {
            bounds.top() < viewport.top() || bounds.bottom() > viewport.bottom()
        }) {
            self.list.scroll_to(gpui_kit::ListOffset {
                item_ix: target.0,
                offset_in_item: px(0.),
            });
        }

        window.focus(&self.theme_focus[target.1], cx);
        cx.stop_propagation();
        cx.notify();
    }

    fn header(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let font_size = cx.global::<Preferences>().appearance.interface_font_size;
        let font_controls = {
            let step = |id: &'static str,
                        icon: IconName,
                        label: &'static str,
                        disabled: bool,
                        delta: f32| {
                Button::new(id)
                    .outline()
                    .icon(icon)
                    .disabled(disabled)
                    .accessibility_label(label)
                    .tooltip(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.save(|appearance| appearance.interface_font_size += delta, cx);
                    }))
            };

            h_flex()
                .gap_2()
                .child(step(
                    "font-size-decrease",
                    IconName::Minus,
                    "Decrease interface font size",
                    font_size <= 12.,
                    -1.,
                ))
                .child(
                    div()
                        .min_w_12()
                        .text_center()
                        .child(format!("{font_size:.0} px")),
                )
                .child(step(
                    "font-size-increase",
                    IconName::Plus,
                    "Increase interface font size",
                    font_size >= 24.,
                    1.,
                ))
                .child(
                    Button::new("font-size-reset")
                        .ghost()
                        .label("Reset")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.save(|appearance| appearance.interface_font_size = 16., cx);
                        })),
                )
        };

        page_shell()
            .child(page_header("Appearance", None, None, cx))
            .child(
                v_flex()
                    .gap_3()
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Color mode"))
                    .child(self.mode_buttons(cx))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child("System follows your device's light or dark appearance. Choose light and dark themes independently."),
                    ),
            )
            .child(
                v_flex()
                    .gap_3()
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Typography"))
                    .child(
                        h_flex()
                            .justify_between()
                            .flex_wrap()
                            .gap_3()
                            .child(
                                v_flex().gap_1().child("Editor font").child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("Choose a font installed on this device."),
                                ),
                            )
                            .child(
                                div().w(rems(16.25)).child(
                                    Select::new(&self.font)
                                        .accessibility_label("Editor font")
                                        .menu_width(rems(19.).to_pixels(cx.theme().font_size)),
                                ),
                            ),
                    )
                    .child(
                        v_flex()
                            .p_4()
                            .gap_1()
                            .rounded(cx.theme().radius_tokens().lg)
                            .border_1()
                            .border_color(cx.theme().border)
                            .bg(cx.theme().muted)
                            .overflow_hidden()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_sm()
                            .child(
                                div()
                                    .text_color(cx.theme().success)
                                    .child("GET /api/requests HTTP/1.1"),
                            )
                            .child("Content-Type: application/json")
                            .child("{ \"message\": \"Hello, Eagle\", \"status\": 200 }"),
                    )
                    .child(
                        h_flex()
                            .justify_between()
                            .flex_wrap()
                            .gap_3()
                            .child("Interface font size")
                            .child(font_controls),
                    ),
            )
            .children(error_text(self.error.as_deref(), cx))
    }

    fn update_rows(&mut self, width: Pixels, font_size: Pixels) {
        let gap = font_size * 0.75;
        let columns = ((width + gap) / (THEME_CARD_WIDTH.to_pixels(font_size) + gap))
            .floor()
            .max(1.) as usize;

        if self.columns == columns && self.layout_font_size == font_size {
            return;
        }

        self.columns = columns;
        self.layout_font_size = font_size;
        self.rows = vec![PageRow::Header];

        for dark in [false, true] {
            self.rows.push(PageRow::Heading(dark));

            let indices = self
                .previews
                .iter()
                .enumerate()
                .filter_map(|(index, preview)| (preview.dark == dark).then_some(index))
                .collect::<Vec<_>>();

            for row in indices.chunks(columns) {
                self.rows.push(PageRow::Themes(row.to_vec()));
            }
        }

        self.list.reset(self.rows.len());
    }

    fn row(&self, index: usize, cx: &Context<Self>) -> AnyElement {
        let Some(row) = self.rows.get(index) else {
            return div().into_any_element();
        };

        let appearance = &cx.global::<Preferences>().appearance;

        let content = match row {
            PageRow::Header => self.header(cx).into_any_element(),
            PageRow::Heading(dark) => v_flex()
                .gap_3()
                .pt_3()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(if *dark { "Dark themes" } else { "Light themes" }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(if *dark {
                            format!("Used in dark mode: {}", appearance.dark_theme)
                        } else {
                            format!("Used in light mode: {}", appearance.light_theme)
                        }),
                )
                .into_any_element(),
            PageRow::Themes(indices) => self.theme_cards(indices, cx).into_any_element(),
        };

        v_flex()
            .w_full()
            .items_center()
            .child(
                div()
                    .w_full()
                    .max_w(layout::PAGE_WIDTH)
                    .pb_3()
                    .child(content),
            )
            .into_any_element()
    }
}

impl Render for AppearanceSettings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let padding = layout::page_inset(window).to_pixels(window.rem_size());
        let font_size = cx.theme().font_size;
        let weak = cx.entity().downgrade();
        let row_view = weak.clone();

        div()
            .size_full()
            .relative()
            .on_prepaint(move |bounds, _, cx| {
                let _ = weak.update(cx, |this, _| {
                    this.update_rows(
                        (bounds.size.width - padding * 2.)
                            .min(layout::PAGE_WIDTH.to_pixels(font_size)),
                        font_size,
                    );
                });
            })
            .child(
                gpui_kit::list(self.list.clone(), move |index, _, cx| {
                    row_view
                        .update(cx, |this, cx| this.row(index, cx))
                        .unwrap_or_else(|_| div().into_any_element())
                })
                .size_full()
                .px(padding)
                .py(layout::page_inset(window)),
            )
            .child(scroll::Scrollbar::vertical(&self.list))
    }
}
