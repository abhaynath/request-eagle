use std::{sync::Arc, time::Duration};

use flow::{
    Block, BlockKind, BlockRun, BlockType, Connection, DisplayFormat, Field, Flow, StartInput,
    TemplateFormat,
};
use gpui_kit::base::input::DiagnosticSeverity;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState, Input, InputEvent, InputState},
    switch::Switch,
    v_flex,
};
use gpui_kit::{prelude::FluentBuilder as _, *};
use request_eagle_theme::method_label;
use serde_json::Value;

use super::{
    CreateHttpRequest, FlowEditor, blocks,
    editor::FlowRequest,
    picker, preview,
    run::{self, format_duration},
};

/// How long the FQL preview waits for typing to pause before evaluating.
const PREVIEW_DELAY: Duration = Duration::from_millis(150);

/// A setting of a block that an editor of the inspector changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Setting {
    Title,
    StartInput,
    Expression,
    Condition(usize),
    Variable(usize),
    Schema,
    Milliseconds,
    Text,
    Number,
    Date,
    Path,
    FieldKey(usize),
    FieldValue(usize),
    Item(usize),
    Template,
    Name,
    Output(usize),
    Note,
}

/// Lists of a block's settings that the inspector adds to and removes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum List {
    Variables,
    Conditions,
    Fields,
    Items,
    Outputs,
}

impl List {
    fn meta(self) -> (&'static str, Option<&'static str>, &'static str) {
        match self {
            Self::Variables => (
                "Variables",
                Some("Each is an input; FQL reads it by name, such as value1.body."),
                "Add variable",
            ),
            Self::Conditions => ("Conditions", None, "Add condition"),
            Self::Fields => (
                "Fields",
                Some(
                    "Each key is an input. Without a connection it holds its value, read as JSON when it is JSON.",
                ),
                "Add field",
            ),
            Self::Items => ("Items", None, "Add item"),
            Self::Outputs => (
                "Outputs",
                Some("What runs return under each name, such as from the CLI."),
                "Add output",
            ),
        }
    }
}

/// `(setting, label, placeholder, code_language, note)` for a block's primary editor.
type FieldSpec = (
    Setting,
    &'static str,
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
);

/// Static inspector descriptor for a block's primary editor, shared by
/// `build_inspector` and `render_inspector`.
fn primary_spec(kind: &BlockKind) -> Option<FieldSpec> {
    Some(match kind {
        BlockKind::Start { .. } => (
            Setting::StartInput,
            "Input",
            "{\"key\": \"value\"}",
            Some("json"),
            Some(
                "JSON the Start block sends when you run the flow here. Input that is not valid JSON is sent as text. The CLI can send other input.",
            ),
        ),
        BlockKind::Evaluate { .. } => (
            Setting::Expression,
            "Expression",
            "value1.body.items[status = 'active'].id",
            Some("text"),
            Some("FQL, the JSONata-based language of Postman Flows."),
        ),
        BlockKind::If { .. } => (
            Setting::Condition(0),
            "Condition",
            "value1.http.status = 200",
            Some("text"),
            Some("Data goes out of Then when this is true, of Else otherwise."),
        ),
        BlockKind::Validate { .. } => (
            Setting::Schema,
            "JSON Schema",
            "{\"type\": \"object\"}",
            Some("json"),
            None,
        ),
        BlockKind::Delay { .. } => (
            Setting::Milliseconds,
            "Milliseconds",
            "Milliseconds",
            None,
            None,
        ),
        BlockKind::String { .. } => (Setting::Text, "Value", "Text", Some("text"), None),
        BlockKind::Number { .. } => (Setting::Number, "Value", "0", None, None),
        BlockKind::Date { .. } => (
            Setting::Date,
            "ISO 8601 date",
            "2024-05-01T09:30:00Z",
            None,
            None,
        ),
        BlockKind::Select { .. } => (
            Setting::Path,
            "Path",
            "body.items.0.id",
            None,
            Some(
                "Dotted keys and list indexes, such as body.items.0.id. Empty selects everything.",
            ),
        ),
        BlockKind::Template { .. } => (
            Setting::Template,
            "Template",
            "Hello {{value1}}",
            Some("text"),
            Some("{{name}} fills in a variable; {{#list}}…{{/list}} repeats for each item."),
        ),
        BlockKind::SetVariable { .. } | BlockKind::GetVariable { .. } => {
            (Setting::Name, "Name", "Variable name", None, None)
        }
        BlockKind::Note { .. } => (
            Setting::Note,
            "Text",
            "Write a note",
            Some("text"),
            Some(
                "The first line is its heading. Drag its corner to frame blocks; they move with it.",
            ),
        ),
        _ => return None,
    })
}

/// Initial editor text for the block's primary setting.
fn primary_value(kind: &BlockKind) -> String {
    match kind {
        BlockKind::Start { input: s }
        | BlockKind::Evaluate { expression: s, .. }
        | BlockKind::If { condition: s, .. }
        | BlockKind::Validate { schema: s }
        | BlockKind::String { value: s }
        | BlockKind::Date { value: s }
        | BlockKind::Select { path: s }
        | BlockKind::Template { template: s, .. }
        | BlockKind::SetVariable { name: s }
        | BlockKind::GetVariable { name: s }
        | BlockKind::Note { text: s, .. } => s.clone(),
        BlockKind::Delay { milliseconds } => milliseconds.to_string(),
        BlockKind::Number { value } => value.to_string(),
        _ => String::new(),
    }
}

enum Editing {
    Line(Entity<InputState>),
    Code(Entity<EditorState>),
}

impl Editing {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            Self::Line(input) => input.focus_handle(cx),
            Self::Code(editor) => editor.focus_handle(cx),
        }
    }
}

