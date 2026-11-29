use std::path::Path;

use super::controls::VariableField;
use crate::{ui, variable_input::with_variables, variables::VariableScope};
use gpui_kit::base::SelectableText;
use gpui_kit::component::{
    button::*,
    checkbox::Checkbox,
    input::{Input, InputEvent, InputState},
    *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};
use request::{Field, FormPart};

struct FieldRow {
    enabled: bool,
    /// Whether the value is the path of a file to send.
    file: bool,
    key: VariableField,
    value: VariableField,
    description: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

/// Every row with a name, including those switched off, in table order.
pub(crate) struct FieldsChanged(pub Vec<Field>);

/// Asks for a file to send from a row, whose value input takes its path.
pub(crate) struct ChooseFile(pub Entity<InputState>);

/// Whether the cookie jar's Cookie header is switched on.
pub(crate) struct SendCookiesChanged(pub bool);

/// A request's editable key/value rows, including one trailing empty row.
pub(crate) struct RequestFields {
    id: &'static str,
    rows: Vec<FieldRow>,
    generated_headers: Vec<(SharedString, SharedString)>,
    /// The Cookie header that the cookie jar adds, shown after the generated
    /// headers, and whether it is sent.
    jar_cookies: Option<SharedString>,
    send_cookies: bool,
    focus: FocusHandle,
    scope: Entity<VariableScope>,
    /// Whether a row without a name is sent, as a query parameter `=value`
    /// is. Headers and metadata need a name.
    keyless_rows: bool,
    /// Whether a row can send a file instead of text, as in a multipart form.
    file_rows: bool,
}

impl EventEmitter<FieldsChanged> for RequestFields {}
impl EventEmitter<ChooseFile> for RequestFields {}
impl EventEmitter<SendCookiesChanged> for RequestFields {}

impl RequestFields {
    pub(crate) fn new(
        id: &'static str,
        values: &[Field],
        generated_headers: &[(String, String)],
        scope: Entity<VariableScope>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut fields = Self {
            id,
            rows: Vec::new(),
            generated_headers: generated_headers
                .iter()
                .map(|(name, value)| (name.clone().into(), value.clone().into()))
                .collect(),
            jar_cookies: None,
            send_cookies: true,
            focus: cx.focus_handle(),
            scope,
            keyless_rows: false,
            file_rows: false,
        };

        for field in values {
            fields.append_row(field, window, cx);
        }
        fields.append_row(&Field::new("", ""), window, cx);

        fields
    }

    pub(crate) fn with_keyless_rows(mut self) -> Self {
        self.keyless_rows = true;
        self
    }

    pub(crate) fn with_jar_cookies(mut self, cookies: Option<&str>, sent: bool) -> Self {
        self.jar_cookies = cookies.map(|cookies| cookies.to_owned().into());
        self.send_cookies = sent;
        self
    }

    /// The parts of a multipart form, whose rows can send files.
    pub(crate) fn multipart(
        id: &'static str,
        parts: &[FormPart],
        scope: Entity<VariableScope>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let values: Vec<_> = parts
            .iter()
            .map(|part| Field::new(part.name.clone(), part.value.clone()))
            .collect();
        let mut fields = Self::new(id, &values, &[], scope, window, cx).with_keyless_rows();
        fields.file_rows = true;

        for (row, part) in fields.rows.iter_mut().zip(parts) {
            row.file = part.file;
            if part.file {
                row.value.input.update(cx, |value, cx| {
                    value.set_placeholder("Choose a file", window, cx)
                });
            }
        }

        fields
    }

    /// Every row with a name, including those switched off, as
    /// `FieldsChanged` lists them.
    pub(crate) fn values(&self, cx: &App) -> Vec<Field> {
        self.rows
            .iter()
            .filter(|row| self.is_named(row, cx))
            .map(|row| Field {
                key: row.key.input.read(cx).value().to_string(),
                value: row.value.input.read(cx).value().to_string(),
                enabled: row.enabled,
                description: row.description.read(cx).value().to_string(),
            })
            .collect()
    }

