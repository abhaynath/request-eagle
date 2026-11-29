//! Shared UI components, pickers and formatting helpers used across tabs.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use aho_corasick::AhoCorasick;
use gpui_kit::base::{
    SelectableText, Tab,
    input::{Diagnostic, DiagnosticSeverity},
};
use gpui_kit::component::{
    button::*,
    empty::{self, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
    input::{Editor, EditorState, Position},
    kbd::Kbd,
    menu::{DropdownMenu as _, PopupMenuItem},
    *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::vim::Vim;

const PREVIEW_CHARS: usize = 200;

/// The item count shown beside a request, response or collection section label.
pub(crate) fn section_count(count: usize, selected: bool, cx: &App) -> Div {
    div()
        .flex_none()
        .h_4()
        .min_w_4()
        .px_1()
        .flex()
        .items_center()
        .justify_center()
        .rounded(cx.theme().radius_full())
        .bg(if selected {
            cx.theme().background
        } else {
            cx.theme().muted
        })
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(count.to_string())
}

/// A section tab styled consistently across drafts, responses, scripts and
/// collection pages.
pub(crate) fn section_tab(label: impl Into<SharedString>, selected: bool, cx: &App) -> Tab {
    let label: SharedString = label.into();

    Tab::new(label.clone())
        .selected(selected)
        .accessibility_label(label.clone())
        .flex_none()
        .h_8()
        .px_2()
        .gap_1()
        .rounded(cx.theme().radius_tokens().md)
        .text_color(cx.theme().muted_foreground)
        .when(selected, |tab| {
            tab.bg(cx.theme().muted).text_color(cx.theme().foreground)
        })
        .hover(|tab| tab.bg(cx.theme().muted))
        .child(label)
}

/// The active syntax theme's editor background, falling back to the input background.
pub(crate) fn editor_bg(cx: &App) -> Hsla {
    cx.theme()
        .highlight_theme
        .style
        .editor_background
        .unwrap_or_else(|| cx.theme().input_background())
}

/// A borderless, theme-colored code editor that fills its container.
/// Read-only callers chain `.readonly(true)`.
pub(crate) fn code_editor(state: &Entity<EditorState>, cx: &App) -> Editor {
    Editor::new(state)
        .h_full()
        .appearance(false)
        .bordered(false)
        .bg(editor_bg(cx))
        .text_sm()
}

/// Wraps an editor with Vim focus tracking, mouse-down reset and block cursor.
pub(crate) fn vim_editor(vim: &Entity<Vim>, editor: impl IntoElement, cx: &App) -> Div {
    let mouse_vim = vim.clone();

    div()
        .track_focus(&vim.focus_handle(cx))
        .capture_any_mouse_down(move |_, _, cx| {
            mouse_vim.update(cx, |vim, _| vim.mouse_down());
        })
        .relative()
        .flex_1()
        .min_h_0()
        .child(editor)
        .child(crate::vim::cursor(vim))
}

/// A centered empty state with an icon, title and optional description.
pub(crate) fn empty_state(
    media: impl IntoElement,
    title: impl Into<SharedString>,
    description: Option<AnyElement>,
) -> Div {
    let header = EmptyHeader::new()
        .media(
            EmptyMedia::new()
                .with_variant(EmptyMediaVariant::Icon)
                .child(media),
        )
        .title(EmptyTitle::new().child(title.into()))
        .when_some(description, |header, description| {
            header.description(EmptyDescription::new().child(description))
        });

    div()
        .flex()
        .flex_1()
        .min_h_0()
        .child(empty::Empty::new().header(header))
}

/// A continuously spinning loader icon for waiting empty states.
pub(crate) fn spinning_loader(id: impl Into<ElementId>) -> impl IntoElement {
    Icon::new(IconName::Loader).with_animation(
        id,
        Animation::new(Duration::from_secs(1)).repeat(),
        |icon, delta| icon.transform(Transformation::rotate(percentage(delta))),
    )
}

/// "Press <kbd> <verb>" for an empty-state description when `action` has a binding.
pub(crate) fn shortcut_description(
    action: &dyn Action,
    verb: &'static str,
    window: &Window,
) -> Option<AnyElement> {
    let kbd = Kbd::binding_for_action(action, Some("Workspace"), window)?;

    Some(
        h_flex()
            .justify_center()
            .gap_1()
            .child("Press")
            .child(kbd)
            .child(verb)
            .into_any_element(),
    )
}

/// A small ghost dropdown trigger button with a trailing chevron.
pub(crate) fn dropdown_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .label(label)
        .icon(IconName::ChevronDown)
}

/// Attach a dropdown menu of selectable options to `button`. When `selected` is
/// `Some`, the matching option displays a checkmark.
pub(crate) fn choice_menu<T: Clone + PartialEq + 'static>(
    button: Button,
    options: Vec<(T, SharedString)>,
    selected: Option<T>,
    on_select: impl Fn(T, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let on_select = Rc::new(on_select);

    button.dropdown_menu(move |mut menu, _, _| {
        for (option, label) in &options {
            let value = option.clone();
            let on_select = on_select.clone();
            let mut item = PopupMenuItem::new(label.clone())
                .on_click(move |_, window, cx| on_select(value.clone(), window, cx));

            if let Some(selected) = &selected {
                item = item.checked(option == selected);
            }

            menu = menu.item(item);
        }

        menu
    })
}

/// A tinted pill badge for statuses such as `200 OK`, `0 OK`, or `STREAMING`.
pub(crate) fn status_badge(label: impl IntoElement, color: Hsla, cx: &App) -> Div {
    div()
        .px_2()
        .py_1()
        .rounded(cx.theme().radius_tokens().md)
        .bg(color.opacity(0.15))
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .child(label)
}

/// Prompt for a single file or directory and pass the chosen path to `on_pick`.
pub(crate) fn pick_path<T: 'static>(
    directories: bool,
    prompt: &'static str,
    window: &mut Window,
    cx: &mut Context<T>,
    on_pick: impl FnOnce(&mut T, PathBuf, &mut Window, &mut Context<T>) + 'static,
) {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: !directories,
        directories,
        multiple: false,
        prompt: Some(prompt.into()),
    });

    cx.spawn_in(window, async move |this, cx| {
        let Ok(Ok(Some(paths))) = paths.await else {
            return;
        };
        let Some(path) = paths.into_iter().next() else {
            return;
        };

        let _ = this.update_in(cx, |this, window, cx| on_pick(this, path, window, cx));
    })
    .detach();
}

