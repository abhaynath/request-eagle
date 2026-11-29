use gpui_kit::component::{button::*, menu::ContextMenuExt, scroll::ScrollableElement as _, *};
use gpui_kit::{prelude::FluentBuilder as _, *};
use tab_ui::Environments;

use crate::sidebar_ui::{
    confirm_row, deferred_menu_item, empty_state, error_banner, list_nav_index, menu_item, row_box,
    sidebar_row,
};

pub(crate) enum EnvironmentPanelEvent {
    Open(SharedString),
    Rename(SharedString),
}

/// The sidebar section that lists global environments.
pub(crate) struct EnvironmentPanel {
    environments: Entity<Environments>,
    selected: Option<usize>,
    pending_delete: Option<SharedString>,
    focus: FocusHandle,
    _subscription: Subscription,
}

impl EventEmitter<EnvironmentPanelEvent> for EnvironmentPanel {}

impl EnvironmentPanel {
    pub(crate) fn new(environments: Entity<Environments>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&environments, |this, environments, cx| {
            let count = environments.read(cx).names().len();
            this.selected = this.selected.filter(|&index| index < count);
            cx.notify();
        });

        Self {
            environments,
            selected: None,
            pending_delete: None,
            focus: cx.focus_handle().tab_stop(true),
            _subscription: subscription,
        }
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.selected != Some(index) {
            self.pending_delete = None;
        }

        self.selected = Some(index);
        cx.notify();
    }

    fn open(&mut self, index: usize, cx: &mut Context<Self>) {
        self.select(index, cx);

        if let Some(name) = self.environments.read(cx).names().get(index).cloned() {
            cx.emit(EnvironmentPanelEvent::Open(name));
        }
    }

    fn toggle_active(&mut self, name: SharedString, cx: &mut Context<Self>) {
        self.environments.update(cx, |environments, cx| {
            let active = (environments.active() != Some(&name)).then_some(name);
            environments.set_active(active, cx);
        });
    }

    fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(name) = self.pending_delete.take() {
            self.environments
                .update(cx, |environments, cx| environments.delete(&name, cx));
        }

        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn cancel_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_delete = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.environments.read(cx).names().len();
        if count == 0 || event.keystroke.modifiers != Modifiers::default() {
            return;
        }

        let key = event.keystroke.key.as_str();
        if let Some(next) = list_nav_index(key, self.selected, count) {
            self.select(next, cx);
            cx.stop_propagation();
            return;
        }

        match key {
            "enter" if self.pending_delete.is_some() => self.confirm_delete(window, cx),
            "enter" => self.open(self.selected.unwrap_or(0), cx),
            "escape" if self.pending_delete.is_some() => {
                self.pending_delete = None;
                cx.notify();
            }
            _ => return,
        }

        cx.stop_propagation();
    }

    fn row(&self, index: usize, name: SharedString, cx: &mut Context<Self>) -> AnyElement {
        if self.pending_delete.as_ref() == Some(&name) {
            return confirm_row(
                "environment-delete",
                "Delete environment?",
                "Delete",
                ("Confirm deletion (Enter)", "Cancel deletion (Escape)"),
                cx.listener(|this, _, window, cx| this.confirm_delete(window, cx)),
                cx.listener(|this, _, window, cx| this.cancel_delete(window, cx)),
                cx,
            )
            .id(("environment-row", index))
            .debug_selector(move || format!("environment-row-{index}"))
            .into_any_element();
        }

        let theme = cx.theme();
        let selected = self.selected == Some(index);
        let active = self.environments.read(cx).active() == Some(&name);
        let view = cx.entity().downgrade();
        let focus = self.focus.clone();

        let (icon_name, a11y, tip) = if active {
            (
                IconName::CircleCheck,
                format!("Stop using {name}"),
                "Active environment. Click to stop using it.",
            )
        } else {
            (
                IconName::Check,
                format!("Set {name} as active"),
                "Set as active environment",
            )
        };
        let active_button = Button::new(("toggle-active-environment", index))
            .debug_selector(move || format!("toggle-active-environment-{index}"))
            .ghost()
            .xsmall()
            .icon(
                Icon::new(icon_name)
                    .size_3p5()
                    .when(active, |icon| icon.text_color(theme.success)),
            )
            .accessibility_label(a11y)
            .tooltip(tip)
            .on_click(cx.listener({
                let name = name.clone();
                move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_active(name.clone(), cx);
                }
            }));

        let content = row_box(selected, cx)
            .child(
                Icon::new(IconName::Globe)
                    .size(rems(0.875))
                    .flex_none()
                    .text_color(theme.muted_foreground),
            )
            .child(div().flex_1().min_w_0().text_ellipsis().child(name.clone()))
            .child(
                div()
                    .flex_none()
                    .when(!active, |this| {
                        this.invisible()
                            .group_hover("environment-row", |this| this.visible())
                    })
                    .child(active_button),
            );

        sidebar_row(
            ("environment-row", index),
            move || format!("environment-row-{index}"),
            content,
            &self.focus,
            cx.listener(move |this, _, _, cx| this.open(index, cx)),
            cx.listener(move |this, _, _, cx| this.select(index, cx)),
        )
        .group("environment-row")
        .context_menu(move |menu, _, _| {
            let toggle = if active {
                "Stop Using"
            } else {
                "Set as Active"
            };
            menu.action_context(focus.clone())
                .item(menu_item("Open", &view, &name, |_, name, _, cx| {
                    cx.emit(EnvironmentPanelEvent::Open(name))
                }))
                .item(menu_item(toggle, &view, &name, |this, name, _, cx| {
                    this.toggle_active(name, cx)
                }))
                .item(deferred_menu_item(
                    "Rename",
                    &view,
                    &name,
                    |_, name, _, cx| cx.emit(EnvironmentPanelEvent::Rename(name)),
                ))
                .separator()
                .item(deferred_menu_item(
                    "Delete Environment",
                    &view,
                    &name,
                    |this, name, window, cx| {
                        this.pending_delete = Some(name);
                        window.focus(&this.focus, cx);
                        cx.notify();
                    },
                ))
        })
        .into_any_element()
    }
}

impl Focusable for EnvironmentPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for EnvironmentPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let environments = self.environments.read(cx);
        let names = environments.names().to_vec();
        let error = environments.error().map(ToOwned::to_owned);

        v_flex()
            .debug_selector(|| "environments-sidebar".into())
            .size_full()
            .when_some(error, |this, error| this.child(error_banner(error, cx)))
            .child(
                v_flex()
                    .id("environments-list")
                    .flex_1()
                    .min_h_0()
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::on_key_down))
                    .overflow_y_scrollbar()
                    .when(names.is_empty(), |this| {
                        this.child(empty_state(
                            "No environments yet",
                            "Create one to share variables, such as a host or token, \
                             across collections.",
                            cx,
                        ))
                    })
                    .children(
                        names
                            .into_iter()
                            .enumerate()
                            .map(|(index, name)| self.row(index, name, cx)),
                    ),
            )
    }
}
