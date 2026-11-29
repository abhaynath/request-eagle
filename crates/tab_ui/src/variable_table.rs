use std::collections::HashSet;

use gpui_kit::component::{
    button::Toggle,
    input::{Input, InputEvent, InputState},
    *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::ui;

struct VariableRow {
    name: Entity<InputState>,
    value: Entity<InputState>,
    /// The value stays masked until revealed. Requests send it as it is.
    secret: bool,
    /// Contains the focus while the Secure toggle has it, so that keyboard
    /// focus can reveal the toggle that otherwise shows only on hover.
    secret_focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

/// The rows with a name, in table order, and the names of the secret ones.
pub(crate) struct VariablesChanged(pub Vec<(String, String)>, pub HashSet<String>);

/// Editable collection or environment variables, including one trailing empty row.
pub(crate) struct VariableTable {
    /// Debug selectors are `{prefix}-table`, `{prefix}-{name_column}-{row}`,
    /// `{prefix}-value-{row}`, `{prefix}-secret-{row}` and `{prefix}-remove-{row}`.
    prefix: &'static str,
    name_column: &'static str,
    /// Whether rows show the toggle that makes a variable secret.
    secret_toggle: bool,
    rows: Vec<VariableRow>,
}

impl EventEmitter<VariablesChanged> for VariableTable {}

impl VariableTable {
    /// When `secrets` is `Some`, rows can be marked secret and names in the set
    /// start masked.
    pub(crate) fn new(
        prefix: &'static str,
        name_column: &'static str,
        variables: &[(String, String)],
        secrets: Option<&HashSet<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut table = Self {
            prefix,
            name_column,
            secret_toggle: secrets.is_some(),
            rows: Vec::new(),
        };

        for (name, value) in variables {
            let secret = secrets.is_some_and(|secrets| secrets.contains(name));
            table.append_row(name, value, secret, window, cx);
        }
        table.append_row("", "", false, window, cx);

        table
    }

    fn append_row(
        &mut self,
        name: &str,
        value: &str,
        secret: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Add variable")
                .default_value(name.to_owned())
        });
        let value = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Value")
                .default_value(value.to_owned())
                .masked(secret)
        });
        let subscriptions = [&name, &value]
            .into_iter()
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        if this.rows.last().is_some_and(|row| !row.is_empty(cx)) {
                            this.append_row("", "", false, window, cx);
                        }

                        this.emit_change(cx);
                    }
                })
            })
            .collect();

        self.rows.push(VariableRow {
            name,
            value,
            secret,
            secret_focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        });
    }

    fn set_secret(
        &mut self,
        index: usize,
        secret: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.rows.get_mut(index) else {
            return;
        };

        row.secret = secret;
        row.value
            .update(cx, |value, cx| value.set_masked(secret, window, cx));

        self.emit_change(cx);
    }

    fn emit_change(&self, cx: &mut Context<Self>) {
        let mut variables = Vec::new();
        let mut secrets = HashSet::new();

        for row in &self.rows {
            let name = row.name.read(cx).value().trim().to_owned();
            if name.is_empty() {
                continue;
            }

            if row.secret {
                secrets.insert(name.clone());
            }

            variables.push((name, row.value.read(cx).value().to_string()));
        }

        cx.emit(VariablesChanged(variables, secrets));
        cx.notify();
    }
}

impl VariableRow {
    fn is_empty(&self, cx: &App) -> bool {
        self.name.read(cx).value().is_empty() && self.value.read(cx).value().is_empty()
    }
}

impl Render for VariableTable {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (prefix, name_column) = (self.prefix, self.name_column);
        let secret_toggle = self.secret_toggle;

        ui::kv_frame(cx)
            .debug_selector(move || format!("{prefix}-table"))
            .child(ui::kv_header(false, &["Variable", "Value"], cx))
            .children(self.rows.iter().enumerate().map(|(index, row)| {
                let populated = !row.is_empty(cx);
                let secret = row.secret;
                let show_secret_toggle = secret_toggle && (populated || secret);
                let secret_keyboard_focus = window.last_input_was_keyboard()
                    && row.secret_focus.contains_focused(window, cx);

                ui::kv_row(("variable", row.name.entity_id()), cx)
                    .group("variable-row")
                    .children(
                        [
                            ("name", name_column, &row.name),
                            ("value", "value", &row.value),
                        ]
                        .map(|(column, selector, input)| {
                            h_flex()
                                .relative()
                                .debug_selector(move || format!("{prefix}-{selector}-{index}"))
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .when(column == "name", |cell| cell.border_r_1())
                                .border_color(cx.theme().border)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .when(column == "value" && populated, |input| input.pr_7())
                                        .when(column == "name" && show_secret_toggle, |input| {
                                            input.pr(rems(5.5))
                                        })
                                        .child(
                                            Input::new(input)
                                                .small()
                                                .appearance(false)
                                                .aria_label(format!(
                                                    "Variable {column} {}",
                                                    index + 1
                                                ))
                                                .when(column == "value" && secret, |input| {
                                                    input.mask_toggle()
                                                }),
                                        ),
                                )
                                .when(column == "name" && show_secret_toggle, |cell| {
                                    cell.child(
                                        h_flex()
                                            .debug_selector(move || {
                                                format!("{prefix}-secret-{index}")
                                            })
                                            .absolute()
                                            .right_1()
                                            .top_0()
                                            .h_full()
                                            .track_focus(&row.secret_focus)
                                            .map(|toggle| {
                                                // Transparent rather than invisible, so that
                                                // the toggle stays a Tab stop.
                                                if secret_keyboard_focus {
                                                    toggle.opacity(1.)
                                                } else {
                                                    toggle
                                                        .opacity(0.)
                                                        .group_hover("variable-row", |toggle| {
                                                            toggle.opacity(0.5)
                                                        })
                                                        .hover(|toggle| toggle.opacity(1.))
                                                }
                                            })
                                            .child(
                                                Toggle::new("secret-variable")
                                                    .small()
                                                    .gap_1()
                                                    .px_1()
                                                    .checked(secret)
                                                    .icon(if secret {
                                                        gpui_kit::assets::IconName::Lock
                                                    } else {
                                                        gpui_kit::assets::IconName::LockOpen
                                                    })
                                                    .label("Secure")
                                                    .tooltip(if secret {
                                                        "Show the value as plain text"
                                                    } else {
                                                        "Hide the value on screen"
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, checked: &bool, window, cx| {
                                                            this.set_secret(
                                                                index, *checked, window, cx,
                                                            )
                                                        },
                                                    )),
                                            ),
                                    )
                                })
                                .when(column == "value" && populated, |cell| {
                                    cell.child(ui::kv_remove_button(
                                        "remove-variable",
                                        format!("{prefix}-remove-{index}"),
                                        "Remove variable",
                                        cx.listener(move |this, _, _, cx| {
                                            this.rows.remove(index);
                                            this.emit_change(cx);
                                        }),
                                    ))
                                })
                        }),
                    )
            }))
    }
}