/// The settings and last run of the selected block.
#[derive(Default)]
pub(super) struct Inspector {
    pub block: String,
    editors: Vec<(Setting, Editing)>,
    request_search: Option<Entity<InputState>>,
    /// The result of the block's FQL with the inputs of its last run.
    preview: Option<Result<String, String>>,
    /// Evaluates the preview away from the interface; replacing it drops
    /// a result that is out of date.
    preview_task: Option<Task<()>>,
    /// The inputs and outputs of the run shown: the last one, or one chosen
    /// in the run log.
    run: Option<Entity<EditorState>>,
    /// The run chosen in the run log, and how long into the flow's run it
    /// finished. Its data may have been let go to keep memory in check.
    chosen_run: Option<(Duration, Option<Arc<BlockRun>>)>,
    /// The saved requests are listed to choose another.
    choosing_request: bool,
    /// Settings whose text cannot apply, such as a number that is not one.
    /// The block keeps its previous value until they are fixed.
    pub errors: Vec<(Setting, String)>,
    /// How a Start block's inline input is read, so malformed JSON or plain
    /// text is pointed out beside its editor.
    start_input: Option<StartInput>,
    _subscriptions: Vec<Subscription>,
}

impl Inspector {
    pub fn contains_focus(&self, window: &Window, cx: &App) -> bool {
        self.editors
            .iter()
            .any(|(_, editor)| editor.focus_handle(cx).contains_focused(window, cx))
            || self
                .request_search
                .as_ref()
                .is_some_and(|search| search.focus_handle(cx).is_focused(window))
    }

    fn editor(&self, setting: Setting) -> Option<&Editing> {
        self.editors
            .iter()
            .find(|(candidate, _)| *candidate == setting)
            .map(|(_, editor)| editor)
    }
}

impl FlowEditor {
    fn inspector_for(&mut self, id: &str) -> Option<&mut Inspector> {
        self.inspector
            .as_mut()
            .filter(|inspector| inspector.block == id)
    }

