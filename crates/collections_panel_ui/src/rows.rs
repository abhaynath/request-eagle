use std::{cell::Cell, path::PathBuf, rc::Rc};

use collection::MovePlacement;
use gpui_kit::component::{
    button::{Button, ButtonVariants},
    input::Input,
    menu::{ContextMenuExt, DropdownMenu as _, PopupMenu, PopupMenuItem},
    tooltip::Tooltip,
    *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};
use request_eagle_theme::{method_label, protocol_icon};

use super::{
    actions::{DeleteItem, RenameItem},
    dragging::DraggedItem,
    editing::NewItem,
    panel::{CollectionPanel, CollectionPanelEvent},
    tree::ItemKind,
};

/// How far each level of the tree is indented, in rems.
const INDENT: f32 = 1.;
/// The space before the first level, in rems.
const INSET: f32 = 0.25;
/// The column where branches show their chevron and requests leave a gap,
/// so a request's method starts where a folder's icon does, in rems.
const CHEVRON: f32 = 1.;

const OPEN_IN_FILE_MANAGER_LABEL: &str = if cfg!(target_os = "macos") {
    "Open in Finder"
} else if cfg!(windows) {
    "Open in Explorer"
} else {
    "Open in File Manager"
};

type MenuBuilder = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;
type PanelMenuAction =
    fn(&mut CollectionPanel, PathBuf, &mut Window, &mut Context<CollectionPanel>);

