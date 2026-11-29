use std::rc::Rc;

use gpui_kit::component::{
    button::*,
    input::{Input, InputEvent, InputState},
    menu::PopupMenuItem,
    *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};

/// An item whose name is being edited in place.
pub(crate) struct InlineRename<K> {
    pub(crate) target: K,
    pub(crate) input: Entity<InputState>,
    _subscription: Subscription,
}

impl<K> InlineRename<K> {
    pub(crate) fn new<V: 'static>(
        target: K,
        initial: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<V>,
        on_enter: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
        on_blur: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
    ) -> Self {
        let initial = initial.into();
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).default_value(initial);
            input.select_all(window, cx);
            input.focus(window, cx);
            input
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => on_enter(this, window, cx),
                InputEvent::Blur => on_blur(this, window, cx),
                _ => {}
            },
        );

        Self {
            target,
            input,
            _subscription: subscription,
        }
    }

    pub(crate) fn value(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_owned()
    }
}

/// An inline rename text input that cancels on Escape and isolates clicks from
/// its parent row or tab.
pub(crate) fn render_rename_input(
    id: &'static str,
    input: &Entity<InputState>,
    aria_label: Option<&'static str>,
    on_escape: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let editor = Input::new(input)
        .small()
        .when_some(aria_label, |input, label| input.aria_label(label));

    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex_1()
        .min_w_0()
        .capture_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                on_escape(event, window, cx);
                cx.stop_propagation();
            }
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(editor)
        .into_any_element()
}

/// The next row index for vertical list navigation keys (`down`, `up`, `home`,
/// `end`), given the current selection and item count.
pub(crate) fn list_nav_index(key: &str, selected: Option<usize>, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }

    let last = count - 1;
    Some(match key {
        "down" => selected.map_or(0, |row| (row + 1).min(last)),
        "up" => selected.unwrap_or(0).saturating_sub(1),
        "home" => 0,
        "end" => last,
        _ => return None,
    })
}

/// An inline danger message shown at the top of a sidebar section.
pub(crate) fn error_banner(error: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .px_3()
        .py_2()
        .text_xs()
        .text_color(cx.theme().danger)
        .child(error.into())
}

/// A muted empty-state explanation for a sidebar list.
pub(crate) fn empty_state(title: &'static str, body: &'static str, cx: &App) -> Div {
    v_flex()
        .p_4()
        .gap_1()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(title)
        .child(body)
}

/// A sidebar row showing an inline danger confirmation prompt.
pub(crate) fn confirm_row(
    key: &'static str,
    message: &'static str,
    confirm_label: &'static str,
    tooltips: (&'static str, &'static str),
    on_confirm: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_cancel: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let confirm_id: SharedString = format!("confirm-{key}").into();
    let cancel_id: SharedString = format!("cancel-{key}").into();

    div().h_8().w_full().px_2().child(
        h_flex()
            .debug_selector(move || format!("{key}-prompt"))
            .size_full()
            .rounded(cx.theme().radius_tokens().md)
            .px_2()
            .gap_1()
            .bg(cx.theme().sidebar_accent)
            .child(div().flex_1().min_w_0().text_xs().child(message))
            .child(
                Button::new(confirm_id)
                    .debug_selector(move || format!("confirm-{key}"))
                    .label(confirm_label)
                    .tooltip(tooltips.0)
                    .xsmall()
                    .danger()
                    .on_click(on_confirm),
            )
            .child(
                Button::new(cancel_id)
                    .debug_selector(move || format!("cancel-{key}"))
                    .label("Cancel")
                    .tooltip(tooltips.1)
                    .xsmall()
                    .ghost()
                    .on_click(on_cancel),
            ),
    )
}

/// The highlighted inner row of a sidebar list item.
pub(crate) fn row_box(selected: bool, cx: &App) -> Div {
    let theme = cx.theme();

    h_flex()
        .size_full()
        .rounded(theme.radius_tokens().md)
        .pl_2()
        .pr_1()
        .gap_2()
        .text_sm()
        .when(selected, |this| {
            this.bg(theme.tokens.sidebar_accent.background)
                .text_color(theme.sidebar_accent_foreground)
        })
        .when(!selected, |this| {
            this.hover(|style| style.bg(theme.sidebar_accent.opacity(0.55)))
        })
}

/// A clickable sidebar list row that focuses `focus` on click and right-click.
pub(crate) fn sidebar_row(
    id: impl Into<ElementId>,
    selector: impl FnOnce() -> String,
    content: impl IntoElement,
    focus: &FocusHandle,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_right_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let click_focus = focus.clone();
    let right_focus = focus.clone();

    div()
        .id(id)
        .debug_selector(selector)
        .h_8()
        .w_full()
        .px_2()
        .child(content)
        .on_click(move |event, window, cx| {
            window.focus(&click_focus, cx);
            on_click(event, window, cx);
        })
        .capture_any_mouse_down(move |event: &MouseDownEvent, window, cx| {
            if event.button == MouseButton::Right {
                window.focus(&right_focus, cx);
                on_right_click(event, window, cx);
            }
        })
}

/// A menu item that updates `view` immediately with a cloned argument.
pub(crate) fn menu_item<V: 'static, T: Clone + 'static>(
    label: impl Into<SharedString>,
    view: &WeakEntity<V>,
    arg: &T,
    action: impl Fn(&mut V, T, &mut Window, &mut Context<V>) + 'static,
) -> PopupMenuItem {
    let view = view.clone();
    let arg = arg.clone();

    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let _ = view.update(cx, |this, cx| action(this, arg.clone(), window, cx));
    })
}

/// A menu item that updates `view` after the menu closes, so dismissing the
/// menu does not disturb focus or a newly opened inline editor.
pub(crate) fn deferred_menu_item<V: 'static, T: Clone + 'static>(
    label: impl Into<SharedString>,
    view: &WeakEntity<V>,
    arg: &T,
    action: impl Fn(&mut V, T, &mut Window, &mut Context<V>) + 'static,
) -> PopupMenuItem {
    let view = view.clone();
    let arg = arg.clone();
    let action = Rc::new(action);

    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let view = view.clone();
        let arg = arg.clone();
        let action = action.clone();

        window.defer(cx, move |window, cx| {
            let _ = view.update(cx, |this, cx| action(this, arg, window, cx));
        });
    })
}
