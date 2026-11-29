use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

use flow::{Flow, FlowLibrary, FlowLibraryError, SavedFlow};
use gpui_kit::component::{
    button::*,
    menu::{ContextMenuExt, DropdownMenu as _, PopupMenu, PopupMenuItem},
    scroll::Scrollbar,
    *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::sidebar_ui::{
    InlineRename, confirm_row, deferred_menu_item, empty_state, error_banner, list_nav_index,
    menu_item, render_rename_input, row_box, sidebar_row,
};

type MenuBuilder = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

pub(crate) enum FlowPanelEvent {
    Open(SavedFlow),
    Renamed {
        path: PathBuf,
        name: SharedString,
    },
    Deleted {
        path: PathBuf,
    },
    /// The flows were read from disk again.
    Refreshed,
}

/// The sidebar section that lists saved flows. Flows are saved apart from
/// collections, like Postman's.
pub(crate) struct FlowPanel {
    library: FlowLibrary,
    selected: Option<PathBuf>,
    rename: Option<InlineRename<PathBuf>>,
    pending_delete: Option<PathBuf>,
    /// The row whose "…" menu is open, which keeps its button shown.
    menu_row: Option<PathBuf>,
    error: Option<String>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    /// Counts the changes made to the flows here, so that reading them from
    /// disk in the background does not undo one made meanwhile.
    revision: u64,
    refreshing: Option<Task<()>>,
    /// Whether another refresh was asked for while one was reading.
    refresh_pending: bool,
}

impl EventEmitter<FlowPanelEvent> for FlowPanel {}

impl FlowPanel {
    pub(crate) fn new(library: FlowLibrary, cx: &mut Context<Self>) -> Self {
        Self {
            library,
            selected: None,
            rename: None,
            pending_delete: None,
            menu_row: None,
            error: None,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
            revision: 0,
            refreshing: None,
            refresh_pending: false,
        }
    }

    pub(crate) fn count(&self) -> usize {
        self.library.flows().len()
    }

    pub(crate) fn flows(&self) -> &[SavedFlow] {
        self.library.flows()
    }

    pub(crate) fn get(&self, path: &Path) -> Option<&SavedFlow> {
        self.library.get(path)
    }

    pub(crate) fn contains_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
            || self
                .rename
                .as_ref()
                .is_some_and(|rename| rename.input.focus_handle(cx).is_focused(window))
    }

    /// Save a new flow with a Start block and select it. Returns its path.
    pub(crate) fn create(&mut self, cx: &mut Context<Self>) -> Option<PathBuf> {
        self.rename = None;
        self.pending_delete = None;

        self.revision += 1;
        match self.library.create("New Flow", Flow::starter()) {
            Ok(path) => {
                self.error = None;
                self.select(path.clone(), cx);
                Some(path)
            }
            Err(error) => {
                self.error = Some(format!("Could not create flow: {error}"));
                cx.notify();
                None
            }
        }
    }

    /// Save a flow tab's blocks and connections, unless the flow changed
    /// outside the app. `outside_changes` is the flow's count when the tab
    /// opened it: a rename since can have read a changed flow from the file.
    pub(crate) fn save(
        &mut self,
        path: &Path,
        expected_id: &str,
        outside_changes: u64,
        flow: Flow,
    ) -> Result<(), FlowLibraryError> {
        // A file that holds another flow by now is reported as replaced.
        if self.library.get(path).is_some_and(|saved| {
            saved.id == expected_id && saved.outside_changes != outside_changes
        }) {
            return Err(FlowLibraryError::ChangedOnDisk);
        }

        self.revision += 1;
        self.library.update(path, expected_id, flow)
    }

    /// Save a flow tab's blocks and connections over the changes made to
    /// the flow outside the app.
    pub(crate) fn overwrite(
        &mut self,
        path: &Path,
        expected_id: &str,
        flow: Flow,
    ) -> Result<(), FlowLibraryError> {
        self.revision += 1;
        self.library.overwrite(path, expected_id, flow)
    }

    /// Read the flows directory again in the background, as after an agent
    /// changed it. Reports [`FlowPanelEvent::Refreshed`] once it is read.
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.refreshing.is_some() {
            self.refresh_pending = true;
            return;
        }

        let directory = self.library.directory().to_path_buf();
        let revision = self.revision;
        self.refreshing = Some(cx.spawn(async move |this, cx| {
            let latest = cx
                .background_executor()
                .spawn(async move { FlowLibrary::load(directory) })
                .await;

            let _ = this.update(cx, |this, cx| {
                this.refreshing = None;
                // What was read can miss a change made here meanwhile, and
                // another refresh was asked for after it started. One more
                // serves both.
                if this.revision != revision || std::mem::take(&mut this.refresh_pending) {
                    this.refresh(cx);
                    return;
                }

                this.library.take_reloaded(latest);
                let gone = |path: &PathBuf| this.library.get(path).is_none();
                this.selected = this.selected.take().filter(|path| !gone(path));
                this.pending_delete = this.pending_delete.take().filter(|path| !gone(path));
                if this
                    .rename
                    .as_ref()
                    .is_some_and(|rename| gone(&rename.target))
                {
                    this.rename = None;
                }
                cx.emit(FlowPanelEvent::Refreshed);
                cx.notify();
            });
        }));
    }

    fn notify_renamed(&self, path: &Path, cx: &mut Context<Self>) {
        if let Some(saved) = self.library.get(path) {
            cx.emit(FlowPanelEvent::Renamed {
                path: path.to_path_buf(),
                name: saved.name.clone().into(),
            });
        }
        cx.notify();
    }

    /// Take the changes made to a flow's file outside the app.
    pub(crate) fn reload(
        &mut self,
        path: &Path,
        expected_id: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), FlowLibraryError> {
        self.revision += 1;
        self.library.reload(path, expected_id)?;
        // The file can hold another name too.
        self.notify_renamed(path, cx);

        Ok(())
    }

    /// Rename a flow, such as from its tab, unless its file now holds
    /// another flow.
    pub(crate) fn rename(
        &mut self,
        path: &Path,
        expected_id: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), FlowLibraryError> {
        self.revision += 1;
        self.library.rename(path, expected_id, name)?;
        self.notify_renamed(path, cx);

        Ok(())
    }

    /// Select a flow and scroll its row into view.
    fn select(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.selected.as_ref() != Some(&path) {
            self.pending_delete = None;
        }

        if let Some(row) = self
            .library
            .flows()
            .iter()
            .position(|saved| saved.path == path)
        {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        self.selected = Some(path);
        cx.notify();
    }

    fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(saved) = self.library.get(&path) {
            cx.emit(FlowPanelEvent::Open(saved.clone()));
        }
        self.select(path, cx);
    }

    /// Edit a flow's name in its row. Enter saves it; Escape or leaving the
    /// field keeps the name.
    pub(crate) fn begin_rename(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(saved) = self.library.get(&path) else {
            return;
        };
        let name = saved.name.clone();
        self.error = None;
        self.select(path.clone(), cx);
        self.pending_delete = None;

        self.rename = Some(InlineRename::new(
            path,
            name,
            window,
            cx,
            Self::commit_rename,
            |this, _, cx| {
                this.rename = None;
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rename) = self.rename.take() else {
            return;
        };
        let name = rename.value(cx);
        let id = self
            .library
            .get(&rename.target)
            .map(|saved| saved.id.clone());

        if let Some(id) = id
            && !name.is_empty()
            && let Err(error) = self.rename(&rename.target, &id, &name, cx)
        {
            self.error = Some(format!("Could not rename flow: {error}"));
        }

        // The new name can sort the flow elsewhere in the list.
        self.select(rename.target, cx);
        window.focus(&self.focus, cx);
    }

    fn duplicate(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.revision += 1;
        match self.library.duplicate(&path) {
            Ok(copy) => {
                self.error = None;
                self.open(copy, cx);
            }
            Err(error) => {
                self.error = Some(format!("Could not duplicate flow: {error}"));
                cx.notify();
            }
        }
    }

    fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.pending_delete.take() {
            self.revision += 1;
            match self.library.delete(&path) {
                Ok(()) => {
                    self.error = None;
                    if self.selected.as_ref() == Some(&path) {
                        self.selected = None;
                    }
                    cx.emit(FlowPanelEvent::Deleted { path });
                }
                Err(error) => self.error = Some(format!("Could not delete flow: {error}")),
            }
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
        let flows = self.library.flows();
        if flows.is_empty() || event.keystroke.modifiers != Modifiers::default() {
            return;
        }

        let row = self
            .selected
            .as_ref()
            .and_then(|path| flows.iter().position(|saved| saved.path == *path));
        let key = event.keystroke.key.as_str();

        if let Some(next) = list_nav_index(key, row, flows.len()) {
            self.select(flows[next].path.clone(), cx);
            cx.stop_propagation();
            return;
        }

        match key {
            "enter" if self.pending_delete.is_some() => self.confirm_delete(window, cx),
            "enter" => self.open(flows[row.unwrap_or(0)].path.clone(), cx),
            "escape" if self.pending_delete.is_some() => {
                self.pending_delete = None;
                cx.notify();
            }
            _ => return,
        }

        cx.stop_propagation();
    }

    /// What right-clicking a flow or its "…" button offers.
    fn row_menu(&self, path: PathBuf, cx: &mut Context<Self>) -> MenuBuilder {
        let view = cx.entity().downgrade();

        Rc::new(move |menu, _, _| {
            let copied_path = path.to_string_lossy().into_owned();

            menu.item(menu_item("Open", &view, &path, |this, path, _, cx| {
                this.open(path, cx)
            }))
            .item(deferred_menu_item(
                "Rename",
                &view,
                &path,
                Self::begin_rename,
            ))
            .item(menu_item("Duplicate", &view, &path, |this, path, _, cx| {
                this.duplicate(path, cx)
            }))
            .item(PopupMenuItem::new("Copy Path").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copied_path.clone()));
            }))
            .separator()
            .item(deferred_menu_item(
                "Delete Flow",
                &view,
                &path,
                |this, path, window, cx| {
                    this.pending_delete = Some(path);
                    window.focus(&this.focus, cx);
                    cx.notify();
                },
            ))
        })
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let saved = &self.library.flows()[index];
        let path = saved.path.clone();
        let name: SharedString = saved.name.clone().into();

        if self.pending_delete.as_ref() == Some(&path) {
            return confirm_row(
                "flow-delete",
                "Delete flow?",
                "Delete",
                ("Confirm deletion (Enter)", "Cancel deletion (Escape)"),
                cx.listener(|this, _, window, cx| this.confirm_delete(window, cx)),
                cx.listener(|this, _, window, cx| this.cancel_delete(window, cx)),
                cx,
            )
            .id(("flow-row", index))
            .debug_selector(move || format!("flow-row-{index}"))
            .into_any_element();
        }

        let menu = self.row_menu(path.clone(), cx);
        let selected = self.selected.as_ref() == Some(&path);
        let menu_open = self.menu_row.as_ref() == Some(&path);
        let rename = self.rename.as_ref().filter(|rename| rename.target == path);
        let menu_view = cx.entity().downgrade();
        let menu_path = path.clone();
        let click_path = path.clone();
        let select_path = path.clone();

        let label_or_editor = match rename {
            Some(rename) => render_rename_input(
                "flow-rename-editor",
                &rename.input,
                None,
                cx.listener(|this, _, window, cx| {
                    this.rename = None;
                    window.focus(&this.focus, cx);
                    cx.notify();
                }),
            ),
            None => div()
                .flex_1()
                .min_w_0()
                .text_ellipsis()
                .child(name.clone())
                .into_any_element(),
        };

        let menu_button = Button::new(("flow-row-menu", index))
            .debug_selector(move || format!("flow-row-menu-{index}"))
            .ghost()
            .xsmall()
            .icon(IconName::Ellipsis)
            .accessibility_label(format!("More actions for {name}"))
            .dropdown_menu_with_anchor(Anchor::TopRight, {
                let menu = menu.clone();
                move |popup, window, cx| menu(popup, window, cx)
            })
            .on_open_change(move |open, _, cx| {
                let open = *open;
                let path = menu_path.clone();
                let _ = menu_view.update(cx, |this, cx| {
                    if open {
                        this.menu_row = Some(path);
                    } else if this.menu_row.as_ref() == Some(&path) {
                        this.menu_row = None;
                    }
                    cx.notify();
                });
            });

        let content = row_box(selected, cx)
            .child(
                Icon::default()
                    .path("icons/workflow.svg")
                    .size(rems(0.875))
                    .flex_none()
                    .text_color(cx.theme().chart_4),
            )
            .child(label_or_editor)
            .when(rename.is_none(), |this| {
                // Shown while the row is hovered, selected or its menu is open,
                // as the context menu's twin.
                this.child(
                    div()
                        .id(("flow-row-menu-slot", index))
                        .flex_none()
                        .when(!selected && !menu_open, |this| {
                            this.invisible()
                                .group_hover("flow-row", |this| this.visible())
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(menu_button),
                )
            });

        sidebar_row(
            ("flow-row", index),
            move || format!("flow-row-{index}"),
            content,
            &self.focus,
            cx.listener(move |this, _, _, cx| this.open(click_path.clone(), cx)),
            cx.listener(move |this, _, _, cx| this.select(select_path.clone(), cx)),
        )
        .group("flow-row")
        .context_menu(move |popup, window, cx| menu(popup, window, cx))
        .into_any_element()
    }
}

