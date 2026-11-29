use gpui_kit::component::{
    button::*,
    resizable::{h_resizable, resizable_panel},
    scroll::ScrollableElement as _,
    *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};
use updater::Updater;

use crate::{
    actions::CloseSettings, agents::AgentSettings, appearance::AppearanceSettings,
    certificates::CertificateSettings, general::GeneralSettings, keybindings::KeybindingsPage,
    layout, proxy::ProxySettings,
};

const SIDEBAR_MIN: Rems = rems(14.);
const CONTENT_MIN: Rems = rems(28.);

pub enum SettingsEvent {
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    General,
    Agents,
    Proxy,
    Certificates,
    Appearance,
    Keybindings,
}

impl SettingsPage {
    const ALL: [Self; 6] = [
        Self::General,
        Self::Agents,
        Self::Proxy,
        Self::Certificates,
        Self::Appearance,
        Self::Keybindings,
    ];

    fn nav_item(self) -> (&'static str, Icon) {
        match self {
            Self::General => ("General", Icon::new(IconName::Settings2)),
            Self::Agents => ("Agents", Icon::default().path("icons/sparkles.svg")),
            Self::Proxy => ("Proxy", Icon::default().path("icons/network.svg")),
            Self::Certificates => (
                "Certificates",
                Icon::default().path("icons/shield-check.svg"),
            ),
            Self::Appearance => ("Appearance", Icon::new(IconName::Palette)),
            Self::Keybindings => ("Keybindings", Icon::default().path("icons/keyboard.svg")),
        }
    }
}

pub struct Settings {
    page: SettingsPage,
    general: Entity<GeneralSettings>,
    agents: Entity<AgentSettings>,
    proxy: Entity<ProxySettings>,
    certificates: Entity<CertificateSettings>,
    appearance: Entity<AppearanceSettings>,
    keybindings: Entity<KeybindingsPage>,
    focus_handle: FocusHandle,
}

impl EventEmitter<SettingsEvent> for Settings {}

impl Settings {
    pub fn new(updater: Entity<Updater>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            page: SettingsPage::General,
            general: cx.new(|cx| GeneralSettings::new(updater, window, cx)),
            agents: cx.new(|cx| AgentSettings::new(window, cx)),
            proxy: cx.new(|cx| ProxySettings::new(window, cx)),
            certificates: cx.new(|cx| CertificateSettings::new(window, cx)),
            appearance: cx.new(|cx| AppearanceSettings::new(window, cx)),
            keybindings: cx.new(|cx| KeybindingsPage::new(window, cx)),
            focus_handle: cx.focus_handle(),
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == SettingsPage::Keybindings {
            self.keybindings
                .update(cx, |page, cx| page.focus_search(window, cx));
        } else {
            window.focus(&self.focus_handle, cx);
        }
    }

    pub fn select_page(&mut self, page: SettingsPage, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        self.focus(window, cx);
        if page == SettingsPage::Agents {
            self.agents
                .update(cx, |agents, cx| agents.shown(window, cx));
        }

        cx.notify();
    }

    fn page_buttons(&self, cx: &Context<Self>) -> Vec<Button> {
        SettingsPage::ALL
            .into_iter()
            .map(|page| {
                let (title, icon) = page.nav_item();
                nav_button(
                    title,
                    title,
                    icon,
                    self.page == page,
                    cx.listener(move |this, _, window, cx| this.select_page(page, window, cx)),
                    cx,
                )
            })
            .collect()
    }

    fn render_sidebar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        v_flex()
            .w_full()
            .h_full()
            .bg(cx.theme().background)
            .pt_8()
            .px_2()
            .pb_2()
            .children(
                self.page_buttons(cx)
                    .into_iter()
                    .map(|button| button.w_full()),
            )
            .child(div().flex_1())
            .child(
                nav_button(
                    "settings-back",
                    "Back to workspace",
                    Icon::new(IconName::ArrowLeft),
                    false,
                    cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Close)),
                    cx,
                )
                .w_full(),
            )
    }
}

fn nav_button(
    id: &'static str,
    label: &'static str,
    icon: Icon,
    selected: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Button {
    let theme = cx.theme();

    Button::new(id)
        .ghost()
        .px_2()
        .rounded(theme.radius_tokens().md)
        .text_color(theme.muted_foreground)
        .selected(selected)
        .when(selected, |this| {
            this.bg(theme.muted).text_color(theme.foreground)
        })
        .icon(icon.size_4())
        .accessibility_label(label)
        .child(
            div()
                .min_w_0()
                .text_ellipsis()
                .text_sm()
                .line_height(relative(1.))
                .child(label),
        )
        .child(div().flex_1())
        .on_click(on_click)
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = layout::is_narrow(window);
        let inset = layout::page_inset(window);
        let rem_size = window.rem_size();

        let content = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .when(narrow, |this| {
                this.child(
                    h_flex()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .flex_wrap()
                        .children(self.page_buttons(cx))
                        .child(div().flex_1())
                        .child(
                            Button::new("close-settings")
                                .ghost()
                                .small()
                                .icon(IconName::Close)
                                .tooltip_with_action(
                                    "Close settings",
                                    &CloseSettings,
                                    Some("Settings"),
                                )
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Close))),
                        ),
                )
            })
            .child(match self.page {
                SettingsPage::Appearance => div()
                    .flex_1()
                    .min_h_0()
                    .child(self.appearance.clone())
                    .into_any_element(),
                SettingsPage::Keybindings => h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .justify_center()
                    .p(inset)
                    .child(self.keybindings.clone())
                    .into_any_element(),
                SettingsPage::General
                | SettingsPage::Agents
                | SettingsPage::Proxy
                | SettingsPage::Certificates => div()
                    .id("settings-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(v_flex().items_center().p(inset).child(match self.page {
                        SettingsPage::Agents => self.agents.clone().into_any_element(),
                        SettingsPage::Proxy => self.proxy.clone().into_any_element(),
                        SettingsPage::Certificates => self.certificates.clone().into_any_element(),
                        _ => self.general.clone().into_any_element(),
                    }))
                    .into_any_element(),
            });

        h_flex()
            .id("settings")
            .debug_selector(|| "settings".into())
            .key_context("Settings")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &CloseSettings, _, cx| cx.emit(SettingsEvent::Close)))
            .relative()
            .size_full()
            .overflow_hidden()
            .text_sm()
            .text_color(cx.theme().foreground)
            .bg(cx.theme().background)
            .child(if narrow {
                content.into_any_element()
            } else {
                h_resizable("settings-panels")
                    .child(
                        resizable_panel()
                            .size(rems(15.).to_pixels(rem_size))
                            .size_range(
                                SIDEBAR_MIN.to_pixels(rem_size)
                                    ..rems(25.).to_pixels(rem_size).min(
                                        window.viewport_size().width
                                            - CONTENT_MIN.to_pixels(rem_size),
                                    ),
                            )
                            .flex_none()
                            .child(self.render_sidebar(cx)),
                    )
                    .child(
                        resizable_panel()
                            .size_range(CONTENT_MIN.to_pixels(rem_size)..Pixels::MAX)
                            .child(content),
                    )
                    .into_any_element()
            })
    }
}