    /// Show the settings of the selected block, when one block is selected.
    pub(super) fn sync_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.selection.as_slice() {
            [id] if self.inspector.as_ref().is_some_and(|i| i.block == *id) => {}
            [id] => {
                let id = id.clone();
                self.inspector = Some(self.build_inspector(&id, window, cx));
                self.update_preview(&id, cx);
                // The inspector may open over the block.
                self.pending_reveal = Some(id);
            }
            _ => self.inspector = None,
        }
    }

    /// Show a run chosen in the run log in the inspector of its block.
    pub(super) fn show_run(
        &mut self,
        id: &str,
        run: Arc<BlockRun>,
        at: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = Some(self.run_view(&run, window, cx));
        if let Some(inspector) = self.inspector_for(id) {
            inspector.run = view;
            inspector.chosen_run = Some((at, Some(run)));
        }
        cx.notify();
    }

    /// Show that the data of a run chosen in the run log was let go.
    pub(super) fn show_released(&mut self, id: &str, at: Duration, cx: &mut Context<Self>) {
        if let Some(inspector) = self.inspector_for(id) {
            inspector.run = None;
            inspector.chosen_run = Some((at, None));
        }
        cx.notify();
    }

    /// Show the latest run in the inspector.
    pub(super) fn refresh_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.inspector.as_ref().map(|i| i.block.clone()) else {
            return;
        };

        let run = self.last_run_view(&id, window, cx);
        if let Some(inspector) = &mut self.inspector {
            inspector.run = run;
            inspector.chosen_run = None;
        }
        self.update_preview(&id, cx);
    }

    /// Edit the selected block's title.
    pub(super) fn focus_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Editing::Line(title)) = self
            .inspector
            .as_ref()
            .and_then(|inspector| inspector.editor(Setting::Title))
        {
            title.update(cx, |title, cx| {
                title.select_all(window, cx);
                title.focus(window, cx);
            });
        }
        cx.notify();
    }

    fn build_inspector(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Inspector {
        let mut inspector = Inspector {
            block: id.to_owned(),
            ..Inspector::default()
        };
        let Some(block) = self.flow.block(id).cloned() else {
            return inspector;
        };

        // An HTTP Request block goes by its request's name until titled.
        let untitled = self.block_title(
            &Block {
                title: None,
                ..block.clone()
            },
            cx,
        );
        let mut specs: Vec<(Setting, String, &str, Option<&'static str>)> = vec![(
            Setting::Title,
            block.title.clone().unwrap_or_default(),
            &untitled,
            None,
        )];
        fn push_list(
            specs: &mut Vec<(Setting, String, &str, Option<&'static str>)>,
            items: &[String],
            setting: fn(usize) -> Setting,
            placeholder: &'static str,
            lang: Option<&'static str>,
        ) {
            specs.extend(
                items
                    .iter()
                    .enumerate()
                    .map(|(i, s)| (setting(i), s.clone(), placeholder, lang)),
            );
        }

        if let Some(variables) = block.kind.variables() {
            push_list(
                &mut specs,
                variables,
                Setting::Variable,
                "Variable name",
                None,
            );
        }

        if let Some((setting, _, placeholder, language, _)) = primary_spec(&block.kind) {
            specs.push((setting, primary_value(&block.kind), placeholder, language));
        }

        match &block.kind {
            BlockKind::HttpRequest { .. } => {
                let search =
                    cx.new(|cx| InputState::new(window, cx).placeholder("Search saved requests"));
                inspector._subscriptions.push(cx.subscribe(
                    &search,
                    |_, _, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Change) {
                            cx.notify();
                        }
                    },
                ));
                inspector.request_search = Some(search);
            }
            BlockKind::Condition { conditions, .. } => {
                push_list(
                    &mut specs,
                    conditions,
                    Setting::Condition,
                    "value1 > 10",
                    Some("text"),
                );
            }
            BlockKind::Record { fields } => {
                for (i, field) in fields.iter().enumerate() {
                    specs.push((Setting::FieldKey(i), field.key.clone(), "Key", None));
                    specs.push((
                        Setting::FieldValue(i),
                        field.value.clone(),
                        "Default value",
                        None,
                    ));
                }
            }
            BlockKind::List { items } => {
                push_list(&mut specs, items, Setting::Item, "Default value", None)
            }
            BlockKind::Output { names } => {
                push_list(&mut specs, names, Setting::Output, "Output name", None)
            }
            _ => {}
        }

        for (setting, value, placeholder, language) in specs {
            match language {
                None => {
                    let input = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(placeholder.to_owned())
                            .default_value(value)
                    });
                    inspector._subscriptions.push(subscribe_setting(
                        &input,
                        id,
                        setting,
                        |input: &InputState| input.value().to_string(),
                        cx,
                    ));
                    inspector.editors.push((setting, Editing::Line(input)));
                }
                Some(language) => {
                    let editor = cx.new(|cx| {
                        EditorState::new(window, cx)
                            .language(language.to_owned())
                            .line_number(false)
                            .folding(false)
                            .soft_wrap(true)
                            .placeholder(placeholder.to_owned())
                            .default_value(value)
                    });
                    inspector._subscriptions.push(subscribe_setting(
                        &editor,
                        id,
                        setting,
                        |editor: &EditorState| editor.value().to_string(),
                        cx,
                    ));
                    inspector.editors.push((setting, Editing::Code(editor)));
                }
            }
        }

        if let BlockKind::Start { input } = &block.kind {
            sync_start_input(&mut inspector, input, cx);
        }

        inspector.run = self.last_run_view(id, window, cx);
        inspector
    }

    fn last_run_view(
        &self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<EditorState>> {
        let run = self.run.blocks.get(id)?.last.clone()?;
        Some(self.run_view(&run, window, cx))
    }

    /// A read-only view of what a run sent and received.
    fn run_view(
        &self,
        run: &BlockRun,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<EditorState> {
        let object = |values: &[(String, Arc<Value>)]| -> Value {
            values
                .iter()
                .map(|(name, value)| (name.clone(), (**value).clone()))
                .collect::<serde_json::Map<_, _>>()
                .into()
        };
        // What a block sent matters most, so it comes first. Large responses
        // would make the view slow to lay out.
        let shown = serde_json::Map::from_iter([
            ("outputs".to_owned(), object(&run.outputs)),
            ("inputs".to_owned(), object(&run.inputs)),
        ]);
        let text = preview::json(&Value::Object(shown), true, 256 * 1024);

        cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .language("json")
                .line_number(false)
                .soft_wrap(true)
                .default_value(text);
            editor.set_readonly(true, cx);
            editor
        })
    }

    /// Evaluate the block's FQL with the inputs of its last run, or check
    /// that it parses when it has not run. Evaluating a large input takes a
    /// while, so it happens in the background once typing pauses.
    fn update_preview(&mut self, id: &str, cx: &mut Context<Self>) {
        let job = self.preview_input(id);
        let Some(inspector) = self.inspector_for(id) else {
            return;
        };

        inspector.preview_task = None;
        let (expression, input) = match job {
            None => {
                inspector.preview = None;
                return;
            }
            Some(Err(error)) => {
                inspector.preview = Some(Err(error));
                return;
            }
            Some(Ok(job)) => job,
        };

        let id = id.to_owned();
        inspector.preview_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PREVIEW_DELAY).await;
            let preview = cx
                .background_spawn(async move {
                    match expression.evaluate(Some(&input), &fql::Bindings::default()) {
                        Ok(Some(value)) => Ok(preview::pretty(&value)),
                        Ok(None) => Ok("undefined".to_owned()),
                        Err(error) => Err(error.to_string()),
                    }
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                if let Some(inspector) = this.inspector_for(&id) {
                    inspector.preview = Some(preview);
                    cx.notify();
                }
            });
        }));
    }

    /// The block's parsed FQL and the variables of its last run, or why it
    /// does not parse. Nothing when it has no FQL or has not run.
    fn preview_input(&self, id: &str) -> Option<Result<(fql::Expression, Value), String>> {
        let block = self.flow.block(id)?;
        let source = match &block.kind {
            BlockKind::Evaluate { expression, .. } => expression,
            BlockKind::If { condition, .. } => condition,
            _ => return None,
        };
        if source.trim().is_empty() {
            return None;
        }

        let expression = match fql::Expression::parse(source) {
            Ok(expression) => expression,
            Err(error) => return Some(Err(error.to_string())),
        };
        let run = self.run.blocks.get(id)?.last.as_ref()?;
        let input = Value::Object(
            run.inputs
                .iter()
                .filter(|(name, _)| {
                    block
                        .kind
                        .variables()
                        .is_some_and(|variables| variables.contains(name))
                })
                .map(|(name, value)| (name.clone(), (**value).clone()))
                .collect(),
        );

        Some(Ok((expression, input)))
    }

    /// Change one setting of a block from its editor.
    pub(super) fn apply_setting(
        &mut self,
        id: &str,
        setting: Setting,
        value: String,
        cx: &mut Context<Self>,
    ) {
        let key = Some(format!("{id}:{setting:?}"));
        let id = id.to_owned();
        let error = invalid(&self.flow, &id, setting, &value);

        if let Some(inspector) = self.inspector_for(&id) {
            inspector.errors.retain(|(other, _)| *other != setting);
            if let Some(error) = &error {
                inspector.errors.push((setting, error.clone()));
            }
        }
        if error.is_some() {
            cx.notify();
            return;
        }

        self.edit(key, |flow| apply(flow, &id, setting, value), cx);
        if setting == Setting::StartInput {
            if let Some(BlockKind::Start { input }) = self.flow.block(&id).map(|b| &b.kind) {
                let input = input.clone();
                if let Some(inspector) = self.inspector_for(&id) {
                    sync_start_input(inspector, &input, cx);
                }
            }
        } else if matches!(
            setting,
            Setting::Expression | Setting::Condition(_) | Setting::Variable(_)
        ) {
            self.update_preview(&id, cx);
        }
    }

    pub(super) fn set_kind(
        &mut self,
        id: &str,
        change: impl FnOnce(&mut BlockKind),
        cx: &mut Context<Self>,
    ) {
        let id = id.to_owned();
        self.request_info.clear();
        self.edit(
            None,
            |flow| {
                if let Some(block) = flow.block_mut(&id) {
                    change(&mut block.kind);
                }
            },
            cx,
        );
    }

    /// Add an entry to one of a block's lists, or remove one, keeping the
    /// connections of the ports that remain.
    fn change_list(
        &mut self,
        id: &str,
        list: List,
        remove: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = id.to_owned();
        self.edit(None, |flow| change_list(flow, &id, list, remove), cx);
        self.inspector = None;
        self.sync_inspector(window, cx);
    }

    pub(super) fn render_inspector(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let panel = v_flex()
            .id("flow-inspector")
            .debug_selector(|| "flow-inspector".into())
            .size_full()
            .border_l_1()
            .border_color(theme.border)
            .bg(theme.background)
            .overflow_y_scroll()
            .p_3()
            .gap_3();

        if let Some(connection) = &self.selected_connection {
            return Some(self.render_connection_inspector(panel, connection, cx));
        }

        if self.selection.len() > 1 {
            return Some(
                panel
                    .child(section_title(&format!("{} blocks", self.selection.len())))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("flow-duplicate-selection")
                                    .label("Duplicate")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.duplicate(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("flow-delete-selection")
                                    .danger()
                                    .label("Delete")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.delete_selection(window, cx)
                                    })),
                            ),
                    )
                    .into_any_element(),
            );
        }

        let inspector = self.inspector.as_ref()?;
        let (index, block) = self
            .flow
            .blocks
            .iter()
            .enumerate()
            .find(|(_, block)| block.id == inspector.block)?;
        let block_type = block.kind.block_type();
        let id = block.id.clone();

        let field = |setting: Setting| -> Option<AnyElement> {
            match inspector.editor(setting)? {
                Editing::Line(input) => Some(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(Input::new(input))
                        .children(
                            inspector
                                .errors
                                .iter()
                                .find(|(other, _)| *other == setting)
                                .map(|(_, error)| {
                                    div()
                                        .text_xs()
                                        .text_color(theme.danger)
                                        .child(error.clone())
                                }),
                        )
                        .into_any_element(),
                ),
                Editing::Code(editor) => Some(
                    code_editor_box(
                        code_height(setting, &editor.read(cx).value()),
                        Editor::new(editor).text_sm(),
                        cx,
                    )
                    .into_any_element(),
                ),
            }
        };
        let simple_list = |list: List, len: usize, setting: fn(usize) -> Setting| {
            list_section(&id, list, len, |i, r| list_row(field(setting(i)), r), cx)
        };

        let mut panel = panel
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Icon::default()
                            .path(blocks::icon(block_type))
                            .size_4()
                            .text_color(blocks::color(block_type, cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(block_type.name()),
                    )
                    .child(delete_button("flow-delete-block", "Delete block", cx)),
            )
            .child(muted_note(block_type.description(), cx))
            // A Note's first line is its heading, so it needs no title.
            .when(block_type != BlockType::Note, |this| {
                this.child(labeled("Title", field(Setting::Title)))
            });

        if let Some(variables) = block.kind.variables() {
            panel = panel.child(simple_list(
                List::Variables,
                variables.len(),
                Setting::Variable,
            ));
        }

        if let Some((setting, label, _, _, note)) = primary_spec(&block.kind) {
            let notice = (setting == Setting::StartInput)
                .then(|| inspector.start_input.as_ref().and_then(start_input_notice))
                .flatten();
            let show_preview = matches!(setting, Setting::Expression | Setting::Condition(_));
            panel = panel
                .child(
                    labeled(label, field(setting))
                        .when_some(notice, |this, notice| {
                            this.child(
                                div()
                                    .debug_selector(|| "flow-start-input-notice".into())
                                    .text_xs()
                                    .text_color(theme.warning)
                                    .child(notice),
                            )
                        })
                        .when_some(note, |this, note| this.child(muted_note(note, cx))),
                )
                .when(show_preview, |this| {
                    this.children(self.preview_element(inspector, cx))
                });
        }

        panel = match &block.kind {
            BlockKind::HttpRequest { request } => panel
                .when(blocks::http_runs_on_start_at(&self.flow, index), |this| {
                    this.child(auto_start_hint(cx))
                })
                .child(self.request_chooser(&id, request, inspector, cx)),
            BlockKind::Condition { conditions, .. } => panel.child(list_section(
                &id,
                List::Conditions,
                conditions.len(),
                |i, remove| {
                    v_flex()
                        .gap_1()
                        .child(list_row(
                            Some(
                                div()
                                    .text_xs()
                                    .child(format!("Condition {}", i + 1))
                                    .into_any_element(),
                            ),
                            remove,
                        ))
                        .children(field(Setting::Condition(i)))
                        .into_any_element()
                },
                cx,
            )),
            BlockKind::Display { format } => {
                let id = id.clone();
                panel.child(labeled(
                    "Format",
                    Some(toggle_group(
                        "display-format",
                        DisplayFormat::ALL.map(|option| (option, option.label())),
                        *format,
                        move |this, option, cx| {
                            this.set_kind(
                                &id,
                                |kind| {
                                    if let BlockKind::Display { format } = kind {
                                        *format = option;
                                    }
                                },
                                cx,
                            );
                            this.refresh_displays();
                        },
                        cx,
                    )),
                ))
            }
            BlockKind::Boolean { value } => {
                let id = id.clone();
                let checked = *value;
                panel.child(
                    Switch::new("flow-boolean")
                        .checked(checked)
                        .label(if checked { "True" } else { "False" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_kind(
                                &id,
                                |kind| {
                                    if let BlockKind::Boolean { value } = kind {
                                        *value = !*value;
                                    }
                                },
                                cx,
                            );
                        })),
                )
            }
            BlockKind::Record { fields } => panel.child(list_section(
                &id,
                List::Fields,
                fields.len(),
                |i, remove| {
                    list_row(
                        Some(
                            h_flex()
                                .gap_1()
                                .children(field(Setting::FieldKey(i)))
                                .children(field(Setting::FieldValue(i)))
                                .into_any_element(),
                        ),
                        remove,
                    )
                },
                cx,
            )),
            BlockKind::List { items } => {
                panel.child(simple_list(List::Items, items.len(), Setting::Item))
            }
            BlockKind::Template { format, .. } => {
                let id = id.clone();
                panel.child(labeled(
                    "Sends",
                    Some(toggle_group(
                        "template-format",
                        [
                            (TemplateFormat::Text, "Text"),
                            (TemplateFormat::Json, "JSON"),
                        ],
                        *format,
                        move |this, option, cx| {
                            this.set_kind(
                                &id,
                                |kind| {
                                    if let BlockKind::Template { format, .. } = kind {
                                        *format = option;
                                    }
                                },
                                cx,
                            );
                        },
                        cx,
                    )),
                ))
            }
            BlockKind::Output { names } => {
                panel.child(simple_list(List::Outputs, names.len(), Setting::Output))
            }
            _ => panel,
        };

        Some(
            panel
                .children(self.render_run_section(inspector, cx))
                .into_any_element(),
        )
    }

    fn render_connection_inspector(
        &self,
        panel: Stateful<Div>,
        connection: &Connection,
        cx: &Context<Self>,
    ) -> AnyElement {
        let endpoint = |prefix: &str, id: &str, port: &str| {
            let name = self
                .flow
                .block(id)
                .map(|block| self.block_title(block, cx))
                .unwrap_or_default();
            format!(
                "{prefix} {name} · {}",
                blocks::port_label(&port.to_owned().into())
            )
        };
        // What the connection carried last, if its output sent.
        let carried = self
            .run
            .blocks
            .get(&connection.from)
            .and_then(|status| status.outputs.get(&connection.output))
            .map(|value| preview::pretty(value));

        panel
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(section_title("Connection")))
                    .child(delete_button(
                        "flow-delete-connection",
                        "Delete connection",
                        cx,
                    )),
            )
            .child(
                v_flex()
                    .gap_1()
                    .text_sm()
                    .child(endpoint("From", &connection.from, &connection.output))
                    .child(endpoint("To", &connection.to, &connection.input)),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(section_title("Last value"))
                    .child(match carried {
                        Some(value) => mono_box("flow-connection-value", value, cx)
                            .max_h(rems(24.))
                            .overflow_hidden(),
                        None => muted_note("Nothing went through it in the last run.", cx),
                    }),
            )
            .into_any_element()
    }

    /// The run chosen in the run log, or the block's last run.
    fn render_run_section(&self, inspector: &Inspector, cx: &App) -> Option<Div> {
        let (at, shown) = inspector
            .chosen_run
            .as_ref()
            .map(|(at, run)| (Some(*at), run.clone()))
            .or_else(|| {
                let last = self.run.blocks.get(&inspector.block)?.last.clone()?;
                Some((None, Some(last)))
            })?;

        let title = match at {
            Some(at) => format!("Run at {:.3}s", at.as_secs_f64()),
            None => "Last run".to_owned(),
        };
        let details = match (shown, inspector.run.as_ref()) {
            // A run that arrived since the inspector opened shows once the flow's run ends.
            (Some(_), None) => return None,
            (Some(shown), Some(run)) => {
                v_flex()
                    .gap_1()
                    .child(run_summary(&shown, cx))
                    .child(code_editor_box(
                        rems(16.),
                        Editor::new(run).readonly(true).text_xs(),
                        cx,
                    ))
            }
            (None, _) => muted_note(
                "This run's data was let go to keep memory in check. Later runs keep theirs.",
                cx,
            )
            .debug_selector(|| "flow-run-released".into()),
        };

        Some(v_flex().gap_1().child(section_title(&title)).child(details))
    }

    fn preview_element(&self, inspector: &Inspector, cx: &App) -> Option<Div> {
        match inspector.preview.as_ref()? {
            Ok(result) => Some(
                v_flex()
                    .gap_1()
                    .child(section_title("Result with the last inputs"))
                    .child(mono_box("flow-fql-preview", result.clone(), cx)),
            ),
            Err(error) => Some(
                div()
                    .debug_selector(|| "flow-fql-error".into())
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(error.clone()),
            ),
        }
    }

    fn request_chooser(
        &self,
        id: &str,
        current: &str,
        inspector: &Inspector,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let chosen = (!current.is_empty())
            .then(|| FlowRequest::find(self.collections.read(cx), current))
            .flatten();

        // Once a request is chosen, the others are listed only to change it.
        let list = (chosen.is_none() || inspector.choosing_request).then(|| {
            let query = inspector
                .request_search
                .as_ref()
                .map(|search| search.read(cx).value().to_string())
                .unwrap_or_default();
            request_list(FlowRequest::all(self.collections.read(cx)), &query)
        });
        let no_saved_requests = matches!(list, Some(RequestList::NoSavedRequests));

        let toggle = chosen.is_some().then(|| {
            Button::new("flow-change-request")
                .debug_selector(|| "flow-change-request".into())
                .xsmall()
                .ghost()
                .label(if inspector.choosing_request {
                    "Cancel"
                } else {
                    "Change"
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(inspector) = &mut this.inspector {
                        inspector.choosing_request = !inspector.choosing_request;
                        if inspector.choosing_request
                            && let Some(search) = &inspector.request_search
                        {
                            search.update(cx, |search, cx| search.focus(window, cx));
                        }
                    }
                    cx.notify();
                }))
        });

        let summary = match &chosen {
            Some(request) => Some(
                v_flex()
                    .gap_1()
                    .p_2()
                    .rounded(theme.radius_tokens().md)
                    .bg(theme.muted)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(method_label(request.request.method.as_str(), cx))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(request.name.clone()),
                            ),
                    )
                    .child(muted_note(request.request.path.clone(), cx).text_ellipsis())
                    .child(muted_note(
                        match flow::request_variables(&request.request, &request.collection_auth) {
                            variables if variables.is_empty() => "No variables to fill".to_owned(),
                            variables => format!("Inputs: {}", variables.join(", ")),
                        },
                        cx,
                    )),
            ),
            None if !current.is_empty() || !no_saved_requests => {
                let (color, message) = if !current.is_empty() {
                    (theme.danger, "The chosen request is no longer saved.")
                } else {
                    (
                        theme.muted_foreground,
                        "Choose the saved request this block sends.",
                    )
                };
                Some(div().text_sm().text_color(color).child(message))
            }
            None => None,
        };

        let results = match list {
            Some(RequestList::NoMatches) => Some(
                v_flex()
                    .debug_selector(|| "flow-no-matching-requests".into())
                    .gap_1()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("No saved HTTP requests match.")
                    .child("Try a different name, URL, or collection."),
            ),
            Some(RequestList::Matches(matches)) => Some(v_flex().gap_px().children(
                matches.into_iter().enumerate().map(|(index, request)| {
                    let block = id.to_owned();
                    let request_id = request.id.clone();
                    picker::request_row(
                        "flow-request-option",
                        index,
                        request.id == current,
                        &request,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let request_id = request_id.clone();
                        this.set_kind(
                            &block,
                            |kind| {
                                if let BlockKind::HttpRequest { request } = kind {
                                    *request = request_id;
                                }
                            },
                            cx,
                        );
                        if let Some(inspector) = &mut this.inspector {
                            inspector.choosing_request = false;
                        }
                    }))
                }),
            )),
            _ => None,
        };

        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(section_title("Request")))
                    .children(toggle),
            )
            .children(summary)
            .when(no_saved_requests, |this| {
                this.child(self.empty_requests_guidance(cx))
            })
            .child(muted_note(
                "Success sends 2xx responses, Fail the others. Every variable of the request is an input; a connected value replaces its own.",
                cx,
            ))
            .when_some(results, |this, results| {
                this.children(
                    inspector
                        .request_search
                        .as_ref()
                        .map(|search| Input::new(search).prefix(IconName::Search)),
                )
                .child(results)
            })
            .into_any_element()
    }

    fn empty_requests_guidance(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();

        v_flex()
            .debug_selector(|| "flow-no-saved-requests".into())
            .gap_2()
            .p_3()
            .rounded(theme.radius_tokens().sm)
            .bg(theme.muted)
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child("No saved HTTP requests yet"),
                    )
                    .child(muted_note(
                        "Create an HTTP request and save it to a collection, then return here to choose it.",
                        cx,
                    )),
            )
            .child(
                h_flex().child(
                    Button::new("flow-create-request")
                        .debug_selector(|| "flow-create-request".into())
                        .small()
                        .outline()
                        .rounded(theme.radius_tokens().sm)
                        .icon(IconName::Plus)
                        .label("Create request")
                        .tooltip("Open a new HTTP request tab")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(CreateHttpRequest))),
                ),
            )
            .into_any_element()
    }
}

