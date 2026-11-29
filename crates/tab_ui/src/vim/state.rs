use std::ops::Range;

use gpui_kit::component::{
    ActiveTheme as _,
    input::{EditorState, Escape, InputEvent, Redo, Rope, RopeExt, Undo},
};
use gpui_kit::{prelude::*, *};
use ropey::extra::esoterica::ropes_are_instances;

use super::column::Column;
use super::motions::{first_nonblank, line, lines, motion, newline, next, normal_cursor, previous};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    Insert,
    Visual {
        anchor: usize,
        cursor: usize,
        linewise: bool,
    },
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Insert => "INSERT",
            Self::Visual {
                linewise: false, ..
            } => "VISUAL",
            Self::Visual { linewise: true, .. } => "VISUAL LINE",
        }
    }
}

/// Repeat a counted insertion only while the edit remains a single insertion
/// at the original position and the caret is at its end.
struct Insertion {
    original: Rope,
    start: usize,
    count: usize,
    separator: &'static str,
}

impl Insertion {
    fn finish(self, text: &Rope, cursor: usize) -> Option<String> {
        let added = text.len().checked_sub(self.original.len())?;

        if cursor != self.start + added
            || text.slice(..self.start) != self.original.slice(..self.start)
            || text.slice(cursor..) != self.original.slice(self.start..)
        {
            return None;
        }

        let inserted = text.slice(self.start..cursor).to_string();
        Some(format!("{}{inserted}", self.separator).repeat(self.count - 1))
    }
}

struct Search {
    operator: Option<char>,
    cursor: usize,
    count: usize,
    mode: Mode,
}