/// Ask where to save a file (starting in `Downloads`), write it off the UI
/// thread, and report the result to `on_done`.
pub(crate) fn save_file<T: 'static>(
    suggested_name: &str,
    error_context: &'static str,
    window: &mut Window,
    cx: &mut Context<T>,
    contents: impl FnOnce() -> std::io::Result<Vec<u8>> + Send + 'static,
    on_done: impl FnOnce(&mut T, Result<PathBuf, SharedString>, &mut Context<T>) + 'static,
) -> Task<()> {
    let directory = std::env::home_dir()
        .map(|home| home.join("Downloads"))
        .filter(|downloads| downloads.is_dir())
        .or_else(std::env::home_dir)
        .unwrap_or_default();
    let path = cx.prompt_for_new_path(&directory, Some(suggested_name));

    cx.spawn_in(window, async move |this, cx| {
        let saved: Result<PathBuf, SharedString> = match path.await {
            Ok(Ok(Some(path))) => cx
                .background_executor()
                .spawn(async move {
                    let bytes = contents()?;
                    std::fs::write(&path, bytes)?;
                    Ok::<_, std::io::Error>(path)
                })
                .await
                .map_err(|error| format!("{error_context}: {error}").into()),
            Ok(Err(error)) => Err(format!("Could not open the save dialog: {error}").into()),
            // The dialog was cancelled.
            _ => return,
        };

        let _ = this.update(cx, |this, cx| on_done(this, saved, cx));
    })
}

/// A ghost button showing a saved file's name that reveals it in the file manager.
pub(crate) fn saved_file_button(id: &'static str, path: PathBuf) -> Button {
    let label = format!("Saved {}", file_name(&path));

    Button::new(id)
        .debug_selector(move || id.into())
        .ghost()
        .small()
        .min_w_0()
        .max_w(rems(16.))
        .label(label)
        .tooltip("Show in folder")
        .on_click(move |_, _, cx| cx.reveal_path(&path))
}

/// Store a path inside `collection_root` relative to it, so the collection
/// keeps working when it is shared or moved.
pub(crate) fn stored_path(path: PathBuf, collection_root: Option<&Path>) -> PathBuf {
    collection_root
        .and_then(|root| path.strip_prefix(root).ok())
        .map(Path::to_path_buf)
        .unwrap_or(path)
}

/// The final component of `path`, or the whole path when it has none.
pub(crate) fn file_name(path: &Path) -> SharedString {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
        .into()
}