/// What the HTTP Request block's chooser lists under its search field.
pub(super) enum RequestList {
    /// No HTTP requests are saved in any collection yet.
    NoSavedRequests,
    /// Saved HTTP requests exist, but none match the search text.
    NoMatches,
    /// Saved HTTP requests that match the search text, up to the list limit.
    Matches(Vec<FlowRequest>),
}

/// Filter saved HTTP requests for the inspector chooser, keeping "none saved
/// yet" apart from "none match the search".
pub(super) fn request_list(requests: Vec<FlowRequest>, query: &str) -> RequestList {
    if requests.is_empty() {
        return RequestList::NoSavedRequests;
    }

    let query = query.trim().to_lowercase();
    let matches: Vec<_> = requests
        .into_iter()
        .filter(|request| request.matches(&query))
        .take(30)
        .collect();

    if matches.is_empty() {
        RequestList::NoMatches
    } else {
        RequestList::Matches(matches)
    }
}

fn subscribe_setting<T: EventEmitter<InputEvent> + 'static>(
    entity: &Entity<T>,
    id: &str,
    setting: Setting,
    value: fn(&T) -> String,
    cx: &mut Context<FlowEditor>,
) -> Subscription {
    let id = id.to_owned();
    cx.subscribe(entity, move |this, entity, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            let text = value(entity.read(cx));
            this.apply_setting(&id, setting, text, cx);
        }
    })
}