    /// The rows that are sent as the parts of a multipart form.
    pub(crate) fn parts(&self, cx: &App) -> Vec<FormPart> {
        self.rows
            .iter()
            .filter(|row| self.is_sent(row, cx))
            .map(|row| FormPart {
                name: row.key.input.read(cx).value().to_string(),
                value: row.value.input.read(cx).value().to_string(),
                file: row.file,
            })
            .collect()
    }

    /// Store the paths of files inside `collection` relative to it, in every
    /// row that sends a file, including those that are not sent.
    pub(crate) fn relative_files(
        &mut self,
        collection: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for row in self.rows.iter().filter(|row| row.file) {
            let value = row.value.input.read(cx).value();
            if let Ok(relative) = Path::new(value.as_ref()).strip_prefix(collection) {
                let relative = relative.to_string_lossy().into_owned();
                row.value
                    .input
                    .update(cx, |input, cx| input.set_value(relative, window, cx));
            }
        }
    }

    /// Switch a row between text and a file. Its value no longer applies.
    fn set_file(&mut self, index: usize, file: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get_mut(index) else {
            return;
        };
        if row.file == file {
            return;
        }

        row.file = file;
        row.value.input.update(cx, |value, cx| {
            value.set_placeholder(if file { "Choose a file" } else { "Value" }, window, cx);
            value.set_value("", window, cx);
        });
        self.emit_change(cx);
    }

    /// Enabled rows with a name are sent.
    fn is_sent(&self, row: &FieldRow, cx: &App) -> bool {
        row.enabled && self.is_named(row, cx)
    }

    /// Whether a row has a name. With `keyless_rows`, any row with a key or a
    /// value has, as the URL's query keeps them.
    fn is_named(&self, row: &FieldRow, cx: &App) -> bool {
        let key = row.key.input.read(cx).value();

        if self.keyless_rows {
            !key.is_empty() || !row.value.input.read(cx).value().is_empty()
        } else {
            !key.trim().is_empty()
        }
    }

    pub(crate) fn set_generated_headers(
        &mut self,
        headers: &[(String, String)],
        cx: &mut Context<Self>,
    ) {
        if self.generated_headers.len() == headers.len()
            && self
                .generated_headers
                .iter()
                .zip(headers)
                .all(|((name, value), (key, text))| name.as_ref() == key && value.as_ref() == text)
        {
            return;
        }

        self.generated_headers = headers
            .iter()
            .map(|(name, value)| (name.clone().into(), value.clone().into()))
            .collect();
        cx.notify();
    }

    pub(crate) fn set_jar_cookies(&mut self, cookies: Option<&str>, cx: &mut Context<Self>) {
        if self.jar_cookies.as_deref() == cookies {
            return;
        }

        self.jar_cookies = cookies.map(|cookies| cookies.to_owned().into());
        cx.notify();
    }

