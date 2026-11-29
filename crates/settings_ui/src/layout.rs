use gpui_kit::component::{
    ActiveTheme as _, IndexPath, h_flex,
    select::{SearchableVec, SelectEvent, SelectState},
    switch::Switch,
    v_flex,
};
use gpui_kit::{prelude::FluentBuilder as _, *};
use preferences::Preferences;

// Shared by the ordinary pages and the virtualized appearance/keybinding pages.
pub(crate) const PAGE_WIDTH: Rems = rems(55.);

#[cfg(target_os = "linux")]
pub(crate) const KEYRING_NAME: &str = "your desktop keyring";
#[cfg(windows)]
pub(crate) const KEYRING_NAME: &str = "Windows Credential Manager";
#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) const KEYRING_NAME: &str = "macOS Keychain";

pub(crate) type SelectOptions = SearchableVec<SharedString>;

pub(crate) fn is_narrow(window: &Window) -> bool {
    window.viewport_size().width < rems(42.5).to_pixels(window.rem_size())
}

pub(crate) fn page_inset(window: &Window) -> Rems {
    rems(if is_narrow(window) { 1. } else { 2. })
}

/// Top-level vertical container shared by every settings page.
pub(crate) fn page_shell() -> Div {
    v_flex().w_full().max_w(PAGE_WIDTH).gap_6()
}

/// A page title with an optional subtitle and trailing action.
pub(crate) fn page_header(
    title: &'static str,
    subtitle: Option<&'static str>,
    trailing: Option<AnyElement>,
    cx: &App,
) -> Div {
    v_flex()
        .w_full()
        .flex_none()
        .gap_3()
        .child(
            h_flex()
                .justify_between()
                .flex_wrap()
                .gap_3()
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .children(trailing),
        )
        .when_some(subtitle, |this, subtitle| {
            this.child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child(subtitle),
            )
        })
}

/// A titled group of setting rows.
pub(crate) fn section(title: &'static str) -> Div {
    v_flex().w_full().child(
        div()
            .pb_3()
            .text_lg()
            .font_weight(FontWeight::SEMIBOLD)
            .child(title),
    )
}

/// A vertically padded settings block separated by a top border.
pub(crate) fn bordered_block(cx: &App) -> Div {
    v_flex()
        .w_full()
        .py_4()
        .border_t_1()
        .border_color(cx.theme().border)
}

/// A setting's title and description beside its control. The control wraps
/// below the text when the page is too narrow for both.
pub(crate) fn row(
    title: impl Into<SharedString>,
    description: impl IntoElement,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    h_flex()
        .w_full()
        .items_start()
        .justify_between()
        .flex_wrap()
        .gap_4()
        .py_4()
        .border_t_1()
        .border_color(cx.theme().border)
        .child(
            v_flex()
                .flex_1()
                .min_w(rems(12.5))
                .gap_1()
                .child(div().font_weight(FontWeight::MEDIUM).child(title.into()))
                .child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(description),
                ),
        )
        .child(control)
}

/// A setting's title, description, and full-width control stacked vertically.
pub(crate) fn stacked_field(
    title: impl Into<SharedString>,
    description: impl IntoElement,
    content: impl IntoElement,
    cx: &App,
) -> Div {
    bordered_block(cx)
        .gap_2()
        .child(div().font_weight(FontWeight::MEDIUM).child(title.into()))
        .child(
            div()
                .text_color(cx.theme().muted_foreground)
                .child(description),
        )
        .child(content)
}

/// A setting row whose control is a toggle switch.
pub(crate) fn switch_row(
    id: &'static str,
    title: &'static str,
    description: impl IntoElement,
    checked: bool,
    on_click: impl Fn(&bool, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    row(
        title,
        description,
        div()
            .debug_selector(move || id.to_owned())
            .flex_shrink_0()
            .child(
                Switch::new(id)
                    .accessibility_label(title)
                    .checked(checked)
                    .on_click(on_click),
            ),
        cx,
    )
}

/// An inline danger-colored error message when present.
pub(crate) fn error_text(error: Option<&str>, cx: &App) -> Option<Div> {
    error.map(|error| {
        div()
            .text_sm()
            .text_color(cx.theme().danger)
            .child(error.to_owned())
    })
}

/// Update saved preferences and return a user-facing error message on failure.
pub(crate) fn save_preferences(
    label: &str,
    change: impl FnOnce(&mut Preferences),
    cx: &mut App,
) -> Option<String> {
    preferences::update(cx, change)
        .err()
        .map(|error| format!("Could not save {label}: {error}"))
}

/// Build a select menu backed by a fixed `(value, label)` table and subscribe
/// to selection changes.
pub(crate) fn enum_select<V: 'static, T: Copy + PartialEq + 'static>(
    options: &'static [(T, &'static str)],
    current: T,
    window: &mut Window,
    cx: &mut Context<V>,
    mut on_select: impl FnMut(&mut V, T, &mut Context<V>) + 'static,
) -> (Entity<SelectState<SelectOptions>>, Subscription) {
    let selected = options
        .iter()
        .position(|(candidate, _)| *candidate == current)
        .unwrap_or(0);
    let labels: Vec<SharedString> = options
        .iter()
        .map(|(_, label)| SharedString::from(*label))
        .collect();

    let select = cx.new(|cx| {
        SelectState::new(
            SearchableVec::new(labels),
            Some(IndexPath::new(selected)),
            window,
            cx,
        )
    });
    let subscription = cx.subscribe(
        &select,
        move |this, _, event: &SelectEvent<SelectOptions>, cx| {
            if let SelectEvent::Confirm(Some(label)) = event
                && let Some(&(value, _)) = options
                    .iter()
                    .find(|(_, candidate)| *candidate == label.as_ref())
            {
                on_select(this, value, cx);
            }
        },
    );

    (select, subscription)
}