/// One editor's modal state, reached by the shared focus-aware dispatcher.
pub(crate) struct Vim {
    editor: Entity<EditorState>,
    observed_text: Rope,
    enabled: bool,
    mode: Mode,
    count: usize,
    operator: Option<(char, usize)>,
    go: bool,
    selection: Range<usize>,
    desired_column: Option<Column>,
    insertion: Option<Insertion>,
    search: Option<Search>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Vim {
    /// The editor and offset that show a block cursor outside Insert mode.
    pub(super) fn block_cursor(&self, cx: &App) -> Option<(&Entity<EditorState>, usize)> {
        let cursor = match self.mode {
            _ if !self.enabled => return None,
            Mode::Normal => self.editor.read(cx).cursor(),
            Mode::Visual { cursor, .. } => cursor,
            Mode::Insert => return None,
        };

        Some((&self.editor, cursor))
    }

    pub(crate) fn new(editor: Entity<EditorState>, cx: &mut Context<Self>) -> Self {
        let registration = super::dispatch::register(&editor, cx);
        let preferences = cx.observe_global::<preferences::Preferences>(|this, cx| {
            let enabled = cx.global::<preferences::Preferences>().vim_mode;

            if this.enabled != enabled {
                this.enabled = enabled;
                this.search = None;
                this.set_mode(Mode::Normal, cx);
                this.reset_transient();

                if enabled {
                    this.normal(this.editor.read(cx).cursor(), cx);
                }

                cx.notify();
            }
        });
        let changes = cx.subscribe(
            &editor,
            |this, editor, event: &InputEvent, cx| match event {
                // Clicking back into the editor abandons the pending search motion.
                // Closing/accepting the panel clears it before focus returns.
                InputEvent::Focus
                    if this.search.is_some() && editor.read(cx).search_session().open =>
                {
                    this.search = None;
                    this.set_mode(Mode::Normal, cx);
                }
                InputEvent::Blur => this.reset_transient(),
                InputEvent::Change => this.document_changed(cx),
                _ => {}
            },
        );
        let selection_changes = cx.observe(&editor, |this, editor, cx| {
            // set_value suppresses Change, and may leave the caret unchanged.
            // Unmodified rope clones compare by identity in O(1), without
            // scanning or copying the document on every cursor notification.
            if !ropes_are_instances(&this.observed_text, editor.read(cx).text()) {
                this.document_changed(cx);
            }

            if this.search.is_some() {
                if !editor.read(cx).search_session().open {
                    // Closing the native panel without accepting a Vim search
                    // cancels any pending operator.
                    let cancel = this
                        .search
                        .as_ref()
                        .is_some_and(|search| search.operator.is_some());
                    let _ = this.finish_search(cancel, cx);
                }

                return;
            }

            let selection = editor.read(cx).selected_range();
            if selection == this.selection {
                return;
            }

            this.selection = selection.clone();
            this.clear_pending();

            if !this.enabled || this.mode == Mode::Insert {
                return;
            }

            if selection.is_empty() {
                this.set_mode(Mode::Normal, cx);
                let cursor = normal_cursor(editor.read(cx).text(), selection.start);
                if cursor != selection.start {
                    this.normal(cursor, cx);
                }
            } else {
                let editor = editor.read(cx);
                let text = editor.text();
                let start = previous(text, next(text, selection.start));
                let end = previous(text, selection.end);
                let range = start..next(text, end);
                // Native selections are exclusive; Vim stores an
                // inclusive cursor, preserving the dragged active end.
                let (anchor, cursor) = if editor.cursor() == selection.start {
                    (end, start)
                } else {
                    (start, end)
                };
                this.set_mode(
                    Mode::Visual {
                        anchor,
                        cursor,
                        linewise: false,
                    },
                    cx,
                );
                if range != selection {
                    this.select(range, cx);
                }
            }
        });

        let mut this = Self {
            observed_text: editor.read(cx).text().clone(),
            selection: editor.read(cx).selected_range(),
            editor,
            enabled: cx
                .try_global::<preferences::Preferences>()
                .is_some_and(|p| p.vim_mode),
            mode: Mode::Normal,
            count: 0,
            operator: None,
            go: false,
            desired_column: None,
            insertion: None,
            search: None,
            focus: cx.focus_handle(),
            _subscriptions: vec![registration, preferences, changes, selection_changes],
        };

        if this.enabled {
            this.normal(this.editor.read(cx).cursor(), cx);
        }

        this
    }

    pub(super) fn dispatch(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.enabled {
            return;
        }

        if self.editor.focus_handle(cx).is_focused(window) {
            self.keystroke(event, window, cx);
        } else if self.search.is_some() && self.focus.contains_focused(window, cx) {
            self.search_keystroke(&event.keystroke, window, cx);
        }
    }

    fn document_changed(&mut self, cx: &mut Context<Self>) {
        self.observed_text = self.editor.read(cx).text().clone();
        self.search = None;
        self.clear_pending();

        let cursor = match self.mode {
            // Native undo restores the edited range; Vim resumes at its start.
            Mode::Normal => Some(self.editor.read(cx).selected_range().start),
            Mode::Visual { cursor, .. } => {
                self.set_mode(Mode::Normal, cx);
                Some(cursor)
            }
            Mode::Insert => None,
        };

        if self.enabled
            && let Some(cursor) = cursor
        {
            let editor = self.editor.read(cx);
            let cursor = normal_cursor(editor.text(), cursor);

            if editor.selected_range() != (cursor..cursor) {
                self.select(cursor..cursor, cx);
            }
        }
    }

    fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        let changed = self.mode.label() != mode.label();
        self.mode = mode;

        // The block cursor replaces the editor's caret outside Insert mode.
        let caret_hidden = self.enabled && mode != Mode::Insert;
        self.editor
            .update(cx, |editor, cx| editor.set_caret_hidden(caret_hidden, cx));

        // The editor invalidates itself when its selection moves. This view
        // only displays the mode, so cursor motions need no second invalidation.
        if changed {
            cx.notify();
        }
    }

    fn reset_pending(&mut self) {
        self.count = 0;
        self.operator = None;
        self.go = false;
    }

    fn clear_pending(&mut self) {
        self.reset_pending();
        self.desired_column = None;
    }

    fn reset_transient(&mut self) {
        self.clear_pending();
        self.insertion = None;
    }

    pub(crate) fn mouse_down(&mut self) {
        if self.enabled {
            self.reset_transient();
        }
    }

    fn select(&mut self, range: Range<usize>, cx: &mut App) {
        // Keep the Vim cursor in view, not an edge of the Visual selection.
        let cursor = match self.mode {
            Mode::Visual { cursor, .. } => cursor,
            _ => range.start,
        };
        self.editor.update(cx, |editor, cx| {
            editor.set_selected_range(range, cx);
            editor.scroll_to_offset(cursor, cx);
        });
        self.selection = self.editor.read(cx).selected_range();
    }