    /// Show `values` in the rows that are sent, as when the URL's query
    /// changed. Disabled and empty rows stay; other rows are updated, added
    /// before the empty row or removed to match.
    pub(crate) fn set_values(
        &mut self,
        values: &[(String, String)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut values = values.iter();
        let mut index = 0;

        while index < self.rows.len() {
            let row = &self.rows[index];
            if !self.is_sent(row, cx) {
                index += 1;
                continue;
            }

            let Some((key, value)) = values.next() else {
                self.rows.remove(index);
                continue;
            };

            for (input, text) in [(&row.key.input, key), (&row.value.input, value)] {
                if input.read(cx).value() != text.as_str() {
                    input.update(cx, |input, cx| input.set_value(text.clone(), window, cx));
                }
            }
            index += 1;
        }

        for (key, value) in values {
            let row = self.new_row(&Field::new(key.clone(), value.clone()), window, cx);
            let empty = self.rows.len().saturating_sub(1);
            self.rows.insert(empty, row);
        }

        cx.notify();
    }

    fn append_row(&mut self, field: &Field, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.new_row(field, window, cx);
        self.rows.push(row);
    }

    fn new_row(&mut self, field: &Field, window: &mut Window, cx: &mut Context<Self>) -> FieldRow {
        let key = VariableField::new("Key", field.key.clone(), self.scope.clone(), window, cx);
        let value =
            VariableField::new("Value", field.value.clone(), self.scope.clone(), window, cx);
        let description = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Description")
                .default_value(field.description.clone())
        });
        let mut subscriptions: Vec<_> = [&key, &value]
            .into_iter()
            .map(|field| {
                field.on_change_in(window, cx, |this, _, window, cx| {
                    if this.rows.last().is_some_and(|row| {
                        !row.key.input.read(cx).value().is_empty()
                            || !row.value.input.read(cx).value().is_empty()
                    }) {
                        this.append_row(&Field::new("", ""), window, cx);
                    }

                    this.emit_change(cx);
                })
            })
            .collect();
        subscriptions.push(
            cx.subscribe(&description, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.emit_change(cx);
                }
            }),
        );

        FieldRow {
            enabled: field.enabled,
            file: false,
            key,
            value,
            description,
            _subscriptions: subscriptions,
        }
    }

    fn emit_change(&self, cx: &mut Context<Self>) {
        cx.emit(FieldsChanged(self.values(cx)));
        cx.notify();
    }
}

impl Render for RequestFields {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = self.id;
        let view = cx.entity().downgrade();

