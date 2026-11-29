use collection::SavedLocation;
use gpui_kit::base::Tabs;
use gpui_kit::component::{
    button::*,
    input::{EditorState, Input, InputEvent, InputGroup, InputGroupAddon, InputState},
    menu::{DropdownMenu, PopupMenuItem},
    *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};
use request::{Field, Method};
use request_eagle_theme::{method_color, protocol_icon};

use super::draft::{RequestDraft, RequestSection};
use super::execution::{Exchange, Stream};
use crate::actions::SendRequest;
use crate::cite::{self, CiteSource, Quote, editable_field_menu};
use crate::storage::Storage;
use crate::variable_input::{VariableInput, VariableTarget, with_variables};
use crate::variables::VariableScope;
use crate::{draft, request_settings, ui};

/// A text input paired with its variable-completion overlay.
#[derive(Clone)]
pub(crate) struct VariableField {
    pub input: Entity<InputState>,
    pub completion: Entity<VariableInput>,
}

impl VariableField {
    pub(crate) fn new(
        placeholder: &'static str,
        value: String,
        scope: Entity<VariableScope>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(value)
        });
        let completion = cx
            .new(|cx| VariableInput::new(VariableTarget::Input(input.clone()), scope, window, cx));

        Self { input, completion }
    }

    pub(crate) fn focus_selected(&self, window: &mut Window, cx: &mut App) {
        self.input.update(cx, |input, cx| {
            input.select_all(window, cx);
            input.focus(window, cx);
        });
    }

    pub(crate) fn on_change_in<T: 'static>(
        &self,
        window: &mut Window,
        cx: &mut Context<T>,
        on_change: impl Fn(&mut T, SharedString, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription {
        cx.subscribe_in(
            &self.input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    on_change(this, input.read(cx).value(), window, cx);
                }
            },
        )
    }
}

/// A code editor paired with Vim mode and variable completion.
#[derive(Clone)]
pub(crate) struct VariableEditor {
    pub editor: Entity<EditorState>,
    pub vim: Entity<crate::vim::Vim>,
    pub completion: Entity<VariableInput>,
}

impl VariableEditor {
    pub(crate) fn new(
        language: &'static str,
        placeholder: &'static str,
        value: String,
        scope: Entity<VariableScope>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(language)
                .line_number(true)
                .soft_wrap(true)
                .placeholder(placeholder)
                .default_value(value)
        });
        let vim = cx.new(|cx| crate::vim::Vim::new(editor.clone(), cx));
        let completion = cx.new(|cx| {
            VariableInput::new(VariableTarget::Editor(editor.clone()), scope, window, cx)
        });

        Self {
            editor,
            vim,
            completion,
        }
    }

    pub(crate) fn render(&self, selector: &'static str, aria_label: &'static str, cx: &App) -> Div {
        let editor = with_variables(
            &self.completion,
            ui::code_editor(&self.editor, cx)
                .context_menu(editable_field_menu)
                .aria_label(aria_label),
        )
        .h_full();

        ui::vim_editor(&self.vim, editor, cx).debug_selector(move || selector.into())
    }

    pub(crate) fn quote(
        &self,
        source: CiteSource,
        language: Option<&'static str>,
        window: &Window,
        cx: &App,
    ) -> Option<Quote> {
        cite::quote_editor(
            Some(&self.editor),
            Some(&self.vim),
            source,
            language,
            window,
            cx,
        )
    }

    pub(crate) fn on_change<T: 'static>(
        &self,
        cx: &mut Context<T>,
        on_change: impl Fn(&mut T, SharedString, &mut Context<T>) + 'static,
    ) -> Subscription {
        cx.subscribe(&self.editor, move |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                on_change(this, input.read(cx).value(), cx);
            }
        })
    }
}

/// The draft header bar above its URL bar: protocol icon, breadcrumbs, and an
/// optional trailing action such as the code-snippet toggle.
pub(crate) fn draft_address(
    protocol: &'static str,
    storage: &Storage,
    trailing: Option<AnyElement>,
    url_bar: impl IntoElement,
    cx: &App,
) -> AnyElement {
    let header = request_header(protocol, storage, cx);

    v_flex()
        .size_full()
        .gap_2()
        .child(match trailing {
            Some(trailing) => h_flex()
                .gap_2()
                .child(div().flex_1().min_w_0().child(header))
                .child(trailing)
                .into_any_element(),
            None => header.into_any_element(),
        })
        .child(url_bar)
        .into_any_element()
}