    fn normal(&mut self, cursor: usize, cx: &mut Context<Self>) {
        self.set_mode(Mode::Normal, cx);
        self.reset_pending();
        let cursor = normal_cursor(self.editor.read(cx).text(), cursor);
        self.select(cursor..cursor, cx);
    }

    fn visual(&mut self, anchor: usize, cursor: usize, linewise: bool, cx: &mut Context<Self>) {
        self.set_mode(
            Mode::Visual {
                anchor,
                cursor,
                linewise,
            },
            cx,
        );
        self.select(self.visual_range(cx).unwrap(), cx);
    }

    /// Move the cursor, extending the selection when in Visual mode.
    fn move_cursor(&mut self, cursor: usize, cx: &mut Context<Self>) {
        if let Mode::Visual {
            anchor, linewise, ..
        } = self.mode
        {
            self.visual(anchor, cursor, linewise, cx);
        } else {
            self.normal(cursor, cx);
        }
    }

    fn insert(&mut self, cursor: usize, cx: &mut Context<Self>) {
        self.set_mode(Mode::Insert, cx);
        self.clear_pending();
        self.select(cursor..cursor, cx);
    }

    fn replace(&self, range: Range<usize>, text: &str, window: &mut Window, cx: &mut App) {
        self.editor.update(cx, |editor, cx| {
            editor.set_selected_range(range, cx);
            editor.replace(text.to_owned(), window, cx);
        });
    }

    fn visual_range(&self, cx: &App) -> Option<Range<usize>> {
        let Mode::Visual {
            anchor,
            cursor,
            linewise,
        } = self.mode
        else {
            return None;
        };
        let text = self.editor.read(cx).text();
        let anchor = anchor.min(text.len());
        let cursor = cursor.min(text.len());

        Some(if linewise {
            lines(text, anchor, cursor)
        } else {
            anchor.min(cursor)..next(text, anchor.max(cursor))
        })
    }

    fn operate(
        &mut self,
        operator: char,
        mut range: Range<usize>,
        linewise: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.desired_column = None;
        let text = self.editor.read(cx).text().clone();
        copy_register(&text, range.clone(), linewise, cx);

        let mut cursor = if operator == 'y' && linewise && self.mode == Mode::Normal {
            self.editor.read(cx).cursor()
        } else {
            range.start
        };

        if operator != 'y' {
            // Keep an empty line for cc; dd of the final line also removes its
            // preceding newline so it does not leave an extra blank line.
            let ends_in_newline =
                range.end > range.start && text.char_at(range.end - 1) == Some('\n');
            let replacement = if linewise && operator == 'c' && ends_in_newline {
                newline(&text, range.end - 1)
            } else {
                ""
            };

            if linewise
                && operator == 'd'
                && !ends_in_newline
                && range.end == text.len()
                && range.start > 0
            {
                range.start = previous(&text, range.start);
                cursor = range.start;
            }

            self.replace(range, replacement, window, cx);

            if linewise && operator == 'd' {
                let text = self.editor.read(cx).text();
                cursor = first_nonblank(text, cursor.min(text.len()));
            }
        }

        if operator == 'c' {
            self.insert(cursor, cx);
        } else {
            self.normal(cursor, cx);
        }
    }

