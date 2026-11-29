use gpui_kit::component::{
    button::Button,
    checkbox::Checkbox,
    input::{Input, InputEvent, InputState},
    select::{Select, SelectState},
    *,
};
use gpui_kit::{prelude::*, *};
use preferences::{Preferences, ProxyMode, ProxyPreferences, ProxyProtocol};

use crate::layout::{
    KEYRING_NAME, SelectOptions, bordered_block, enum_select, error_text, page_header, page_shell,
    row, stacked_field, switch_row,
};

const MODES: [(ProxyMode, &str); 3] = [
    (ProxyMode::System, "Use system proxy"),
    (ProxyMode::Custom, "Use custom proxy"),
    (ProxyMode::Disabled, "No proxy"),
];

const PROTOCOLS: [(ProxyProtocol, &str); 2] = [
    (ProxyProtocol::Http, "http"),
    (ProxyProtocol::Https, "https"),
];

pub(crate) struct ProxySettings {
    draft: ProxyPreferences,
    mode: Entity<SelectState<SelectOptions>>,
    protocol: Entity<SelectState<SelectOptions>>,
    host: Entity<InputState>,
    port: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    bypass: Entity<InputState>,
    error: Option<String>,
    save_generation: u64,
    window: AnyWindowHandle,
    _subscriptions: Vec<Subscription>,
}