/// The request's protocol, `HTTP`, `gRPC` or `WS`, and where it is saved. An
/// unsaved request shows the name given in its tab.
fn request_header(protocol: &'static str, storage: &Storage, cx: &App) -> impl IntoElement + use<> {
    let location = storage.location();
    let name = storage.name().unwrap_or_else(|| "Untitled Request".into());
    let chevron = || {
        Icon::new(IconName::ChevronRight)
            .size_3()
            .text_color(cx.theme().muted_foreground)
    };

    h_flex()
        .flex_none()
        .h_10()
        .gap_2()
        .child(
            div()
                .debug_selector(|| "request-protocol".into())
                .flex_none()
                .size_7()
                .flex()
                .items_center()
                .justify_center()
                .rounded(cx.theme().radius_tokens().md)
                .bg(cx.theme().secondary)
                .child(protocol_icon(protocol, cx).size_4()),
        )
        .child(
            h_flex()
                .debug_selector(|| "request-breadcrumbs".into())
                .min_w_0()
                .gap_1()
                .text_sm()
                .overflow_hidden()
                .when_some(
                    location.map(SavedLocation::collection_name),
                    |row, collection| {
                        row.child(
                            div()
                                .debug_selector(|| "request-collection".into())
                                .flex_none()
                                .text_color(cx.theme().muted_foreground)
                                .child(collection),
                        )
                        .child(chevron())
                    },
                )
                .children(
                    location
                        .into_iter()
                        .flat_map(SavedLocation::folders)
                        .enumerate()
                        .map(|(index, folder)| {
                            h_flex()
                                .flex_none()
                                .gap_1()
                                .child(
                                    div()
                                        .debug_selector(move || format!("request-folder-{index}"))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(folder.clone()),
                                )
                                .child(chevron())
                        }),
                )
                .child(
                    div()
                        .debug_selector(|| "request-name".into())
                        .min_w_0()
                        .text_ellipsis()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name),
                ),
        )
}