impl CollectionPanel {
    pub(super) fn row(&self, row: usize, cx: &Context<Self>) -> AnyElement {
        let index = self.visible[row];
        let item = &self.tree.items[index];

        if item.kind == ItemKind::Empty {
            return self.empty_row(row, cx);
        }

        // A linked collection is only removed from the app; its folder stays.
        let is_collection = item.kind == ItemKind::Collection;
        let linked = is_collection && self.collections.read(cx).registry().is_linked(&item.path);
        let delete_label = match item.kind {
            ItemKind::Collection if linked => "Remove collection",
            ItemKind::Collection => "Delete collection",
            ItemKind::Folder => "Delete folder",
            ItemKind::Request(_) | ItemKind::Empty => "Delete request",
        };

        if self.pending_delete.as_ref() == Some(&item.path) {
            return self.delete_prompt(index, delete_label, linked, cx);
        }

        let git_changes = is_collection
            .then(|| self.git_changes.get(&item.path).copied())
            .flatten();
        let menu = self.row_menu(index, delete_label, cx);
        let expanded = !self.query.is_empty() || !self.collapsed.contains(&index);
        let selected = self.selected == Some(index);
        let theme = cx.theme();
        let drop_position = self
            .drop_target
            .filter(|(target, _)| *target == index && cx.has_active_drag())
            .map(|(_, placement)| placement);
        let rename = self
            .rename
            .as_ref()
            .filter(|rename| rename.path == item.path);
        let (chevron, folder_icon) = if expanded {
            (IconName::ChevronDown, IconName::FolderOpen)
        } else {
            (IconName::ChevronRight, IconName::FolderClosed)
        };

        let label = if let Some(rename) = rename {
            div()
                .id("sidebar-rename-editor")
                .debug_selector(|| "sidebar-rename-editor".into())
                .flex_1()
                .min_w_0()
                .capture_key_down(cx.listener(Self::on_rename_key_down))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(Input::new(&rename.input).small())
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .text_ellipsis()
                .when(is_collection, |this| this.font_weight(FontWeight::MEDIUM))
                .child(item.label.clone())
                .into_any_element()
        };

        let content = row_body(item.depth, 0., cx)
            .text_sm()
            .when(selected, |this| {
                this.bg(theme.tokens.sidebar_accent.background)
                    .text_color(theme.sidebar_accent_foreground)
            })
            .when(!selected, |this| {
                this.hover(|style| style.bg(theme.sidebar_accent.opacity(0.55)))
            })
            .when(drop_position == Some(MovePlacement::Inside), |this| {
                this.bg(theme.info.opacity(0.25))
            })
            .child(
                div()
                    .flex_none()
                    .w(rems(CHEVRON))
                    .flex()
                    .justify_center()
                    .text_color(theme.muted_foreground)
                    .when(item.is_branch(), |this| {
                        this.child(Icon::new(chevron).size_3())
                    }),
            )
            .map(|this| match item.kind {
                ItemKind::Request(method) => {
                    this.child(div().flex_none().mr_1().child(method_label(method, cx)))
                }
                ItemKind::Folder => this.child(
                    Icon::new(folder_icon)
                        .size(rems(0.875))
                        .flex_none()
                        .mr_1()
                        .text_color(theme.muted_foreground),
                ),
                // Collections are the roots of the tree, so their name is enough.
                ItemKind::Collection | ItemKind::Empty => this,
            })
            .child(label)
            .when(rename.is_none(), |this| {
                this.when(linked, |this| {
                    let tooltip: SharedString =
                        format!("Opened from {}", item.path.display()).into();
                    this.child(
                        div()
                            .id(("collection-linked", index))
                            .flex_none()
                            .text_color(theme.muted_foreground)
                            .tooltip(move |window, cx| {
                                Tooltip::new(tooltip.clone()).build(window, cx)
                            })
                            .child(Icon::default().path("icons/link.svg").size_3()),
                    )
                })
                .when_some(git_changes, |this, count| {
                    let tooltip: SharedString = match count {
                        1 => "1 change not committed".into(),
                        count => format!("{count} changes not committed").into(),
                    };
                    this.child(
                        h_flex()
                            .id(("collection-git-changes", index))
                            .debug_selector(move || format!("collection-git-changes-{index}"))
                            .flex_none()
                            .gap_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .tooltip(move |window, cx| {
                                Tooltip::new(tooltip.clone()).build(window, cx)
                            })
                            .child(div().size(rems(0.375)).rounded_full().bg(theme.warning))
                            .child(format!("{count}")),
                    )
                })
                .child(self.overflow_menu_slot(index, selected, menu.clone(), cx))
            });

        let el = row_shell(ElementId::Path(item.path.clone().into()), index)
            .relative()
            .group("collection-row")
            .child(content)
            .when_some(
                drop_position.filter(|&p| p != MovePlacement::Inside),
                |this, placement| {
                    let line = div()
                        .absolute()
                        .left_2()
                        .right_2()
                        .h(rems(0.125))
                        .bg(theme.info);
                    this.child(if placement == MovePlacement::Before {
                        line.top_0()
                    } else {
                        line.bottom_0()
                    })
                },
            )
            .when(rename.is_none() && !is_collection, |this| {
                let drag_view = cx.entity().downgrade();
                let drag = DraggedItem {
                    path: item.path.clone(),
                    label: item.label.clone(),
                    owner: cx.entity_id(),
                };
                this.on_drag(drag, move |drag, _, window, cx| {
                    let _ = drag_view.update(cx, |this, cx| {
                        this.pending_delete = None;
                        this.drop_target = None;
                        this.select_row(row, cx);
                        window.focus(&this.focus, cx);
                    });
                    cx.new(|_| drag.clone())
                })
            });

        self.with_drop_handlers(el, index, cx)
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                // Quick presses after a branch toggle toggle that branch again,
                // even if collapsing it moved another row under the pointer.
                let index = match &this.clicked_branch {
                    Some(path) if event.click_count() > 1 => this.tree.index_of(path),
                    _ => Some(index),
                };
                let Some(index) = index else {
                    return;
                };
                let Ok(row) = this.visible.binary_search(&index) else {
                    return;
                };

                window.focus(&this.focus, cx);
                this.select_row(row, cx);

                // Branches expand or collapse; requests and the collections a
                // click leaves expanded open a tab.
                if this.tree.items[index].is_branch() {
                    this.toggle(index, cx);
                    this.clicked_branch = Some(this.tree.items[index].path.clone());
                }
                if this.query.is_empty() && this.collapsed.contains(&index) {
                    return;
                }
                this.open(index, cx);
            }))
            .capture_any_mouse_down(
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    if event.button == MouseButton::Right {
                        window.focus(&this.focus, cx);
                        this.select_row(row, cx);
                    }
                }),
            )
            .context_menu(move |popup, window, cx| menu(popup, window, cx))
            .into_any_element()
    }

    fn delete_prompt(
        &self,
        index: usize,
        delete_label: &'static str,
        linked: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let path = self.tree.items[index].path.clone();
        let theme = cx.theme();
        let (confirm_label, confirm_tooltip) = if linked {
            (
                "Remove",
                "Remove from Request Eagle, keeping the folder (Enter)",
            )
        } else {
            ("Delete", "Confirm deletion (Enter)")
        };

        row_shell(ElementId::Path(path.into()), index)
            .track_focus(&self.delete_focus)
            .child(
                h_flex()
                    .debug_selector(|| "sidebar-delete-prompt".into())
                    .size_full()
                    .rounded(theme.radius_tokens().md)
                    .px_2()
                    .gap_1()
                    .bg(theme.sidebar_accent)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .child(format!("{delete_label}?")),
                    )
                    .child(
                        Button::new("confirm-sidebar-delete")
                            .debug_selector(|| "confirm-sidebar-delete".into())
                            .label(confirm_label)
                            .tooltip(confirm_tooltip)
                            .xsmall()
                            .danger()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.confirm_delete(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("cancel-sidebar-delete")
                            .debug_selector(|| "cancel-sidebar-delete".into())
                            .label("Cancel")
                            .tooltip("Cancel deletion (Escape)")
                            .xsmall()
                            .ghost()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.cancel_edit(window, cx)),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Shown while the row is hovered, selected or its menu is open, as the
    /// context menu's twin.
    fn overflow_menu_slot(
        &self,
        index: usize,
        selected: bool,
        menu: MenuBuilder,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let item = &self.tree.items[index];
        let menu_open = self.menu_row.as_ref() == Some(&item.path);
        let menu_view = cx.entity().downgrade();
        let menu_path = item.path.clone();

        div()
            .id(("collection-row-menu-slot", index))
            .flex_none()
            .when(!selected && !menu_open, |this| {
                this.invisible()
                    .group_hover("collection-row", |this| this.visible())
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                Button::new(("collection-row-menu", index))
                    .debug_selector(move || format!("collection-row-menu-{index}"))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Ellipsis)
                    .accessibility_label(format!("More actions for {}", item.label))
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |popup, window, cx| {
                        menu(popup, window, cx)
                    })
                    .on_open_change(move |&open, _, cx| {
                        let path = menu_path.clone();
                        let _ = menu_view.update(cx, |this, cx| {
                            if open {
                                this.menu_row = Some(path);
                            } else if this.menu_row.as_ref() == Some(&path) {
                                this.menu_row = None;
                            }
                            cx.notify();
                        });
                    }),
            )
    }

    fn with_drop_handlers(
        &self,
        row: Stateful<Div>,
        index: usize,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let row_bounds = bounds.clone();

        row.on_drag_move(
            cx.listener(move |this, event: &DragMoveEvent<DraggedItem>, _, cx| {
                this.drag_over_row(index, event, cx);
            }),
        )
        .child(
            canvas(move |bounds, _, _| row_bounds.set(bounds), |_, _, _, _| {})
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
        )
        .on_drop(cx.listener(move |this, drag: &DraggedItem, window, cx| {
            this.drop_on_row(index, drag, bounds.get(), window, cx);
        }))
    }

    /// Stands in for the contents of an empty collection or folder, with a
    /// shortcut to its first request. Dropping an item on it moves the item
    /// into the branch.
    fn empty_row(&self, row: usize, cx: &Context<Self>) -> AnyElement {
        let index = self.visible[row];
        let item = &self.tree.items[index];
        let collection = item
            .parent
            .is_some_and(|parent| self.tree.items[parent].kind == ItemKind::Collection);
        let parent_path = item.path.clone();
        let theme = cx.theme();
        let dropping = self
            .drop_target
            .is_some_and(|(target, _)| target == index && cx.has_active_drag());
        let message = if collection {
            "This collection is empty."
        } else {
            "This folder is empty."
        };

        let el = row_shell(("collection-empty", index), index).child(
            row_body(item.depth, CHEVRON, cx)
                .text_xs()
                .text_color(theme.muted_foreground)
                .when(dropping, |this| this.bg(theme.info.opacity(0.25)))
                // In a narrow sidebar the message gives way, so the
                // shortcut stays in reach.
                .child(div().min_w_0().ml_1().truncate().child(message))
                .child(
                    div().flex_none().child(
                        Button::new(("collection-empty-add", index))
                            .debug_selector(move || format!("collection-empty-add-{index}"))
                            .link()
                            .xsmall()
                            .label("Add a request")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.create(NewItem::Http(&parent_path), window, cx)
                            })),
                    ),
                ),
        );

        self.with_drop_handlers(el, index, cx).into_any_element()
    }

    /// What right-clicking a row or its "…" button offers.
    fn row_menu(
        &self,
        index: usize,
        delete_label: &'static str,
        cx: &Context<Self>,
    ) -> MenuBuilder {
        let item = &self.tree.items[index];
        let branch = item.is_branch();
        let view = cx.entity().downgrade();
        let focus = self.focus.clone();
        let path = item.path.clone();
        let run_label = if item.kind == ItemKind::Collection {
            "Run collection"
        } else {
            "Run folder"
        };

        Rc::new(move |menu, _, cx| {
            // Resolve shortcuts in the tree's key context. Clicks still run
            // the item handlers, which target the clicked row's path.
            let menu = menu.action_context(focus.clone());
            let reveal_path = path.clone();
            let copied_path = path.to_string_lossy().into_owned();
            let on_panel = |item: PopupMenuItem, action: PanelMenuAction| {
                let (view, path) = (view.clone(), path.clone());
                item.on_click(move |_, window, cx| {
                    let (view, path) = (view.clone(), path.clone());
                    window.defer(cx, move |window, cx| {
                        let _ = view.update(cx, |this, cx| action(this, path, window, cx));
                    });
                })
            };

            let menu = if branch {
                let muted = cx.theme().muted_foreground;
                let run_icon = Icon::default()
                    .path("icons/square-play.svg")
                    .text_color(muted);
                // New requests show their protocol icons, as in the tab bar's
                // new tab menu, and folders their tree icon.
                menu.item(on_panel(
                    PopupMenuItem::new(run_label).icon(run_icon),
                    |_, path, _, cx| cx.emit(CollectionPanelEvent::Run(path)),
                ))
                .separator()
                .item(on_panel(
                    PopupMenuItem::new("New Request").icon(protocol_icon("HTTP", cx)),
                    |this, path, window, cx| this.create(NewItem::Http(&path), window, cx),
                ))
                .item(on_panel(
                    PopupMenuItem::new("New gRPC Request").icon(protocol_icon("gRPC", cx)),
                    |this, path, window, cx| this.create(NewItem::Grpc(&path), window, cx),
                ))
                .item(on_panel(
                    PopupMenuItem::new("New WebSocket").icon(protocol_icon("WS", cx)),
                    |this, path, window, cx| this.create(NewItem::WebSocket(&path), window, cx),
                ))
                .item(on_panel(
                    PopupMenuItem::new("New Folder")
                        .icon(Icon::new(IconName::FolderClosed).text_color(muted)),
                    |this, path, window, cx| this.create(NewItem::Folder(&path), window, cx),
                ))
                .separator()
            } else {
                menu
            };

            let menu = menu.item(on_panel(
                PopupMenuItem::new("Rename").action(Box::new(RenameItem)),
                |this, path, window, cx| this.begin_rename(this.tree.index_of(&path), window, cx),
            ));
            let menu = if branch {
                menu
            } else {
                menu.item(on_panel(
                    PopupMenuItem::new("Duplicate request"),
                    |this, path, window, cx| this.duplicate_request(path, window, cx),
                ))
            };

            menu.item(
                PopupMenuItem::new(OPEN_IN_FILE_MANAGER_LABEL)
                    .on_click(move |_, _, cx| cx.reveal_path(&reveal_path)),
            )
            .item(PopupMenuItem::new("Copy Path").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copied_path.clone()));
            }))
            .separator()
            .item(on_panel(
                PopupMenuItem::new(delete_label).action(Box::new(DeleteItem)),
                |this, path, window, cx| this.request_delete(this.tree.index_of(&path), window, cx),
            ))
        })
    }
}

fn row_shell(id: impl Into<ElementId>, index: usize) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || format!("collection-row-{index}"))
        .h_8()
        .w_full()
        .px_2()
}

fn row_body(depth: usize, extra_indent: f32, cx: &App) -> Div {
    h_flex()
        .relative()
        .size_full()
        .rounded(cx.theme().radius_tokens().md)
        .pl(rems(INSET + INDENT * depth as f32 + extra_indent))
        .pr_1()
        .gap_1()
        .children(indent_guides(depth, cx))
}

/// A line under the chevron of each branch that holds the row, so nesting
/// reads at a glance.
fn indent_guides(depth: usize, cx: &App) -> impl Iterator<Item = AnyElement> + use<> {
    let color = cx.theme().sidebar_border;

    (0..depth).map(move |level| {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(rems(INSET + INDENT * level as f32 + CHEVRON / 2.))
            .w(px(1.))
            .bg(color)
            .into_any_element()
    })
}
