use std::path::PathBuf;

use collection::MovePlacement;
use gpui_kit::{component::*, *};

use super::{CollectionPanel, tree::ItemKind};

#[derive(Clone)]
pub(super) struct DraggedItem {
    pub path: PathBuf,
    pub label: SharedString,
    pub owner: EntityId,
}

impl Render for DraggedItem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px_3()
            .py_1()
            .rounded(theme.radius_tokens().md)
            .bg(theme.sidebar_accent)
            .text_color(theme.sidebar_foreground)
            .text_sm()
            .child(self.label.clone())
    }
}

impl CollectionPanel {
    pub(super) fn drag_over_row(
        &mut self,
        index: usize,
        event: &DragMoveEvent<DraggedItem>,
        cx: &mut Context<Self>,
    ) {
        let drag = event.drag(cx);
        if drag.owner != cx.entity_id() {
            return;
        }
        if !event.bounds.contains(&event.event.position) {
            if self.drop_target.is_some_and(|(target, _)| target == index) {
                self.drop_target = None;
                cx.notify();
            }
            return;
        }

        let target = self
            .drop_placement(index, drag, event.bounds, event.event.position)
            .map(|placement| (index, placement));
        if self.drop_target != target {
            self.drop_target = target;
            cx.notify();
        }
    }

    pub(super) fn drop_on_row(
        &mut self,
        index: usize,
        drag: &DraggedItem,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if drag.owner != cx.entity_id() {
            return;
        }
        // A quick drag may arrive without a separate hover event.
        let Some(placement) = self.drop_placement(index, drag, bounds, window.mouse_position())
        else {
            return;
        };

        self.drop_target = None;
        let target = self.tree.items[index].path.clone();
        let Some(destination) = self.edit_collections(
            "Could not move item",
            |collections, cx| collections.move_entry(&drag.path, &target, placement, cx),
            cx,
        ) else {
            return;
        };

        self.clear_transient_state();
        self.reveal(&destination, Some((&drag.path, &destination)), window, cx);
        if let Some(row) = self.selected_row() {
            self.select_row(row, cx);
        }
        window.focus(&self.focus, cx);
    }

    fn drop_placement(
        &self,
        index: usize,
        drag: &DraggedItem,
        bounds: Bounds<Pixels>,
        position: Point<Pixels>,
    ) -> Option<MovePlacement> {
        let item = &self.tree.items[index];
        let y = position.y - bounds.top();
        let placement = match item.kind {
            // Dropping on an empty branch's placeholder moves into the branch.
            ItemKind::Collection | ItemKind::Empty => MovePlacement::Inside,
            ItemKind::Folder if y < bounds.size.height / 4. => MovePlacement::Before,
            ItemKind::Folder if y > bounds.size.height * 0.75 => MovePlacement::After,
            ItemKind::Folder => MovePlacement::Inside,
            ItemKind::Request(_) if y < bounds.size.height / 2. => MovePlacement::Before,
            ItemKind::Request(_) => MovePlacement::After,
        };
        let parent = if placement == MovePlacement::Inside {
            item.path.as_path()
        } else {
            item.path.parent().unwrap()
        };
        (drag.path != item.path && !parent.starts_with(&drag.path)).then_some(placement)
    }
}
