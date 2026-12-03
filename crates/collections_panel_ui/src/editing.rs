use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};

use collection::{CollectionEditError, Collections};
use gpui_kit::{
    component::input::{InputEvent, InputState},
    *,
};
use request::Request;

use super::{
    panel::CollectionPanel,
    tree::{CollectionTree, ItemKind, TreeItem},
};

pub(super) enum NewItem<'a> {
    Collection,
    Http(&'a Path),
    Grpc(&'a Path),
    WebSocket(&'a Path),
    Folder(&'a Path),
}

pub(super) struct RenameEditor {
    pub path: PathBuf,
    pub input: Entity<InputState>,
    _subscription: Subscription,
}

impl CollectionPanel {
    pub fn create_collection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.create(NewItem::Collection, window, cx);
    }

    pub(super) fn create(
        &mut self,
        item: NewItem<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.edit_collections(
            "Could not create item",
            |c, cx| match item {
                NewItem::Collection => c.create_collection(cx),
                NewItem::Http(parent) => c.create_request(parent, cx),
                NewItem::Grpc(parent) => {
                    let req = Request::Grpc(Default::default());
                    c.create_request_with(parent, "New gRPC Request", req, cx)
                }
                NewItem::WebSocket(parent) => {
                    let req = Request::WebSocket(Default::default());
                    c.create_request_with(parent, "New WebSocket", req, cx)
                }
                NewItem::Folder(parent) => c.create_folder(parent, cx),
            },
            cx,
        ) else {
            return;
        };

        self.clear_transient_state();
        self.reveal(&path, None, window, cx);
        if let Some(row) = self.selected_row() {
            self.scroll_handle
                .scroll_to_item(row, ScrollStrategy::Nearest);
        }
        self.begin_rename(self.selected, window, cx);
    }

    pub(super) fn duplicate_request(
        &mut self,
        path: PathBuf,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(created) = self.edit_collections(
            "Could not duplicate request",
            |collections, cx| collections.duplicate_request(&path, cx),
            cx,
        ) else {
            return;
        };

        // Creating the file already selects it. Open the copy so it can be edited.
        if let Some(index) = self.tree.index_of(&created) {
            self.open(index, cx);
        }
    }

    pub(super) fn clear_transient_state(&mut self) {
        self.rename = None;
        self.pending_delete = None;
        self.error = None;
    }

    pub(super) fn edit_collections<T>(
        &mut self,
        error_prefix: &str,
        edit: impl FnOnce(&mut Collections, &mut Context<Collections>) -> Result<T, CollectionEditError>,
        cx: &mut Context<Self>,
    ) -> Option<T> {
        match self.collections.update(cx, edit) {
            Ok(value) => Some(value),
            Err(error) => {
                self.error = Some(format!("{error_prefix}: {error}"));
                cx.notify();
                None
            }
        }
    }

    fn non_empty_item(&self, index: Option<usize>) -> Option<(usize, &TreeItem)> {
        let index = index?;
        self.tree
            .items
            .get(index)
            .filter(|item| item.kind != ItemKind::Empty)
            .map(|item| (index, item))
    }

    pub(super) fn begin_rename(
        &mut self,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((index, item)) = self.non_empty_item(index) else {
            return;
        };
        let path = item.path.clone();
        let name = item.label.clone();

        self.clear_transient_state();
        self.selected = Some(index);

        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).default_value(name);
            input.select_all(window, cx);
            input.focus(window, cx);
            input
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.commit_rename(window, cx),
                InputEvent::Blur => {
                    this.rename = None;
                    cx.notify();
                }
                _ => {}
            },
        );
        self.rename = Some(RenameEditor {
            path,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(super) fn on_rename_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape" {
            self.cancel_edit(window, cx);
            cx.stop_propagation();
        }
    }

    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rename) = &self.rename else { return };
        let path = rename.path.clone();
        let name = rename.input.read(cx).value();
        let Some(destination) = self.edit_collections(
            "Could not rename",
            |collections, cx| collections.rename(&path, &name, cx),
            cx,
        ) else {
            return;
        };

        self.clear_transient_state();
        self.rebuild_tree(Some(&destination), Some((&path, &destination)), cx);
        window.focus(&self.focus, cx);
    }

    pub(super) fn request_delete(
        &mut self,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((index, item)) = self.non_empty_item(index) else {
            return;
        };
        let path = item.path.clone();

        self.clear_transient_state();
        if let Ok(row) = self.visible.binary_search(&index) {
            self.select_row(row, cx);
        }
        self.pending_delete = Some(path);
        window.focus(&self.delete_focus, cx);
        cx.notify();
    }

    pub(super) fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_transient_state();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn on_delete_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending_delete.is_none() || !self.delete_focus.contains_focused(window, cx) {
            return;
        }

        match event.keystroke.key.as_str() {
            "escape" => self.cancel_edit(window, cx),
            "enter" if event.keystroke.modifiers == Modifiers::default() => {
                self.confirm_delete(window, cx);
            }
            // Repeating the delete key must never confirm or collapse the prompt.
            "backspace" | "space" | "left" | "right" if self.delete_focus.is_focused(window) => {}
            _ => return,
        }

        cx.stop_propagation();
    }

    pub(super) fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.pending_delete.clone() else {
            return;
        };
        let row = self.selected_row().unwrap_or(0);

        // A linked collection's folder stays; only the app forgets it.
        if self
            .edit_collections(
                "Could not delete",
                |c, cx| {
                    if c.registry().is_linked(&path) {
                        c.unlink(&path, cx)
                    } else {
                        c.delete(&path, cx)
                    }
                },
                cx,
            )
            .is_none()
        {
            return;
        }

        self.clear_transient_state();
        self.rebuild_tree(None, None, cx);
        if !self.visible.is_empty() {
            self.select_row(row.min(self.visible.len() - 1), cx);
        }
        window.focus(&self.focus, cx);
    }

    /// Clear the filter and expand the ancestors of a created or moved item so
    /// that it is visible, then select it. The item keeps its own collapsed state.
    pub(super) fn reveal(
        &mut self,
        path: &Path,
        renamed: Option<(&Path, &Path)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.query.clear();
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.collapsed.retain(|&index| {
            let item = &self.tree.items[index].path;
            item == path || !path.starts_with(item)
        });
        self.rebuild_tree(Some(path), renamed, cx);
    }

    pub(super) fn rebuild_tree(
        &mut self,
        selected: Option<&Path>,
        renamed: Option<(&Path, &Path)>,
        cx: &mut Context<Self>,
    ) {
        self.rows_task = None;
        let collapsed: HashSet<_> = self
            .collapsed
            .iter()
            .map(|&index| remap_path(&self.tree.items[index].path, renamed))
            .collect();

        let collections = self.collections.read(cx);
        self.tree = Arc::new(CollectionTree::new(collections.registry()));
        self.revision = collections.revision();
        self.collapsed = self.tree.branches_at(&collapsed);
        self.selected = selected.and_then(|path| self.tree.index_of(path));
        self.apply_unfiltered_rows(cx);
    }
}

pub(super) fn remap_path(path: &Path, renamed: Option<(&Path, &Path)>) -> PathBuf {
    renamed
        .and_then(|(old, new)| path.strip_prefix(old).ok().map(|rel| new.join(rel)))
        .unwrap_or_else(|| path.to_path_buf())
}