    fn paste(&mut self, before: bool, count: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let Some(mut value) = item.text().filter(|value| !value.is_empty()) else {
            return;
        };
        let register = item.entries().first().and_then(|entry| {
            let ClipboardEntry::String(text) = entry else {
                return None;
            };
            text.metadata_json::<serde_json::Value>()?["request_eagle_vim_linewise"].as_bool()
        });
        // Like Vim's untyped registers, external text ending in a newline is
        // linewise. An explicit characterwise register keeps its trailing blank.
        let linewise = register.unwrap_or_else(|| value.ends_with('\n'));
        let editor = self.editor.read(cx);
        let text = editor.text().clone();
        let cursor = editor.cursor();

        if register.is_some() {
            value = value.replace("\r\n", "\n");
            if newline(&text, cursor) == "\r\n" {
                value = value.replace('\n', "\r\n");
            }
        }

        value = value.repeat(count);
        let visual = self.visual_range(cx);
        let linewise_selection = matches!(self.mode, Mode::Visual { linewise: true, .. });
        let mut position = cursor;
        let mut separator_len = 0;

        if visual.is_none() {
            position = if linewise {
                if before {
                    line(&text, cursor).start
                } else {
                    lines(&text, cursor, cursor).end
                }
            } else if before {
                cursor
            } else {
                next(&text, cursor).min(line(&text, cursor).end)
            };

            if linewise && text.len() == 0 {
                value.truncate(without_newline(&value).len());
            } else if linewise
                && !before
                && position == text.len()
                && text.offset_to_point(cursor).row + 1 == text.lines_len()
            {
                let separator = newline(&text, cursor);
                separator_len = separator.len();
                value = format!("{separator}{}", without_newline(&value));
            }
        }

        let range = visual.clone().unwrap_or(position..position);
        let start = range.start;

        if linewise_selection {
            if !linewise {
                value.push_str(newline(&text, start));
            }

            if matches!(self.mode, Mode::Visual { anchor, cursor, .. }
                if text.offset_to_point(anchor.max(cursor)).row + 1 == text.lines_len())
            {
                value.truncate(without_newline(&value).len());
            }
        } else if visual.is_some() && linewise {
            let separator = newline(&text, start);
            separator_len = separator.len();
            value.insert_str(0, separator);
        }

        if visual.is_some() && !before {
            copy_register(&text, range.clone(), linewise_selection, cx);
        }

        self.replace(range, &value, window, cx);
        let text = self.editor.read(cx).text();
        let cursor = if linewise || linewise_selection {
            first_nonblank(text, start + separator_len)
        } else {
            previous(text, start + value.len())
        };
        self.normal(cursor, cx);
    }

    fn finish_search(
        &mut self,
        cancel: bool,
        cx: &mut Context<Self>,
    ) -> Option<(char, usize, usize)> {
        let search = self.search.take()?;
        let editor = self.editor.read(cx);
        let matches = editor.search_session().matcher.matched_ranges();
        let found = (!cancel)
            .then(|| next_match(&matches, search.cursor, search.count, true))
            .flatten();
        let target = normal_cursor(editor.text(), found.unwrap_or(search.cursor));

        self.set_mode(search.mode, cx);
        self.desired_column = None;

        if let Some(operator) = search.operator {
            self.normal(search.cursor, cx);
            return found.map(|_| (operator, search.cursor, target));
        }

        self.move_cursor(target, cx);
        None
    }

    fn operate_search(
        &mut self,
        operator: char,
        cursor: usize,
        target: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if cursor == target {
            return;
        }

        let text = self.editor.read(cx).text();
        let mut range = cursor.min(target)..cursor.max(target);
        let mut linewise = false;

        // Search is an exclusive motion. At column zero on another line,
        // exclude its preceding newline, or promote the range to whole lines
        // when it begins at/before the first nonblank character (Vim :help exclusive).
        if range.end == line(text, range.end).start {
            if range.start <= first_nonblank(text, range.start) {
                range.start = line(text, range.start).start;
                linewise = true;
            } else {
                range.end = line(text, previous(text, range.end)).end;
            }
        }

        self.operate(operator, range, linewise, window, cx);

        if operator == 'y' && linewise && target < cursor {
            self.normal(target, cx);
        }
    }

    fn search_keystroke(
        &mut self,
        stroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !window
            .context_stack()
            .iter()
            .any(|context| context.contains("SearchPanel"))
        {
            return;
        }

        let cancel = is_escape(stroke);

        if cancel || (stroke.key == "enter" && stroke.modifiers == Modifiers::default()) {
            let operation = self.finish_search(cancel, cx);
            self.editor.update(cx, |editor, cx| {
                editor.close_search(cx);
                editor.focus(window, cx);
            });

            if let Some((operator, cursor, target)) = operation {
                self.operate_search(operator, cursor, target, window, cx);
            }

            window.prevent_default();
            cx.stop_propagation();
        }
    }