/// Why `value` cannot be a setting of a block. The block keeps its previous
/// value meanwhile, so a port being renamed keeps its connections rather
/// than sharing another port's name for a keystroke.
pub(super) fn invalid(flow: &Flow, id: &str, setting: Setting, value: &str) -> Option<String> {
    let block = flow.block(id)?;

    match setting {
        Setting::Number => match value.trim().parse::<f64>() {
            Ok(number) if number.is_finite() => None,
            _ => Some("Enter a number".to_owned()),
        },
        Setting::Milliseconds => value
            .trim()
            .parse::<u64>()
            .is_err()
            .then(|| "Enter a whole number of milliseconds".to_owned()),
        Setting::Variable(_) | Setting::FieldKey(_) | Setting::Output(_) => {
            let name = value.trim();
            if name.is_empty() {
                return Some("Name the input".to_owned());
            }

            let mut renamed = Flow {
                blocks: vec![block.clone()],
                connections: Vec::new(),
            };
            apply(&mut renamed, id, setting, value.to_owned());
            let named = renamed.blocks[0]
                .kind
                .inputs()
                .iter()
                .filter(|input| *input == name)
                .count();
            (named > 1).then(|| format!("Another input is named \"{name}\""))
        }
        _ => None,
    }
}

/// Set a block's setting to text typed into its editor. Renaming a port
/// keeps its connections.
pub(super) fn apply(flow: &mut Flow, id: &str, setting: Setting, value: String) {
    let renamed = {
        let Some(block) = flow.block_mut(id) else {
            return;
        };
        let rename = |slot: &mut String, value: String| {
            let next = value.trim().to_owned();
            (std::mem::replace(slot, next.clone()), next)
        };

        match (setting, &mut block.kind) {
            (Setting::Title, _) => {
                block.title = (!value.trim().is_empty()).then_some(value);
                None
            }
            (Setting::Milliseconds, BlockKind::Delay { milliseconds }) => {
                if let Ok(parsed) = value.trim().parse() {
                    *milliseconds = parsed;
                }
                None
            }
            (Setting::Number, BlockKind::Number { value: number }) => {
                if let Ok(parsed) = value.trim().parse::<f64>()
                    && parsed.is_finite()
                {
                    *number = parsed;
                }
                None
            }
            (Setting::Variable(i), kind) => kind
                .variables_mut()
                .and_then(|v| v.get_mut(i))
                .map(|slot| rename(slot, value)),
            (Setting::FieldKey(i), BlockKind::Record { fields }) => {
                fields.get_mut(i).map(|field| rename(&mut field.key, value))
            }
            (Setting::Output(i), BlockKind::Output { names }) => {
                names.get_mut(i).map(|slot| rename(slot, value))
            }
            (setting, kind) => {
                let slot = match (setting, kind) {
                    (Setting::StartInput, BlockKind::Start { input }) => Some(input),
                    (Setting::Expression, BlockKind::Evaluate { expression, .. }) => {
                        Some(expression)
                    }
                    (Setting::Condition(_), BlockKind::If { condition, .. }) => Some(condition),
                    (Setting::Condition(i), BlockKind::Condition { conditions, .. }) => {
                        conditions.get_mut(i)
                    }
                    (Setting::Schema, BlockKind::Validate { schema }) => Some(schema),
                    (Setting::Text, BlockKind::String { value })
                    | (Setting::Date, BlockKind::Date { value }) => Some(value),
                    (Setting::Path, BlockKind::Select { path }) => Some(path),
                    (Setting::FieldValue(i), BlockKind::Record { fields }) => {
                        fields.get_mut(i).map(|field| &mut field.value)
                    }
                    (Setting::Item(i), BlockKind::List { items }) => items.get_mut(i),
                    (Setting::Template, BlockKind::Template { template, .. }) => Some(template),
                    (
                        Setting::Name,
                        BlockKind::SetVariable { name } | BlockKind::GetVariable { name },
                    ) => Some(name),
                    (Setting::Note, BlockKind::Note { text, .. }) => Some(text),
                    _ => None,
                };
                if let Some(slot) = slot {
                    *slot = value;
                }
                None
            }
        }
    };

    if let Some((from, to)) = renamed {
        flow.rename_port(id, false, &from, &to);
    }
}