impl Focusable for FlowPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for FlowPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.library.flows().len();
        let skipped = self.library.skipped().len();

        v_flex()
            .debug_selector(|| "flows-sidebar".into())
            .size_full()
            .when_some(self.error.clone(), |this, error| {
                this.child(error_banner(error, cx))
            })
            // Only the count: request-eagle-cli tells agents which files and why.
            .when(skipped > 0, |this| {
                this.child(
                    h_flex()
                        .debug_selector(|| "flows-skipped".into())
                        .px_3()
                        .pb_2()
                        .gap_1()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(Icon::new(IconName::TriangleAlert).xsmall())
                        .child(match skipped {
                            1 => "Couldn't load 1 file".to_owned(),
                            count => format!("Couldn't load {count} files"),
                        }),
                )
            })
            .child(
                div()
                    .id("flows-list")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::on_key_down))
                    .child(if count == 0 {
                        empty_state(
                            "No flows yet",
                            "Create one to chain requests on a canvas, without writing a \
                             script.",
                            cx,
                        )
                        .into_any_element()
                    } else {
                        // Only the rows in view are built, however many flows there are.
                        uniform_list(
                            "flows-scroll",
                            count,
                            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                range.map(|index| this.row(index, cx)).collect()
                            }),
                        )
                        .size_full()
                        .track_scroll(&self.scroll)
                        .into_any_element()
                    })
                    .when(count > 0, |this| {
                        this.child(Scrollbar::vertical(&self.scroll))
                    }),
            )
    }
}