    fn keystroke(&mut self, event: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let modifiers = stroke.modifiers;
        let escape = is_escape(stroke);

        if self.mode != Mode::Insert || escape {
            let mut input = window
                .pending_input_keystrokes()
                .unwrap_or_default()
                .to_vec();
            input.push(stroke.clone());
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            let (bindings, pending) = keymap.bindings_for_input(&input, &event.context_stack);

            // Application bindings take precedence even when remapped to a
            // plain key or a chord. Native editor edits remain modal.
            if bindings.first().is_some_and(is_app_binding)
                || (pending
                    && keymap
                        .possible_next_bindings_for_input(&input, &event.context_stack)
                        .iter()
                        .any(is_app_binding))
            {
                self.reset_pending();
                return;
            }
        }

        if escape {
            if let Some(insertion) = self.insertion.take() {
                let editor = self.editor.read(cx);
                let cursor = editor.cursor();

                if let Some(repeated) = insertion.finish(editor.text(), cursor)
                    && !repeated.is_empty()
                {
                    self.replace(cursor..cursor, &repeated, window, cx);
                }
            }

            let editor = self.editor.read(cx);
            let mut cursor = editor.cursor();

            if self.mode == Mode::Insert && cursor > line(editor.text(), cursor).start {
                cursor = previous(editor.text(), cursor);
            } else if let Mode::Visual {
                cursor: visual_cursor,
                ..
            } = self.mode
            {
                cursor = visual_cursor;
            }

            self.normal(cursor, cx);
            window.dispatch_action(Box::new(Escape), cx);
        } else if self.mode == Mode::Insert {
            return;
        } else if modifiers.control && !modifiers.alt && !modifiers.platform && stroke.key == "r" {
            let count = if self.go || self.operator.is_some() {
                0
            } else {
                self.count.max(1)
            };
            self.reset_pending();

            for _ in 0..count {
                window.dispatch_action(Box::new(Redo), cx);
            }
        } else if modifiers.control
            || modifiers.alt
            || modifiers.platform
            || window.has_pending_keystrokes()
        {
            self.reset_pending();
        } else {
            let key = stroke.key_char.as_deref().unwrap_or(&stroke.key);
            let key = if modifiers.shift {
                key.to_uppercase()
            } else {
                key.to_owned()
            };
            self.command(&key, window, cx);
        }

        window.prevent_default();
        cx.stop_propagation();
    }