fn next_unique_name(prefix: &str, mut taken: impl FnMut(&str) -> bool) -> String {
    (1..)
        .map(|number| format!("{prefix}{number}"))
        .find(|name| !taken(name))
        .unwrap_or_default()
}

/// Add to a block's list, or remove its `remove`th entry. Ports numbered
/// after a removed one move up, and so do their connections.
pub(super) fn change_list(flow: &mut Flow, id: &str, list: List, remove: Option<usize>) {
    let Some(block) = flow.block_mut(id) else {
        return;
    };

    let removed = match (list, &mut block.kind) {
        (List::Variables, kind) | (List::Outputs, kind) => {
            let (prefix, vec) = match (list, kind) {
                (List::Variables, kind) => ("value", kind.variables_mut()),
                (List::Outputs, BlockKind::Output { names }) => ("output", Some(names)),
                _ => ("", None),
            };
            vec.and_then(|v| match remove {
                Some(i) if i < v.len() => Some((false, v.remove(i), None)),
                None => {
                    let name = next_unique_name(prefix, |n| v.iter().any(|x| x == n));
                    v.push(name);
                    None
                }
                _ => None,
            })
        }
        (List::Fields, BlockKind::Record { fields }) => match remove {
            Some(i) if i < fields.len() => Some((false, fields.remove(i).key, None)),
            None => {
                let key = next_unique_name("key", |k| fields.iter().any(|f| f.key == k));
                fields.push(Field {
                    key,
                    value: String::new(),
                });
                None
            }
            _ => None,
        },
        (List::Conditions, BlockKind::Condition { conditions: v, .. })
        | (List::Items, BlockKind::List { items: v }) => {
            let (output, prefix) = if list == List::Conditions {
                (true, "condition")
            } else {
                (false, "item")
            };
            match remove {
                Some(i) if i < v.len() => {
                    let len = v.len();
                    v.remove(i);
                    Some((output, format!("{prefix}{}", i + 1), Some((prefix, len))))
                }
                None => {
                    v.push(String::new());
                    None
                }
                _ => None,
            }
        }
        _ => None,
    };

    if let (Some(index), Some((output, name, numbered))) = (remove, removed) {
        flow.connections.retain(|c| {
            if output {
                !(c.from == id && c.output == name)
            } else {
                !(c.to == id && c.input == name)
            }
        });
        if let Some((prefix, len)) = numbered {
            for later in index + 1..len {
                flow.rename_port(
                    id,
                    output,
                    &format!("{prefix}{}", later + 1),
                    &format!("{prefix}{later}"),
                );
            }
        }
    }
}