impl ProxySettings {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let draft = cx.global::<Preferences>().request.proxy.clone();
        let (mode, mode_subscription) =
            enum_select(&MODES, draft.mode, window, cx, |this, mode, cx| {
                this.draft.mode = mode;
                this.save(cx);
            });
        let (protocol, protocol_subscription) = enum_select(
            &PROTOCOLS,
            draft.protocol,
            window,
            cx,
            |this, protocol, cx| {
                this.draft.protocol = protocol;
                this.save(cx);
            },
        );
        let host = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Hostname or full proxy URL")
                .default_value(draft.host.clone())
        });
        let port = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("8080")
                .default_value(draft.port.to_string())
        });
        let username =
            cx.new(|cx| InputState::new(window, cx).default_value(draft.username.clone()));
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(draft.password.clone())
                .masked(true)
        });
        let bypass = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("127.0.0.1, localhost, *.example.com")
                .default_value(draft.bypass.clone())
        });

        let mut subscriptions = vec![mode_subscription, protocol_subscription];
        for input in [&host, &port, &username, &password, &bypass] {
            subscriptions.push(cx.subscribe(input, |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.save(cx);
                }
            }));
        }

        Self {
            draft,
            mode,
            protocol,
            host,
            port,
            username,
            password,
            bypass,
            error: preferences::credential_error(cx).map(str::to_owned),
            save_generation: 0,
            window: window.window_handle(),
            _subscriptions: subscriptions,
        }
    }

    fn paste_proxy_url(
        &mut self,
        clipboard: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(value) = clipboard.text().filter(|value| value.contains("://")) else {
            return false;
        };
        let proxy = match ProxyPreferences::from_url(&value) {
            Ok(proxy) => proxy,
            Err(error) => {
                self.save_generation += 1;
                self.error = Some(error.into());
                cx.notify();

                return true;
            }
        };

        self.draft.protocol = proxy.protocol;
        self.draft.authentication = proxy.authentication;
        self.protocol.update(cx, |select, cx| {
            select.set_selected_index(
                Some(IndexPath::new(usize::from(
                    proxy.protocol == ProxyProtocol::Https,
                ))),
                window,
                cx,
            );
        });
        for (input, value) in [
            (&self.host, proxy.host),
            (&self.port, proxy.port.to_string()),
            (&self.username, proxy.username),
        ] {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.password.update(cx, |input, cx| {
            input.set_masked(true, window, cx);
            input.set_value(proxy.password, window, cx);
        });
        self.save(cx);

        true
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        self.save_generation += 1;
        let generation = self.save_generation;
        let mut proxy = self.draft.clone();

        // Leaving Custom mode preserves the last valid fields. Rejected input
        // may contain credentials and must not be saved as an inactive host.
        if proxy.mode == ProxyMode::Custom {
            proxy.host = self.host.read(cx).value().trim().to_owned();
            proxy.username = self.username.read(cx).value().to_string();
            proxy.password = self.password.read(cx).value().to_string();
            proxy.bypass = self.bypass.read(cx).value().trim().to_owned();
            // Retain the marker on drafts whose empty fields need to be restored.
            // Explicit credential edits are replacements, even while the store is locked.
            proxy.credentials_unavailable = self.draft.credentials_unavailable
                && proxy.username == self.draft.username
                && proxy.password == self.draft.password;

            match self.port.read(cx).value().trim().parse::<u16>() {
                Ok(port) if port > 0 => proxy.port = port,
                _ => {
                    self.error = Some("Enter a proxy port between 1 and 65535.".into());
                    cx.notify();
                    return;
                }
            }
        }

        let mut validation = proxy.clone();
        validation.credentials_unavailable = false;

        if let Err(error) = validation.validate() {
            self.error = Some(error.into());
        } else {
            self.draft = proxy.clone();
            let save = preferences::update_proxy(proxy, cx);
            let window = self.window;
            cx.spawn(async move |this, cx| {
                let result = save.await;
                let _ = cx.update_window(window, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        if this.save_generation == generation {
                            if result.is_ok() {
                                let saved = cx.global::<Preferences>().request.proxy.clone();
                                for (input, value) in [
                                    (&this.username, &saved.username),
                                    (&this.password, &saved.password),
                                ] {
                                    if input.read(cx).value().as_ref() != *value {
                                        input.update(cx, |input, cx| {
                                            input.set_value(value.clone(), window, cx)
                                        });
                                    }
                                }
                                this.draft = saved;
                            }
                            this.error = result
                                .err()
                                .map(|error| format!("Could not save proxy settings: {error}"));
                            cx.notify();
                        }
                    })
                });
            })
            .detach();
        }

        cx.notify();
    }

    fn custom_fields(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let page = cx.entity().downgrade();
        let request_type = |id: &'static str,
                            label: &'static str,
                            checked: bool,
                            set: fn(&mut ProxyPreferences, bool)| {
            Checkbox::new(id)
                .label(label)
                .checked(checked)
                .on_click(cx.listener(move |this, checked, _, cx| {
                    set(&mut this.draft, *checked);
                    this.save(cx);
                }))
        };
        let request_types = h_flex()
            .gap_4()
            .child(request_type(
                "proxy-http",
                "HTTP",
                self.draft.http,
                |d, v| d.http = v,
            ))
            .child(request_type(
                "proxy-https",
                "HTTPS",
                self.draft.https,
                |d, v| d.https = v,
            ));

        let server = h_flex()
            .w_full()
            .gap_2()
            .flex_wrap()
            .child(
                div().w_24().child(
                    Select::new(&self.protocol)
                        .accessibility_label("Proxy protocol")
                        .w_full(),
                ),
            )
            .child(
                div().flex_1().min_w(rems(6.5)).child(
                    Input::new(&self.host)
                        .aria_label("Proxy host")
                        .on_paste(move |clipboard, window, cx| {
                            page.update(cx, |page, cx| page.paste_proxy_url(clipboard, window, cx))
                                .unwrap_or(false)
                        })
                        .w_full(),
                ),
            )
            .child(
                div()
                    .w_20()
                    .child(Input::new(&self.port).aria_label("Proxy port").w_full()),
            );

        let credential_field = |label: &'static str, input: Input| {
            v_flex()
                .flex_1()
                .min_w(rems(11.25))
                .gap_2()
                .child(label)
                .child(input.w_full())
        };
        let credentials_note = if cfg!(target_os = "linux") {
            format!(
                "Credentials are saved in {KEYRING_NAME}. Use a password-protected keyring or KeePassXC database to encrypt them on disk."
            )
        } else {
            format!("Credentials are saved in {KEYRING_NAME}.")
        };

        v_flex()
            .id("proxy-custom-fields")
            .debug_selector(|| "proxy-custom-fields".into())
            .w_full()
            .child(row(
                "Use proxy for",
                "Other request types connect directly.",
                request_types,
                cx,
            ))
            .child(
                bordered_block(cx)
                    .gap_3()
                    .child(div().font_weight(FontWeight::MEDIUM).child("Proxy server"))
                    .child(server),
            )
            .child(switch_row(
                "proxy-authentication",
                "Proxy authentication",
                "Use a username and password with Basic authentication.",
                self.draft.authentication,
                cx.listener(|this, checked, _, cx| {
                    this.draft.authentication = *checked;
                    this.save(cx);
                }),
                cx,
            ))
            .when(self.draft.authentication, |this| {
                this.child(
                    h_flex()
                        .w_full()
                        .gap_3()
                        .pb_4()
                        .flex_wrap()
                        .child(credential_field(
                            "Username",
                            Input::new(&self.username).aria_label("Proxy username"),
                        ))
                        .child(credential_field(
                            "Password",
                            Input::new(&self.password)
                                .aria_label("Proxy password")
                                .mask_toggle(),
                        )),
                )
                .child(
                    div()
                        .pb_4()
                        .text_color(cx.theme().muted_foreground)
                        .child(credentials_note),
                )
            })
            .child(stacked_field(
                "Proxy bypass",
                "Comma-separated hosts, domains, or IP ranges that connect directly. Domains include subdomains.",
                Input::new(&self.bypass).aria_label("Proxy bypass").w_full(),
                cx,
            ))
    }
}

impl Render for ProxySettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let connection = div().w(rems(11.875)).flex_shrink_0().child(
            Select::new(&self.mode)
                .accessibility_label("Proxy connection")
                .w_full(),
        );

        page_shell()
            .child(page_header(
                "Proxy",
                Some(
                    "Choose how API requests connect to the network. Changes save automatically and apply to new requests.",
                ),
                None,
                cx,
            ))
            .child(
                v_flex()
                    .w_full()
                    .child(row(
                        "Connection",
                        match self.draft.mode {
                            ProxyMode::System => {
                                "Use proxy settings from your system or environment."
                            }
                            ProxyMode::Custom => "Send requests through the proxy configured below.",
                            ProxyMode::Disabled => "Connect directly without a proxy.",
                        },
                        connection,
                        cx,
                    ))
                    .when(self.draft.mode == ProxyMode::Custom, |this| {
                        this.child(self.custom_fields(cx))
                    }),
            )
            .children(error_text(self.error.as_deref(), cx))
            .when(self.error.is_some(), |this| {
                this.child(
                    Button::new("retry-proxy-save")
                        .label("Retry")
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                )
            })
    }
}