    fn command(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .visual_range(cx)
            .is_some_and(|range| range != self.editor.read(cx).selected_range())
        {
            self.set_mode(Mode::Normal, cx);
            self.reset_pending();
        }

        if self.go && key != "g" {
            self.reset_pending();
            return;
        }

        if let Ok(digit) = key.parse::<usize>()
            && key.len() == 1
            && (digit != 0 || self.count != 0)
        {
            self.count = (self.count * 10 + digit).min(10_000);
            return;
        }

        if key == "g" && !self.go {
            self.go = true;
            return;
        }

        let key = if self.go { "gg" } else { key };
        self.go = false;
        let explicit_count = self.count > 0;
        let count = std::mem::take(&mut self.count).max(1);
        let editor = self.editor.read(cx);
        let text = editor.text().clone();
        let cursor = match self.mode {
            Mode::Visual { cursor, .. } => cursor.min(text.len()),
            _ => normal_cursor(&text, editor.selected_range().start),
        };

        if let Mode::Visual {
            anchor,
            cursor,
            linewise,
        } = self.mode
            && matches!(key, "o" | "O")
        {
            self.desired_column = None;
            self.visual(cursor, anchor, linewise, cx);
            return;
        }

        if let Some(mut range) = self.visual_range(cx)
            && matches!(
                key,
                "d" | "x" | "c" | "s" | "y" | "D" | "X" | "C" | "S" | "Y" | "u" | "U"
            )
        {
            if matches!(key, "u" | "U") {
                let selected = text.slice(range.clone()).to_string();
                let replacement = if key == "u" {
                    selected.to_lowercase()
                } else {
                    selected.to_uppercase()
                };
                let cursor = range.start;
                self.replace(range, &replacement, window, cx);
                self.normal(cursor, cx);
                return;
            }

            let linewise = matches!(self.mode, Mode::Visual { linewise: true, .. })
                || matches!(key, "D" | "X" | "C" | "S" | "Y");

            if linewise && let Mode::Visual { anchor, cursor, .. } = self.mode {
                range = lines(&text, anchor, cursor);
            }

            let operator = match key {
                "c" | "s" | "C" | "S" => 'c',
                "y" | "Y" => 'y',
                _ => 'd',
            };
            self.operate(operator, range, linewise, window, cx);
            return;
        }

        let operator = self.operator.take();
        let count = (count * operator.map_or(1, |(_, count)| count)).min(10_000);

        if let Some((operator, _)) = operator
            && key == operator.to_string()
        {
            self.operate(operator, line_span(&text, cursor, count), true, window, cx);
            return;
        }

        let motion_key = if operator.is_some_and(|(operator, _)| operator == 'c')
            && matches!(key, "w" | "W")
            && text.char_at(cursor).is_some_and(|ch| !ch.is_whitespace())
        {
            if key == "w" { "cw" } else { "cW" }
        } else {
            key
        };
        let motion_count =
            if key == "G" && !explicit_count && operator.is_none_or(|(_, count)| count == 1) {
                text.lines_len()
            } else {
                count
            };

        let vertical = matches!(key, "j" | "k" | "up" | "down");

        if let Some(mut movement) =
            motion(&text, cursor, motion_key, motion_count, operator.is_some())
        {
            if vertical
                && text.offset_to_point(movement.offset).row == text.offset_to_point(cursor).row
            {
                return;
            }

            // Whole-line delete/change and forward yanks only need the row.
            // A backward yank still places the caret at the destination column.
            let needs_column = vertical
                && (operator.is_none()
                    || !movement.linewise
                    || operator.is_some_and(|(operator, _)| operator == 'y')
                        && movement.offset < cursor);
            let mut column = if needs_column {
                Some(
                    self.desired_column
                        .take()
                        .unwrap_or_else(|| Column::at(&text, cursor)),
                )
            } else if matches!(key, "$" | "end") {
                Some(Column::End)
            } else {
                None
            };

            if needs_column {
                movement.offset =
                    column
                        .as_mut()
                        .unwrap()
                        .offset(&text, movement.offset, window, cx);
            }

            if let Some((operator, _)) = operator {
                let range = if movement.linewise {
                    lines(&text, cursor, movement.offset)
                } else {
                    let end = cursor.max(movement.offset);
                    cursor.min(movement.offset)..if movement.inclusive {
                        next(&text, end).min(line(&text, end).end)
                    } else {
                        end
                    }
                };
                let linewise = movement.linewise
                    || (matches!(key, "w" | "W" | "b" | "B")
                        && range.start < range.end
                        && range.start == line(&text, range.start).start
                        && range.end == line(&text, range.end).start);
                self.operate(operator, range, linewise, window, cx);

                if operator == 'y' && linewise && movement.offset < cursor {
                    self.normal(movement.offset, cx);
                }
            } else {
                self.move_cursor(normal_cursor(&text, movement.offset), cx);
            }

            if operator.is_none() {
                self.desired_column = column;
            }

            return;
        }

        if operator.is_some() && !matches!(key, "/" | "n" | "N") {
            return;
        }

        if matches!(self.mode, Mode::Visual { .. })
            && !matches!(key, "v" | "V" | "p" | "P" | "/" | "n" | "N")
        {
            return;
        }

        match key {
            "i" => self.insert(cursor, cx),
            "a" => self.insert(next(&text, cursor).min(line(&text, cursor).end), cx),
            "I" => self.insert(first_nonblank(&text, cursor), cx),
            "A" => self.insert(line(&text, cursor).end, cx),
            "o" | "O" => {
                let position = if key == "o" {
                    line(&text, cursor).end
                } else {
                    line(&text, cursor).start
                };
                let newline = newline(&text, cursor);
                self.replace(position..position, newline, window, cx);
                self.insert(position + if key == "o" { newline.len() } else { 0 }, cx);
            }
            "v" | "V" => {
                let linewise = key == "V";

                if matches!(self.mode, Mode::Visual { linewise: current, .. } if current == linewise)
                {
                    self.normal(cursor, cx);
                } else {
                    let anchor = match self.mode {
                        Mode::Visual { anchor, .. } => anchor,
                        _ => cursor,
                    };
                    self.visual(anchor, cursor, linewise, cx);
                }
            }
            "d" | "c" | "y" => self.operator = Some((key.chars().next().unwrap(), count)),
            "x" | "s" => {
                let end = motion(&text, cursor, "l", count, false).unwrap().offset;
                let op = if key == "s" { 'c' } else { 'd' };
                self.operate(op, cursor..end, false, window, cx);
            }
            "X" => {
                let start = motion(&text, cursor, "h", count, false).unwrap().offset;
                self.operate('d', start..cursor, false, window, cx);
            }
            "D" | "C" => {
                let row = row_after(&text, cursor, count);
                let end = line(&text, text.line_start_offset(row)).end;
                let op = if key == "C" { 'c' } else { 'd' };
                self.operate(op, cursor..end, false, window, cx);
            }
            "Y" | "S" => {
                let op = if key == "S" { 'c' } else { 'y' };
                self.operate(op, line_span(&text, cursor, count), true, window, cx);
            }
            "p" | "P" => self.paste(key == "P", count, window, cx),
            "u" => {
                for _ in 0..count {
                    window.dispatch_action(Box::new(Undo), cx);
                }
            }
            "/" => {
                self.search = Some(Search {
                    operator: operator.map(|(operator, _)| operator),
                    cursor,
                    count,
                    mode: self.mode,
                });
                self.editor
                    .update(cx, |editor, cx| editor.open_search(false, cx));
            }
            "n" | "N" => {
                let matches = self
                    .editor
                    .read(cx)
                    .search_session()
                    .matcher
                    .matched_ranges();

                if let Some(found) = next_match(&matches, cursor, count, key == "n") {
                    let target = normal_cursor(&text, found);

                    if let Some((operator, _)) = operator {
                        self.operate_search(operator, cursor, target, window, cx);
                    } else {
                        self.move_cursor(target, cx);
                    }
                    self.desired_column = None;
                }
            }
            // Unrecognized Normal-mode keys must never become inserted text.
            _ => {}
        }

        if count > 1
            && matches!(key, "i" | "a" | "I" | "A" | "o" | "O")
            && self.mode == Mode::Insert
        {
            let editor = self.editor.read(cx);
            let separator = if matches!(key, "o" | "O") {
                newline(&text, cursor)
            } else {
                ""
            };
            self.insertion = Some(Insertion {
                original: editor.text().clone(),
                start: editor.cursor(),
                count,
                separator,
            });
        }
    }
}

