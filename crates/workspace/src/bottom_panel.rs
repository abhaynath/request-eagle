use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, button::*, h_flex,
};
use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::actions::{OpenCookies, OpenSettings, ToggleGitPanel, ToggleLeftSidebar};
use crate::git_panel::GitPanel;
use crate::git_state::GitState;
use agent_panel::ToggleAgentPanel;

const TOGGLE_SIDEBAR_BUTTON: &str = "toggle-sidebar";

pub(crate) struct BottomPanel {
    sidebar_visible: Entity<bool>,
    agent_panel_visible: Entity<bool>,
    git: Entity<GitState>,
    git_panel: Entity<GitPanel>,
    _subscriptions: [Subscription; 4],
}

impl BottomPanel {
    pub(crate) fn new(
        sidebar_visible: Entity<bool>,
        agent_panel_visible: Entity<bool>,
        git: Entity<GitState>,
        git_panel: Entity<GitPanel>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = [
            cx.observe(&sidebar_visible, |_, _, cx| cx.notify()),
            cx.observe(&agent_panel_visible, |_, _, cx| cx.notify()),
            cx.observe(&git, |_, _, cx| cx.notify()),
            cx.observe(&git_panel, |_, _, cx| cx.notify()),
        ];

        Self {
            sidebar_visible,
            agent_panel_visible,
            git,
            git_panel,
            _subscriptions: subscriptions,
        }
    }

    /// Where the collections' repositories stand: the branch, the commits to
    /// pull and push, and the changes not committed. It switches the sidebar
    /// to the Git panel and back.
    fn git_status(&self, cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let state = self.git.read(cx);
        let repositories = &state.repositories;
        let statuses: Vec<_> = repositories
            .iter()
            .filter_map(|known| known.status())
            .collect();
        let changes: usize = statuses.iter().map(|status| status.changes.len()).sum();
        let ahead: u32 = statuses.iter().map(|status| status.ahead).sum();
        let behind: u32 = statuses.iter().map(|status| status.behind).sum();
        let tracking = statuses.iter().any(|status| status.upstream.is_some());
        let troubled = repositories
            .iter()
            .any(|known| known.is_interrupted() || matches!(known.status, Some(Err(_))));

        let label = match (state.running, repositories.as_slice()) {
            (Some(action), _) => Some(action.progress().to_owned()),
            (None, []) => None,
            (None, [known]) => Some(
                known
                    .status()
                    .and_then(|status| status.branch.clone())
                    .unwrap_or_else(|| known.repository.name()),
            ),
            (None, repositories) => Some(format!("{} repositories", repositories.len())),
        };
        let icon = if troubled {
            Icon::new(IconName::TriangleAlert).text_color(theme.warning)
        } else {
            Icon::default().path("icons/git-branch.svg")
        };

        status_button("git-status", icon, "Git", ToggleGitPanel)
            .debug_selector(|| "git-status".into())
            .loading(state.running.is_some())
            .when_some(label, |button, label| button.label(label))
            .selected(self.git_panel.read(cx).open)
            // In the label's size, so that the counts share its baseline.
            .when(tracking && (ahead > 0 || behind > 0), |button| {
                button
                    .child(count(IconName::ArrowDown, behind, theme.muted_foreground))
                    .child(count(IconName::ArrowUp, ahead, theme.muted_foreground))
            })
            .when(changes > 0, |button| {
                button.child(
                    h_flex()
                        .gap_1()
                        .text_color(theme.muted_foreground)
                        .child(div().size(rems(0.375)).rounded_full().bg(theme.warning))
                        .child(changes.to_string()),
                )
            })
    }
}

fn status_button<A: Action>(
    id: &'static str,
    icon: impl Into<Icon>,
    label: &'static str,
    action: A,
) -> Button {
    let dispatched = action.boxed_clone();

    Button::new(id)
        .ghost()
        .small()
        .icon(icon.into())
        .accessibility_label(label)
        .tooltip_with_action(label, &action, None)
        .on_click(move |_, window, cx| window.dispatch_action(dispatched.boxed_clone(), cx))
}

/// Commits to pull or to push, as an arrow with their count.
fn count(arrow: IconName, count: u32, color: Hsla) -> impl IntoElement {
    h_flex()
        .flex_none()
        .gap_0p5()
        .text_color(color)
        .child(Icon::new(arrow).size_3())
        .child(count.to_string())
}

impl Render for BottomPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Tabler icons: `layout-sidebar` (filled) and `layout-sidebar-inactive`.
        let sidebar_icon = if *self.sidebar_visible.read(cx) {
            "icons/layout-sidebar-filled.svg"
        } else {
            "icons/layout-sidebar-inactive.svg"
        };

        div()
            .w_full()
            .border_t_1()
            .border_color(cx.theme().status_bar_border)
            .flex()
            .flex_none()
            .items_center()
            .h_8()
            .px_2()
            .bg(cx.theme().tokens.status_bar.background)
            .child(
                div()
                    .flex_none()
                    .debug_selector(|| TOGGLE_SIDEBAR_BUTTON.to_string())
                    .child(status_button(
                        TOGGLE_SIDEBAR_BUTTON,
                        Icon::default().path(sidebar_icon),
                        "Toggle sidebar",
                        ToggleLeftSidebar,
                    )),
            )
            .child(div().flex_none().child(self.git_status(cx)))
            .child(div().flex_1())
            .child(
                status_button(
                    "toggle-agent-panel",
                    Icon::default().path("icons/sparkles.svg"),
                    "Agent",
                    ToggleAgentPanel,
                )
                .debug_selector(|| "toggle-agent-panel".into())
                .label("Agent")
                .selected(*self.agent_panel_visible.read(cx)),
            )
            .child(
                status_button(
                    "open-cookies",
                    Icon::default().path("icons/cookie.svg"),
                    "Cookies",
                    OpenCookies,
                )
                .debug_selector(|| "open-cookies".into()),
            )
            .child(status_button(
                "open-settings",
                IconName::Settings2,
                "Settings",
                OpenSettings,
            ))
    }
}