/// Format a byte count as `B`, `KB`, or `MB`.
pub(crate) fn size_label(bytes: usize) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.1} KB", bytes as f64 / 1024.),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.),
    }
}

/// The start of `text` collapsed onto one line, truncated with `…`.
pub(crate) fn preview(text: &str) -> String {
    let mut preview = String::new();

    for (index, character) in text.trim().chars().enumerate() {
        if index == PREVIEW_CHARS {
            preview.push('…');
            break;
        }

        preview.push(if character.is_whitespace() {
            ' '
        } else {
            character
        });
    }

    preview
}

/// Pretty-print a JSON object or array within the editor size limit.
pub(crate) fn pretty_json(text: &str) -> Option<String> {
    if !text.trim_start().starts_with(['{', '['])
        || crate::response_view::exceeds_editor_limit(text)
    {
        return None;
    }

    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|value| serde_json::to_string_pretty(&value).ok())
}

/// Build an ASCII case-insensitive substring matcher for a non-empty query.
pub(crate) fn case_insensitive_matcher(query: &str) -> Option<AhoCorasick> {
    let query = query.trim();

    (!query.is_empty())
        .then(|| {
            AhoCorasick::builder()
                .ascii_case_insensitive(true)
                .build([query])
                .ok()
        })
        .flatten()
}

/// Repaint the owning view while dragging with the left button so plain
/// `SelectableText` updates its highlight.
pub(crate) fn repaint_on_drag<T: 'static>(
    cx: &Context<T>,
) -> impl Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static {
    cx.listener(|_, event: &MouseMoveEvent, _, cx| {
        if event.pressed_button == Some(MouseButton::Left) {
            cx.notify();
        }
    })
}

/// Defer building and painting a popover until after the editor has laid out
/// this frame's caret geometry.
pub(crate) fn deferred_popover(
    build: impl FnOnce(&mut Window, &mut App) -> AnyElement + 'static,
) -> AnyElement {
    deferred(
        canvas(
            move |_, window, cx| {
                let mut popover = build(window, cx);
                popover.prepaint_as_root(
                    Point::default(),
                    window.viewport_size().map(AvailableSpace::Definite),
                    window,
                    cx,
                );
                popover
            },
            |_, mut popover, window, cx| popover.paint(window, cx),
        )
        .absolute(),
    )
    .into_any_element()
}

/// Replace an editor's diagnostics with a single 1-based `(line, column)`
/// underline, or clear them when `diagnostic` is `None`.
pub(crate) fn underline_diagnostic(
    editor: &Entity<EditorState>,
    diagnostic: Option<(usize, usize, DiagnosticSeverity, String)>,
    cx: &mut App,
) {
    editor.update(cx, |editor, cx| {
        // The editor keeps the popover of an underline it no longer has.
        editor.clear_diagnostic_popover(cx);
        let Some(diagnostics) = editor.diagnostics_mut() else {
            return;
        };
        diagnostics.clear();

        if let Some((line, column, severity, message)) = diagnostic {
            let line = line.saturating_sub(1) as u32;
            let start = column.saturating_sub(1) as u32;
            diagnostics.push(
                Diagnostic::new(
                    Position::new(line, start)..Position::new(line, start + 1),
                    message,
                )
                .with_severity(severity),
            );
        }
        cx.notify();
    });
}

/// Validate variable names and reject duplicates without allocating values.
pub(crate) fn validate_variables(variables: &[(String, String)]) -> Result<(), String> {
    let mut names = HashSet::with_capacity(variables.len());

    for (name, _) in variables {
        if !environment::valid_variable_name(name) {
            return Err(format!(
                "\u{201c}{name}\u{201d} is not a valid variable name. Use letters, numbers, _, - and ."
            ));
        }

        if !names.insert(name.as_str()) {
            return Err(format!("\u{201c}{name}\u{201d} is defined more than once."));
        }
    }

    Ok(())
}

/// Pretty-print an editor's JSON off the UI thread, replacing its text only if
/// it has not changed while formatting.
pub(crate) fn format_json_editor<T: 'static>(
    editor: Entity<EditorState>,
    window: &mut Window,
    cx: &mut Context<T>,
    on_done: impl FnOnce(&mut T, &mut Context<T>) + 'static,
) -> Task<()> {
    let text = editor.read(cx).value();
    let source = text.clone();
    let task = cx.background_executor().spawn(async move {
        serde_json::from_str::<serde_json::Value>(&text)
            .and_then(|value| serde_json::to_string_pretty(&value))
    });

    cx.spawn_in(window, async move |this, cx| {
        let result = task.await;
        let _ = this.update_in(cx, |this, window, cx| {
            if let Ok(formatted) = result
                && editor.read(cx).value() == source
            {
                editor.update(cx, |editor, cx| editor.replace_all(formatted, window, cx));
            }

            on_done(this, cx);
        });
    })
}