/// How tall a code editor is for its text: as many lines as it holds,
/// between a few and a screenful, so short settings take little room.
fn code_height(setting: Setting, text: &str) -> Rems {
    // About how many characters fit on a line of the inspector's width.
    const LINE_LENGTH: usize = 34;
    const LINE: f32 = 1.3125;
    const PADDING: f32 = 1.;

    let (fewest, most) = match setting {
        Setting::Expression | Setting::Condition(_) | Setting::Text => (1, 12),
        Setting::Schema => (6, 24),
        _ => (3, 16),
    };
    let lines: usize = text
        .split('\n')
        .map(|line| line.chars().count().div_ceil(LINE_LENGTH).max(1))
        .sum();

    rems(lines.clamp(fewest, most) as f32 * LINE + PADDING)
}

/// How a run went, in a line: its HTTP status, the outputs it sent from or
/// why it failed, and how long it took.
fn run_summary(run: &BlockRun, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let row = h_flex().gap_2().flex_wrap().text_xs();

    if let Some(error) = &run.error {
        return row
            .text_color(theme.danger)
            .child(SharedString::from(error.clone()))
            .into_any_element();
    }

    let failed = run::sent_fail(&run.outputs);
    let http = run::http_status(&run.outputs);

    row.when_some(http, |this, status| {
        this.child(crate::ui::status_badge(
            format!("HTTP {status}"),
            if failed { theme.danger } else { theme.success },
            cx,
        ))
    })
    .children(run.outputs.iter().map(|(name, _)| {
        crate::ui::status_badge(
            format!("→ {}", blocks::port_label(&name.clone().into())),
            if name == "fail" {
                theme.danger
            } else {
                theme.muted_foreground
            },
            cx,
        )
    }))
    .when(run.outputs.is_empty(), |this| {
        this.child(muted_note("Sent nothing on", cx))
    })
    .child(muted_note(format_duration(run.elapsed), cx))
    .when_some(run.notice.clone(), |this, notice| {
        this.child(
            div()
                .w_full()
                .text_color(if http.is_none() && failed {
                    theme.danger
                } else {
                    theme.warning
                })
                .child(SharedString::from(notice)),
        )
    })
    .into_any_element()
}