impl RequestDraft {
    pub(super) fn url_bar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let url = self.url_state(window, cx);
        let url_missing = self.url_missing;
        let method = self.request.method;
        let draft = cx.entity().downgrade();
        let paste_target = draft.clone();
        let sending = matches!(self.exchange, Exchange::Sending { .. });
        let (label, accessibility_label, stopping) = match &self.exchange {
            Exchange::Idle => ("Send", "Send request", false),
            Exchange::Sending {
                stream: Stream::Open(_),
                ..
            } => ("Stop", "Stop event stream", false),
            // Stopping lasts until the stream ends.
            Exchange::Sending {
                stream: Stream::Stopping,
                ..
            } => ("Stopping…", "Stop event stream", true),
            Exchange::Sending { .. } => ("Cancel", "Cancel request", false),
        };
        let method_button = Button::new("request-method")
            .debug_selector(|| "request-method".into())
            .ghost()
            .small()
            .w_24()
            .rounded(cx.theme().radius_tokens().sm)
            .justify_between()
            .px_3()
            .accessibility_label(format!("Request method: {}", method.as_str()))
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .child(
                        div()
                            .debug_selector(|| "request-method-label".into())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(method_color(method.as_str(), cx))
                            .child(method.as_str()),
                    )
                    .child(
                        div()
                            .debug_selector(|| "request-method-arrow".into())
                            .child(
                                Icon::new(IconName::ChevronDown)
                                    .size_3()
                                    .text_color(cx.theme().muted_foreground),
                            ),
                    ),
            )
            .dropdown_menu(move |mut menu, _, _| {
                for option in [
                    Method::Get,
                    Method::Post,
                    Method::Put,
                    Method::Patch,
                    Method::Delete,
                    Method::Head,
                    Method::Options,
                ] {
                    let draft = draft.clone();
                    menu = menu.item(
                        PopupMenuItem::element(move |_, cx| {
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(method_color(option.as_str(), cx))
                                .child(option.as_str())
                        })
                        .checked(option == method)
                        .on_click(move |_, window, cx| {
                            let _ = draft.update(cx, |draft, cx| {
                                draft.set_method(option, cx);
                                draft.prepare(window, cx);
                            });
                        }),
                    );
                }

                menu
            });

        h_flex()
            .flex_none()
            .gap_2()
            .child(
                div()
                    .debug_selector(|| "request-url-bar".into())
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .debug_selector(|| "request-url".into())
                            .child(with_variables(
                                &url.completion,
                                InputGroup::new("request-url-group")
                                    .invalid(url_missing)
                                    .input(
                                        Input::new(&url.input)
                                            .aria_label("Request URL")
                                            .context_menu(editable_field_menu)
                                            // A pasted cURL command fills in
                                            // the whole request, as in Postman.
                                            .on_paste(move |clipboard, window, cx| {
                                                let Some(command) = clipboard
                                                    .text()
                                                    .filter(|text| import::is_curl(text))
                                                else {
                                                    return false;
                                                };

                                                paste_target
                                                    .update(cx, |draft, cx| {
                                                        draft.paste_curl(&command, window, cx)
                                                    })
                                                    .is_ok()
                                            }),
                                    )
                                    .addon(
                                        InputGroupAddon::new("request-method-addon")
                                            .p_1()
                                            .border_r_1()
                                            .border_color(cx.theme().input)
                                            .child(method_button),
                                    )
                                    .when(url_missing, |group| {
                                        group.addon(draft::url_missing_addon(
                                            "request-url-missing",
                                            "Enter a request URL",
                                            cx,
                                        ))
                                    }),
                            )),
                    ),
            )
            .child(
                Button::new("send-request")
                    .debug_selector(|| "send-request".into())
                    .primary()
                    .min_w_20()
                    .flex_none()
                    .label(label)
                    .accessibility_label(accessibility_label)
                    .disabled(stopping)
                    .when(!sending, |button| {
                        button.tooltip_with_action("Send request", &SendRequest, Some("Workspace"))
                    })
                    .on_click(cx.listener(|this, _, window, cx| match &this.exchange {
                        Exchange::Idle => this.send(window, cx),
                        Exchange::Sending {
                            stream: Stream::Open(_) | Stream::Stopping,
                            ..
                        } => this.stop(cx),
                        Exchange::Sending { .. } => this.cancel(cx),
                    })),
            )
    }

    pub(super) fn section_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let sections = [
            ("Params", Some(RequestSection::Params)),
            ("Auth", Some(RequestSection::Auth)),
            ("Headers", Some(RequestSection::Headers)),
            ("Body", self.supports_body().then_some(RequestSection::Body)),
            ("Scripts", Some(RequestSection::Scripts)),
            ("Settings", Some(RequestSection::Settings)),
        ];

        h_flex().flex_none().gap_2().min_w_0().child(
            Tabs::new("request-sections")
                .flex_1()
                .min_w_0()
                .flex()
                .overflow_x_scroll()
                .gap_1()
                .children(sections.into_iter().map(|(label, section)| {
                    let selected = section == Some(self.section);
                    let count = match section {
                        Some(RequestSection::Params) => self.params_count(),
                        Some(RequestSection::Headers) => {
                            Field::enabled(&self.request.headers).count()
                                + self.generated_headers.len()
                                + usize::from(
                                    self.jar_cookies.is_some()
                                        && self.request.settings.send_cookies,
                                )
                        }
                        Some(RequestSection::Body) => match &self.request.body {
                            Some(request::Body::UrlEncoded { fields }) => fields.len(),
                            Some(request::Body::Multipart { parts }) => parts.len(),
                            _ => 0,
                        },
                        Some(RequestSection::Scripts) => {
                            usize::from(!self.request.scripts.pre_request.is_empty())
                                + usize::from(!self.request.scripts.post_response.is_empty())
                        }
                        _ => 0,
                    };

                    ui::section_tab(label, selected, cx)
                        .debug_selector(move || format!("request-section-{label}"))
                        .disabled(section.is_none())
                        .when(count > 0, |this| {
                            this.child(ui::section_count(count, selected, cx).debug_selector(
                                move || format!("request-section-{label}-count-{count}"),
                            ))
                        })
                        .when_some(section, |this, section| {
                            this.on_click(cx.listener(move |this, _, window, cx| {
                                this.section = section;
                                this.prepare(window, cx);
                                cx.notify();
                            }))
                        })
                })),
        )
    }

    pub(super) fn timeout_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(timeout) = &self.timeout {
            return timeout.clone();
        }

        let timeout = request_settings::timeout_field(
            self.request.settings.timeout_ms,
            window,
            cx,
            &mut self._subscriptions,
            |this, timeout, cx| {
                this.request.settings.timeout_ms = timeout;
                cx.notify();
            },
        );
        self.timeout = Some(timeout.clone());

        timeout
    }

    pub(super) fn settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let timeout = self.timeout_state(window, cx);
        let settings = &self.request.settings;
        let preferences = request_settings::preferences(cx);

        request_settings::rows(
            [
                request_settings::timeout_row(
                    "request-timeout",
                    "Request timeout",
                    "How long to wait for the complete response, in ms. To never time out, set to 0. Empty follows Settings.",
                    &timeout,
                    cx,
                ),
                request_settings::row(
                    "Follow redirects",
                    "Automatically follow HTTP redirects to the final response. Follows Settings until changed here.",
                    request_settings::override_switch(
                        "request-follow-redirects",
                        "Follow redirects",
                        settings.follow_redirects,
                        preferences.follow_all_redirects,
                        cx.listener(|this, value: &Option<bool>, _, cx| {
                            this.request.settings.follow_redirects = *value;
                            cx.notify();
                        }),
                    ),
                    cx,
                ),
                request_settings::verify_certificates_row(
                    "request-verify-certificates",
                    "Verify the server certificate before sending the request. Follows Settings until changed here.",
                    settings.verify_certificates,
                    cx.listener(|this, value: &Option<bool>, _, cx| {
                        this.request.settings.verify_certificates = *value;
                        cx.notify();
                    }),
                    cx,
                ),
            ],
            cx,
        )
        .debug_selector(|| "request-settings".into())
        .into_any_element()
    }
}