        ui::kv_frame(cx)
            .id(id)
            .debug_selector(move || format!("{id}-table"))
            .track_focus(&self.focus)
            .child(ui::kv_header(true, &["Key", "Value", "Description"], cx))
            .children(
                self.generated_headers
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone(), false))
                    .chain(
                        self.jar_cookies
                            .clone()
                            .map(|cookies| ("Cookie".into(), cookies, true)),
                    )
                    .enumerate()
                    .map(|(index, (name, value, jar_cookies))| {
                        h_flex()
                            .id(if jar_cookies {
                                "jar-cookies".into()
                            } else {
                                format!("generated-header-{name}")
                            })
                            .debug_selector(move || format!("headers-generated-row-{index}"))
                            .min_h_8()
                            // Each cell spans the row, which a wrapped value can
                            // make taller, so the column lines do too.
                            .items_stretch()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .capture_any_mouse_down(cx.listener(
                                |this, event: &MouseDownEvent, window, cx| {
                                    if event.button == MouseButton::Left {
                                        window.focus(&this.focus, cx);
                                        cx.notify();
                                    }
                                },
                            ))
                            .on_mouse_move(ui::repaint_on_drag(cx))
                            .child(
                                div()
                                    .w_9()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    // The other generated headers are always sent.
                                    .when(jar_cookies, |this| {
                                        this.child(
                                            Checkbox::new("send-cookies")
                                                .debug_selector(|| "headers-send-cookies".into())
                                                .accessibility_label(
                                                    "Send cookies from the cookie jar",
                                                )
                                                .checked(self.send_cookies)
                                                .on_click(cx.listener(
                                                    |this, sent: &bool, _, cx| {
                                                        this.send_cookies = *sent;
                                                        cx.emit(SendCookiesChanged(*sent));
                                                        cx.notify();
                                                    },
                                                )),
                                        )
                                    }),
                            )
                            .children(
                                [
                                    ("key", name),
                                    ("value", value),
                                    (
                                        "description",
                                        SharedString::from(if jar_cookies {
                                            "From the cookie jar"
                                        } else {
                                            "Auto-generated"
                                        }),
                                    ),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(
                                    |(column_index, (column, text))| {
                                        v_flex()
                                            .debug_selector(move || {
                                                format!("headers-generated-{column}-{index}")
                                            })
                                            .flex_1()
                                            .min_w_0()
                                            .justify_center()
                                            .px_2()
                                            .py_1()
                                            .when(column != "description", |cell| cell.border_r_1())
                                            .border_color(cx.theme().border)
                                            .cursor_text()
                                            // Generated headers are read-only.
                                            .text_color(cx.theme().muted_foreground)
                                            .child(
                                                SelectableText::new(column, text).document_order(
                                                    (index * 3 + column_index) as u64,
                                                ),
                                            )
                                    },
                                ),
                            )
                    }),
            )
            .children(self.rows.iter().enumerate().map(|(index, row)| {
                let populated = !row.key.input.read(cx).value().is_empty()
                    || !row.value.input.read(cx).value().is_empty();
                let file = row.file;
                let view = view.clone();

                ui::kv_row(("request-field", row.key.input.entity_id()), cx)
                    .group("request-field-row")
                    .child(div().w_9().flex_none().flex().justify_center().when(
                        populated,
                        |this| {
                            this.child(
                                Checkbox::new("enabled")
                                    .debug_selector(move || format!("{id}-enabled-{index}"))
                                    .accessibility_label(format!("Enable {id} row {}", index + 1))
                                    .checked(row.enabled)
                                    .on_click(cx.listener(move |this, enabled, _, cx| {
                                        this.rows[index].enabled = *enabled;
                                        this.emit_change(cx);
                                    })),
                            )
                        },
                    ))
                    .children(
                        [
                            ("key", &row.key.input, Some(&row.key.completion)),
                            ("value", &row.value.input, Some(&row.value.completion)),
                            ("description", &row.description, None),
                        ]
                        .map(|(column, input, completion)| {
                            let field = Input::new(input)
                                .small()
                                .appearance(false)
                                .aria_label(format!("{id} {column} {}", index + 1));

                            h_flex()
                                .relative()
                                .debug_selector(move || format!("{id}-{column}-{index}"))
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .when(column != "description", |cell| cell.border_r_1())
                                .border_color(cx.theme().border)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .when(column == "description" && populated, |input| {
                                            input.pr_7()
                                        })
                                        .child(match completion {
                                            Some(completion) => {
                                                with_variables(completion, field).into_any_element()
                                            }
                                            None => field.into_any_element(),
                                        }),
                                )
                                // Whether the part sends text or a file.
                                .when(column == "key" && self.file_rows, |cell| {
                                    let view = view.clone();
                                    let button = ui::dropdown_button(
                                        "part-type",
                                        if file { "File" } else { "Text" },
                                    )
                                    .debug_selector(move || format!("{id}-type-{index}"))
                                    .mr_1()
                                    .accessibility_label(format!(
                                        "{id} row {} sends {}",
                                        index + 1,
                                        if file { "a file" } else { "text" }
                                    ));

                                    cell.child(ui::choice_menu(
                                        button,
                                        vec![(false, "Text".into()), (true, "File".into())],
                                        Some(file),
                                        move |option, window, cx| {
                                            let _ = view.update(cx, |view, cx| {
                                                view.set_file(index, option, window, cx)
                                            });
                                        },
                                    ))
                                })
                                .when(column == "value" && file, |cell| {
                                    let input = input.clone();
                                    cell.child(
                                        Button::new("choose-file")
                                            .debug_selector(move || {
                                                format!("{id}-choose-file-{index}")
                                            })
                                            .ghost()
                                            .small()
                                            .mr_1()
                                            .icon(IconName::FolderOpen)
                                            .accessibility_label("Choose a file")
                                            .tooltip("Choose a file")
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                cx.emit(ChooseFile(input.clone()));
                                            })),
                                    )
                                })
                                .when(column == "description" && populated, |cell| {
                                    cell.child(ui::kv_remove_button(
                                        "remove-row",
                                        format!("{id}-remove-{index}"),
                                        "Remove row",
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