/// Explains beside the Start block's Input editor when its text will be sent
/// as a string rather than parsed as JSON.
pub(super) fn start_input_notice(input: &StartInput) -> Option<String> {
    match input {
        StartInput::Empty | StartInput::Json => None,
        StartInput::InvalidJson(error) => Some(format!("{error}. Will be sent as text.")),
        StartInput::Text => Some("Not JSON. Will be sent as text.".to_owned()),
    }
}

/// Update a Start block inspector's cached status and diagnostic underline.
fn sync_start_input(inspector: &mut Inspector, input: &str, cx: &mut App) {
    let status = StartInput::check(input);
    if let Some(Editing::Code(editor)) = inspector.editor(Setting::StartInput) {
        let diagnostic = match (&status, start_input_notice(&status)) {
            (StartInput::InvalidJson(error), Some(message)) => Some((
                error.line,
                error.column,
                DiagnosticSeverity::Warning,
                message,
            )),
            _ => None,
        };
        crate::ui::underline_diagnostic(editor, diagnostic, cx);
    }
    inspector.start_input = Some(status);
}

/// Explains that an unconnected HTTP Request block starts automatically when
/// the flow runs and how to make it wait for another block.
fn auto_start_hint(cx: &App) -> impl IntoElement {
    let theme = cx.theme();

    v_flex()
        .debug_selector(|| "flow-inspector-auto-start".into())
        .flex_none()
        .min_w_0()
        .gap_1()
        .p_2()
        .rounded(theme.radius_tokens().md)
        .border_1()
        .border_color(theme.warning.opacity(0.35))
        .bg(theme.warning.opacity(0.08))
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    Icon::default()
                        .path("icons/play.svg")
                        .size_3p5()
                        .flex_none()
                        .text_color(theme.warning),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.warning)
                        .child(blocks::AUTO_START_LABEL),
                ),
        )
        .child(muted_note(blocks::AUTO_START_EXPLANATION, cx))
}

fn section_title(title: &str) -> impl IntoElement {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .child(SharedString::from(title.to_owned()))
}

fn muted_note(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

fn mono_box(selector: &'static str, text: String, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .debug_selector(move || selector.into())
        .p_2()
        .rounded(theme.radius_tokens().md)
        .bg(theme.muted)
        .font_family(theme.mono_font_family.clone())
        .text_xs()
        .child(text)
}

fn code_editor_box(height: Rems, editor: Editor, cx: &App) -> Div {
    div()
        .h(height)
        .rounded(cx.theme().radius_tokens().md)
        .border_1()
        .border_color(cx.theme().border)
        .overflow_hidden()
        .child(editor.h_full().bordered(false))
}

fn delete_button(id: &'static str, label: &'static str, cx: &Context<FlowEditor>) -> Button {
    Button::new(id)
        .debug_selector(move || id.into())
        .xsmall()
        .ghost()
        .icon(Icon::default().path("icons/trash.svg"))
        .accessibility_label(label)
        .tooltip(label)
        .on_click(cx.listener(|this, _, window, cx| this.delete_selection(window, cx)))
}

fn labeled(label: &'static str, control: Option<AnyElement>) -> Div {
    v_flex()
        .gap_1()
        .child(section_title(label))
        .children(control)
}

fn toggle_group<T: Copy + PartialEq + 'static>(
    prefix: &'static str,
    options: impl IntoIterator<Item = (T, &'static str)>,
    current: T,
    on_select: impl Fn(&mut FlowEditor, T, &mut Context<FlowEditor>) + Clone + 'static,
    cx: &Context<FlowEditor>,
) -> AnyElement {
    h_flex()
        .gap_1()
        .children(options.into_iter().map(|(option, label)| {
            let on_select = on_select.clone();
            Button::new(SharedString::from(format!("{prefix}-{label}")))
                .selected(current == option)
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| on_select(this, option, cx)))
        }))
        .into_any_element()
}

fn list_section(
    id: &str,
    list: List,
    count: usize,
    mut row: impl FnMut(usize, AnyElement) -> AnyElement,
    cx: &Context<FlowEditor>,
) -> Div {
    let (title, note, add_label) = list.meta();
    let add_id = id.to_owned();

    v_flex()
        .gap_1()
        .child(section_title(title))
        .when_some(note, |this, note| this.child(muted_note(note, cx)))
        .children((0..count).map(|index| {
            let id = id.to_owned();
            let remove = Button::new(SharedString::from(format!("flow-remove-{list:?}-{index}")))
                .xsmall()
                .ghost()
                .icon(Icon::new(IconName::Close).size_3())
                .accessibility_label("Remove")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.change_list(&id, list, Some(index), window, cx)
                }))
                .into_any_element();
            row(index, remove)
        }))
        .child(
            Button::new(SharedString::from(format!("flow-add-{list:?}")))
                .xsmall()
                .ghost()
                .icon(IconName::Plus)
                .label(add_label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.change_list(&add_id, list, None, window, cx)
                })),
        )
}

fn list_row(control: Option<AnyElement>, remove: AnyElement) -> AnyElement {
    h_flex()
        .gap_1()
        .child(div().flex_1().min_w_0().children(control))
        .child(remove)
        .into_any_element()
}