/// Bordered outer frame shared by editable key-value tables.
pub(crate) fn kv_frame(cx: &App) -> Div {
    v_flex()
        .w_full()
        .border_1()
        .border_color(cx.theme().border)
        .rounded(cx.theme().radius_tokens().lg)
        .overflow_hidden()
}

/// Header row shared by editable key-value tables.
pub(crate) fn kv_header(leading_gutter: bool, columns: &[&'static str], cx: &App) -> Div {
    let last = columns.len().saturating_sub(1);

    h_flex()
        .h_8()
        .bg(cx.theme().table_head)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(cx.theme().muted_foreground)
        .when(leading_gutter, |row| row.child(div().w_9().flex_none()))
        .children(columns.iter().enumerate().map(|(index, &label)| {
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .px_2()
                .when(index < last, |cell| cell.border_r_1())
                .border_color(cx.theme().border)
                .flex()
                .items_center()
                .child(label)
        }))
}

/// Editable row container shared by key-value tables.
pub(crate) fn kv_row(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h_8()
        .border_t_1()
        .border_color(cx.theme().border)
        .hover(|row| row.bg(cx.theme().table_hover))
}

/// Trailing remove button anchored to the right edge of a key-value row cell.
pub(crate) fn kv_remove_button(
    id: &'static str,
    selector: String,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    h_flex().absolute().right_1().top_0().h_full().child(
        Button::new(id)
            .debug_selector(move || selector.clone())
            .ghost()
            .xsmall()
            .icon(IconName::Close)
            .accessibility_label(label)
            .on_click(on_click),
    )
}

/// Configuration for a virtualized read-only key-value table with selectable cells.
pub(crate) struct PairsTable {
    pub id: &'static str,
    pub row_prefix: &'static str,
    pub key_header: &'static str,
    pub empty: &'static str,
}

/// A virtualized two-column key-value table supporting text selection across cells.
pub(crate) fn pairs_table(
    table: PairsTable,
    rows: Arc<[(SharedString, SharedString)]>,
    state: ListState,
    cx: &App,
) -> AnyElement {
    if rows.is_empty() {
        return div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_color(cx.theme().muted_foreground)
            .child(table.empty)
            .into_any_element();
    }

    let id = table.id;
    let row_prefix = table.row_prefix;

    v_flex()
        .id(id)
        .debug_selector(move || id.into())
        .flex_1()
        .min_h_0()
        .child(
            h_flex()
                .h_8()
                .flex_none()
                .border_b_1()
                .border_color(cx.theme().border)
                .text_color(cx.theme().muted_foreground)
                .child(
                    div()
                        .w(rems(15.))
                        .flex_shrink_0()
                        .px_2()
                        .cursor_text()
                        .child(SelectableText::new((id, 0usize), table.key_header)),
                )
                .child(
                    div()
                        .flex_1()
                        .px_2()
                        .cursor_text()
                        .child(SelectableText::new((id, 1usize), "Value").document_order(1)),
                ),
        )
        // Variable-height virtualization keeps long values wrapped without
        // registering and laying out every selectable cell on each frame.
        .child(
            list(state, move |index, _, cx| {
                let (name, value) = &rows[index];

                h_flex()
                    .id((row_prefix, index))
                    .w_full()
                    .items_start()
                    .flex_none()
                    .min_h_8()
                    .py_2()
                    .when(index > 0, |row| row.border_t_1())
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .debug_selector(move || format!("{row_prefix}-name-{index}"))
                            .flex()
                            .flex_col()
                            .w(rems(15.))
                            .flex_shrink_0()
                            .px_2()
                            .font_family(cx.theme().mono_font_family.clone())
                            .cursor_text()
                            .child(
                                SelectableText::new((row_prefix, index * 2), name.clone())
                                    .document_order((index * 2 + 2) as u64),
                            ),
                    )
                    .child(
                        div()
                            .debug_selector(move || format!("{row_prefix}-value-{index}"))
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .px_2()
                            .cursor_text()
                            .child(
                                SelectableText::new((row_prefix, index * 2 + 1), value.clone())
                                    .document_order((index * 2 + 3) as u64),
                            ),
                    )
                    .into_any_element()
            })
            .flex_1()
            .min_h_0(),
        )
        .into_any_element()
}