fn is_escape(stroke: &Keystroke) -> bool {
    stroke.key == "escape" || (stroke.modifiers.control && stroke.key == "[")
}

fn is_app_binding(binding: &KeyBinding) -> bool {
    let action = binding.action().name();
    !action.starts_with("input::") || matches!(action, "input::Copy" | "input::Search")
}

fn copy_register(text: &Rope, range: Range<usize>, linewise: bool, cx: &mut App) {
    let mut copied = text.slice(range.clone()).to_string();

    if linewise && !copied.ends_with('\n') {
        copied.push_str(newline(text, range.start));
    }

    if !copied.is_empty() {
        cx.write_to_clipboard(ClipboardItem::new_string_with_json_metadata(
            copied,
            serde_json::json!({ "request_eagle_vim_linewise": linewise }),
        ));
    }
}

fn row_after(text: &Rope, cursor: usize, count: usize) -> usize {
    (text.offset_to_point(cursor).row + count - 1).min(text.lines_len() - 1)
}

fn line_span(text: &Rope, cursor: usize, count: usize) -> Range<usize> {
    let row = row_after(text, cursor, count);
    lines(text, cursor, text.line_start_offset(row))
}

fn next_match(
    matches: &[Range<usize>],
    cursor: usize,
    count: usize,
    forward: bool,
) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }

    let len = matches.len();
    let index = if forward {
        (matches.partition_point(|range| range.start <= cursor) + count - 1) % len
    } else {
        (matches.partition_point(|range| range.start < cursor) + len - count % len) % len
    };

    Some(matches[index].start)
}

fn without_newline(text: &str) -> &str {
    text.strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text)
}

impl Focusable for Vim {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Vim {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.enabled {
            return Empty.into_any_element();
        }

        div()
            .debug_selector(|| "vim-mode-indicator".into())
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(self.mode.label())
            .into_any_element()
    }
}
