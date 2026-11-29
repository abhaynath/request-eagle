use agent::acp::schema::v1::{SessionConfigKind, SessionConfigOptionCategory};
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    input::{
        Enter, Escape, IndentInline, InlineTokenClickEvent, InlineTokenContext, InputGroup,
        InputGroupAddon, InputGroupAddonAlignment, InputGroupButton, InputGroupTextarea,
        InputToken, MoveDown, MoveUp,
    },
    kbd::Kbd,
    menu::{DropdownMenu as _, PopupMenuItem},
    message_scroller::MessageScroller,
    select::Select,
    spinner::Spinner,
    *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};
use tab_ui::{AddToAgent, SendRequest};

use crate::actions::{ChangeModel, NewThread, OpenAgentSettings, ToggleAgentPanel};
use crate::mention_menu::MenuKey;
use crate::option_menu::{OptionChoice, OptionMenu};
use crate::panel::AgentPanel;
use crate::thread::Reference;
use agent::AGENTS;

/// How many of the agent's settings the message box offers: its model,
/// reasoning level and mode.
const SHOWN_OPTIONS: usize = 3;

impl AgentPanel {
    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let installed = self.installed_agents().to_vec();
        let current = self.agent;
        let panel = cx.entity().downgrade();

        // As tall as the tab strip beside it, so their borders meet.
        h_flex()
            .flex_none()
            .h(rems(2.5))
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().sidebar_border)
            .child(
                header_button("agent-picker", Icon::default().path(current.icon), "Agent")
                    .label(current.name)
                    .dropdown_caret(true)
                    .disabled(!installed.iter().any(|agent| *agent != current))
                    .dropdown_menu(move |menu, _, _| {
                        installed.iter().fold(menu, |menu, &agent| {
                            let panel = panel.clone();
                            menu.item(
                                PopupMenuItem::new(agent.name)
                                    .icon(Icon::default().path(agent.icon))
                                    .checked(agent == current)
                                    .on_click(move |_, window, cx| {
                                        let _ = panel.update(cx, |panel, cx| {
                                            panel.select_agent(agent, window, cx)
                                        });
                                    }),
                            )
                        })
                    }),
            )
            .child(div().flex_1())
            .child(
                header_button("agent-settings", IconName::Settings2, "Agent settings")
                    .tooltip("Agent Settings")
                    .on_click(|_, window, cx| {
                        window.dispatch_action(OpenAgentSettings.boxed_clone(), cx)
                    }),
            )
            .child(
                header_button("agent-new-thread", IconName::Plus, "New thread")
                    .tooltip_with_action("New Thread", &NewThread, Some("AgentComposer"))
                    .disabled(self.thread.is_empty() && self.failure.is_none())
                    .on_click(cx.listener(|this, _, window, cx| this.new_thread(window, cx))),
            )
            .child(
                header_button("agent-close", IconName::Close, "Close the agent panel")
                    .tooltip_with_action("Close", &ToggleAgentPanel, None)
                    .on_click(|_, window, cx| {
                        window.dispatch_action(ToggleAgentPanel.boxed_clone(), cx)
                    }),
            )
    }

    /// Before the first message: what the panel is for, and how to cite
    /// and mention.
    fn intro(&self, window: &Window, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let shortcut = Kbd::binding_for_action(&AddToAgent, Some("Workspace"), window);

        empty_state("agent-intro")
            .child(
                Icon::default()
                    .path("icons/sparkles.svg")
                    .size_6()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Ask {} about your API", self.agent.name)),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_x_1()
                    .gap_y_0p5()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    // A line of its own that wraps, before the shortcut,
                    // when the panel is narrow.
                    .child(
                        div()
                            .min_w_0()
                            .child("Cite what you select in a request or response with"),
                    )
                    .when_some(shortcut, |this, shortcut| this.child(shortcut)),
            )
            .children(
                [
                    "Type @ to mention a saved request, flow or collection.",
                    "The agent can read your code, and run and edit saved requests and flows.",
                ]
                .map(|line| div().text_sm().text_color(theme.muted_foreground).child(line)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "Works in {}",
                        home_relative(self.session.as_ref().map_or(&self.directory, |s| &s.directory))
                    )),
            )
            .when(
                self.briefing.cli.is_none() && self.installed.is_some(),
                |this| {
                    this.child(
                        h_flex()
                            .flex_wrap()
                            .gap_x_2()
                            .gap_y_0p5()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            // Wraps, before the link, when the panel is narrow.
                            .child(div().min_w_0().child(
                                "Install the Request Eagle CLI to let the agent run requests.",
                            ))
                            .child(
                                Button::new("agent-install-cli")
                                    .link()
                                    .xsmall()
                                    .label("How")
                                    .on_click(|_, _, cx| {
                                        cx.open_url(
                                            "https://github.com/gregor-tokarev/request-eagle/blob/main/docs/cli.md#install",
                                        )
                                    }),
                            ),
                    )
                },
            )
            .into_any_element()
    }

    /// None of the agents is on this computer, or turned on in the settings.
    fn no_agents(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let turned_off = cx
            .try_global::<preferences::Preferences>()
            .is_some_and(|preferences| {
                AGENTS
                    .iter()
                    .any(|agent| !preferences.agents.provider(agent.id).enabled)
            });

        empty_state("agent-none-installed")
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Install a coding agent"),
            )
            .child(div().text_sm().text_color(theme.muted_foreground).child(
                format!(
                    "The panel runs the agent you already use, with its own sign-in and models. {}",
                    if turned_off {
                        "Install one, or turn one on in the agent settings."
                    } else {
                        "Install one, then check again."
                    }
                ),
            ))
            .children(AGENTS.iter().map(|agent| {
                let url = agent.install_url;
                Button::new(SharedString::from(format!("agent-install-{}", agent.id)))
                    .outline()
                    .small()
                    .w_full()
                    .label(agent.name)
                    .icon(IconName::ExternalLink)
                    .on_click(move |_, _, cx| cx.open_url(url))
            }))
            .child(
                Button::new("agent-look-again")
                    .debug_selector(|| "agent-look-again".into())
                    .primary()
                    .small()
                    .w_full()
                    .label("Check Again")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.installed = None;
                        this.look_for_agents(true, cx);
                    })),
            )
            .child(
                Button::new("agent-open-settings")
                    .ghost()
                    .small()
                    .w_full()
                    .label("Agent Settings")
                    .on_click(|_, window, cx| {
                        window.dispatch_action(OpenAgentSettings.boxed_clone(), cx)
                    }),
            )
            .into_any_element()
    }

    /// Why the agent stopped, above the message box.
    fn failure_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let failure = self.failure.as_ref()?;
        let theme = cx.theme();
        let (title, detail) = if failure.sign_in {
            (
                format!("Sign in to {}", self.agent.name),
                self.agent.sign_in.to_owned(),
            )
        } else {
            (
                format!("{} stopped", self.agent.name),
                failure.message.clone(),
            )
        };

        Some(
            v_flex()
                .debug_selector(|| "agent-failure".into())
                .mx_3()
                .mb_2()
                .p_3()
                .gap_2()
                .rounded(theme.radius_tokens().lg)
                .border_1()
                .border_color(theme.danger.opacity(0.4))
                .bg(theme.danger.opacity(0.06))
                .child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .size_4()
                                .text_color(theme.danger),
                        )
                        .child(title),
                )
                .child(
                    div()
                        .id("agent-failure-detail")
                        .max_h(rems(10.))
                        .overflow_y_scroll()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .whitespace_normal()
                        .child(detail),
                )
                .child(
                    Button::new("agent-retry")
                        .debug_selector(|| "agent-retry".into())
                        .small()
                        .label("Start Again")
                        .on_click(cx.listener(|this, _, window, cx| this.new_thread(window, cx))),
                )
                .into_any_element(),
        )
    }

    fn composer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        if self.placeholder != Some(self.agent) {
            let placeholder = format!("Ask {}…", self.agent.name);
            self.composer.update(cx, |composer, cx| {
                composer.set_placeholder(placeholder, window, cx)
            });
            self.placeholder = Some(self.agent);
        }

        let starting =
            self.starting.is_some() || (self.session.is_some() && self.ready().is_none());
        let send = if self.running {
            InputGroupButton::new("agent-stop")
                .icon(Icon::default().path("icons/square.svg"))
                .accessibility_label("Stop")
                .tooltip("Stop")
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            InputGroupButton::new("agent-send")
                .primary()
                .icon(IconName::ArrowUp)
                .accessibility_label("Send")
                .tooltip("Send")
                .disabled(!self.can_send(cx))
                .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
        };

        let open = cx.listener(|this, event: &InlineTokenClickEvent, _, cx| {
            this.show_reference(event.token().id(), cx)
        });
        let icons = reference_icons(&self.references, cx);

        v_flex()
            .flex_none()
            .px_3()
            .pb_3()
            .gap_2()
            .when(starting, |this| {
                this.child(
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(Spinner::new().xsmall())
                        .child(format!("Starting {}…", self.agent.name)),
                )
            })
            .child(
                div()
                    .debug_selector(|| "agent-composer".into())
                    .key_context("AgentComposer")
                    .relative()
                    // The keys that move through the mention menu while it
                    // is open, before the message box takes them.
                    .capture_action(cx.listener(|this, action: &Enter, window, cx| {
                        if !action.secondary && !action.shift {
                            this.mention_menu_key(MenuKey::Pick, window, cx)
                        }
                    }))
                    .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                        this.mention_menu_key(MenuKey::Pick, window, cx)
                    }))
                    .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                        this.mention_menu_key(MenuKey::Up, window, cx)
                    }))
                    .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                        this.mention_menu_key(MenuKey::Down, window, cx)
                    }))
                    .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                        this.mention_menu_key(MenuKey::Close, window, cx)
                    }))
                    .child(
                        InputGroup::new("agent-composer")
                            .input(
                                InputGroupTextarea::new(&self.composer)
                                    .aria_label("Message")
                                    .token(move |token, _, _| reference_token(token, &icons))
                                    .on_token_click(open),
                            )
                            .addon(
                                InputGroupAddon::new("agent-composer-actions")
                                    .align(InputGroupAddonAlignment::BlockEnd)
                                    .items_end()
                                    // The menus take what room the send button
                                    // leaves and wrap onto another line when
                                    // their names do not fit on one.
                                    .child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .flex_wrap()
                                            .gap_0p5()
                                            .children(self.option_menus(window, cx)),
                                    )
                                    .child(send.flex_none()),
                            ),
                    )
                    .children(self.render_mention_menu(window, cx)),
            )
    }

    /// The agent's model, reasoning level and mode, as menus, in that order
    /// for every agent.
    fn option_menus(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let models = self.provider(cx).models;
        let strip_provider = self.agent.provider_in_model_names;
        let Some(ready) = self.session.as_ref().and_then(|s| s.ready.as_ref()) else {
            self.option_menus.clear();
            return Vec::new();
        };

        let mut options: Vec<_> = ready
            .options
            .iter()
            .filter_map(|option| {
                let order = match option.category.as_ref()? {
                    SessionConfigOptionCategory::Model => 0,
                    SessionConfigOptionCategory::ThoughtLevel => 1,
                    SessionConfigOptionCategory::Mode => 2,
                    _ => return None,
                };
                let SessionConfigKind::Select(select) = &option.kind else {
                    return None;
                };
                Some((order, option, select.current_value.0.to_string()))
            })
            .collect();
        options.sort_by_key(|(order, ..)| *order);
        options.truncate(SHOWN_OPTIONS);

        self.option_menus
            .retain(|id, _| options.iter().any(|(_, o, _)| o.id.0.as_ref() == id));

        options
            .into_iter()
            .map(|(order, option, current)| {
                let model = order == 0;
                // A default that leaves the model or reasoning level to the
                // agent does not say what runs, so the menus offer only exact
                // ones.
                let mut choices: Vec<OptionChoice> = agent::choices(option)
                    .into_iter()
                    .filter(|c| {
                        *c.value.0 == *current || !agent::is_unspecified(option, &c.value.0)
                    })
                    .map(|c| {
                        let value = c.value.0.to_string();
                        let name = if model {
                            agent::model_name(&value, &c.name)
                        } else {
                            c.name.clone()
                        };
                        // The button leaves out the provider OpenCode names
                        // the model with, which the menu still shows.
                        let short_name = (model && strip_provider)
                            .then(|| agent::without_provider(&name))
                            .filter(|&short| short != name)
                            .map(|short| SharedString::from(short.to_owned()));
                        OptionChoice {
                            value,
                            name: name.into(),
                            short_name,
                        }
                    })
                    .collect();

                // The button names the current choice even when the settings
                // hide it from the menu.
                let label = choices.iter().find(|c| c.value == current).map_or_else(
                    || SharedString::from(current.clone()),
                    |c| c.short_name.as_ref().unwrap_or(&c.name).clone(),
                );
                // The model menu lists the models in the order the settings
                // give them, without those hidden there.
                if model {
                    choices.retain(|c| !models.iter().any(|m| m.id == c.value && m.hidden));
                    choices.sort_by_key(|c| {
                        models
                            .iter()
                            .position(|m| m.id == c.value)
                            .unwrap_or(usize::MAX)
                    });
                }

                let id = option.id.0.to_string();
                let menu = self
                    .option_menus
                    .entry(id.clone())
                    .or_insert_with(|| OptionMenu::new(id.clone(), window, cx));
                menu.show(choices, &current, window, cx);

                let state = menu.state.clone();
                // Focused, or open, as the select shows it with its own
                // border.
                let active = state.read(cx).focus_handle(cx).contains_focused(window, cx);

                div()
                    .debug_selector(move || format!("agent-option-{id}"))
                    .max_w_full()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().transparent)
                    .hover(|this| this.bg(cx.theme().secondary_hover))
                    .when(active, |this| this.focus_ring_style(window, cx))
                    .child(
                        Select::new(&state)
                            .xsmall()
                            .appearance(false)
                            .accessibility_label(option.name.clone())
                            .placeholder(label)
                            // Wide enough for a model with its provider, and
                            // short enough to stay clear of the panel's top.
                            .menu_width(rems(if model { 20. } else { 12. }))
                            .menu_max_h(rems(18.))
                            .search_placeholder("Search"),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

fn header_button(id: &'static str, icon: impl Into<Icon>, label: &'static str) -> Button {
    Button::new(id)
        .debug_selector(move || id.into())
        .ghost()
        .xsmall()
        .icon(icon)
        .accessibility_label(label)
}

fn empty_state(selector: &'static str) -> Div {
    v_flex()
        .debug_selector(move || selector.into())
        .flex_1()
        .min_h_0()
        .justify_center()
        .px_6()
        .gap_3()
}

/// The icon of each cite and mention, by the ID of its token.
pub(crate) fn reference_icons(references: &[(String, Reference)], cx: &App) -> Vec<(String, Icon)> {
    references
        .iter()
        .map(|(id, reference)| {
            let icon = match reference {
                Reference::Cite(_) => Icon::default().path("icons/text-quote.svg"),
                Reference::Mention(mention) => mention.kind.icon(cx),
            };
            (id.clone(), icon)
        })
        .collect()
}

/// A cite in a message, named after what it quotes, or a mention, named
/// after the request, flow or collection, with the icon in `icons`.
pub(crate) fn reference_token(token: &InlineTokenContext, icons: &[(String, Icon)]) -> InputToken {
    let icon = icons
        .iter()
        .find_map(|(id, icon)| (id == token.token().id().as_ref()).then(|| icon.clone()))
        .unwrap_or_else(|| Icon::default().path("icons/text-quote.svg"));

    InputToken::new(token).icon(icon)
}

/// A folder as people read it, from their home folder.
fn home_relative(path: &std::path::Path) -> String {
    match std::env::home_dir().and_then(|home| path.strip_prefix(home).ok().map(ToOwned::to_owned))
    {
        Some(relative) if relative.as_os_str().is_empty() => "~".to_owned(),
        Some(relative) => format!("~/{}", relative.display()),
        None => path.display().to_string(),
    }
}

impl Render for AgentPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let none_installed = self.installed.is_some() && self.installed_agents().is_empty();

        let body = if none_installed {
            self.no_agents(cx)
        } else if self.installed.is_none() {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_2()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(Spinner::new().small())
                .child("Looking for agents…")
                .into_any_element()
        } else if self.thread.is_empty() {
            self.intro(window, cx)
        } else {
            div()
                .flex_1()
                .min_h_0()
                .child(
                    MessageScroller::new(
                        "agent-thread",
                        self.scroller.clone(),
                        cx.processor(|this, index: usize, window, cx| {
                            this.render_entry(index, window, cx)
                        }),
                    )
                    .with_bottom_fade(cx.theme().sidebar)
                    .with_row_style(StyleRefinement::default().px(rems(0.75)).py(rems(0.375)))
                    .size_full(),
                )
                .into_any_element()
        };

        v_flex()
            .debug_selector(|| "agent-panel".into())
            .key_context("AgentPanel")
            // The shortcut that sends a request sends the message here.
            .on_action(cx.listener(|this, _: &SendRequest, window, cx| this.send(window, cx)))
            .on_action(
                cx.listener(|this, _: &ChangeModel, window, cx| this.change_model(window, cx)),
            )
            .on_action(cx.listener(|this, _: &NewThread, window, cx| {
                // As the header's New Thread button, which has nothing to
                // clear before the first message.
                if !this.thread.is_empty() || this.failure.is_some() {
                    this.new_thread(window, cx)
                }
            }))
            .track_focus(&self.focus)
            .size_full()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .border_l_1()
            .border_color(cx.theme().sidebar_border)
            .child(self.header(cx))
            .child(body)
            .children(self.failure_banner(cx))
            .when(!none_installed, |this| {
                this.child(self.composer(window, cx))
            })
    }
}
