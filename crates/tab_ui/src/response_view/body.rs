use std::sync::Once;

use gpui_kit::component::{
    button::*,
    highlighter::{LanguageConfig, LanguageRegistry},
    input::EditorState,
    *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};

use super::{
    content::{HEX_LIMIT, Preview, ResponseContent, hex_dump},
    html::HtmlPreview,
    image::ImagePreview,
    pdf::PdfPreview,
    search::BodySearch,
    view::{ResponseState, ResponseView},
    virtual_body::VirtualBody,
};
use crate::ui;

/// How the response body is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BodyMode {
    /// What the body represents: a page, an image or a document.
    Preview,
    /// Highlighted text, reformatted when it is JSON or XML.
    Pretty,
    Raw,
    /// The body's bytes.
    Hex,
}

impl BodyMode {
    fn label(self) -> &'static str {
        match self {
            Self::Preview => "Preview",
            Self::Pretty => "Pretty",
            Self::Raw => "Raw",
            Self::Hex => "Hex",
        }
    }
}

impl ResponseContent {
    /// The modes this body can be shown in.
    pub(super) fn modes(&self) -> Vec<BodyMode> {
        [
            (BodyMode::Preview, self.preview.is_some()),
            (BodyMode::Pretty, self.pretty.is_some()),
            (BodyMode::Raw, !self.binary),
            (BodyMode::Hex, true),
        ]
        .into_iter()
        .filter_map(|(mode, available)| available.then_some(mode))
        .collect()
    }

    /// Images and documents show as themselves; a page shows its source.
    pub(super) fn default_mode(&self) -> BodyMode {
        match self.preview {
            Some(Preview::Image(_) | Preview::Pdf(_)) => BodyMode::Preview,
            _ if self.pretty.is_some() => BodyMode::Pretty,
            _ if !self.binary => BodyMode::Raw,
            _ => BodyMode::Hex,
        }
    }
}

/// The displayed response body. Raw text and hex dumps use the virtual
/// viewer, which stays responsive for large responses; pretty text uses the
/// highlighted editor.
pub(super) enum Body {
    Raw {
        view: Entity<VirtualBody>,
        search: Option<BodySearch>,
    },
    Pretty(Entity<ResponseBodyEditor>),
    Html(Entity<HtmlPreview>),
    Image(Entity<ImagePreview>),
    Pdf(Entity<PdfPreview>),
}

impl Body {
    /// Show the body of `content` in `mode`, which must be one of its modes.
    pub(super) fn new(
        content: &ResponseContent,
        mode: BodyMode,
        wrap: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        match (mode, &content.preview) {
            (BodyMode::Preview, Some(Preview::Html)) => {
                let html = content.raw.clone();
                Body::Html(cx.new(|cx| HtmlPreview::new(html, cx)))
            }
            (BodyMode::Preview, Some(Preview::Image(image))) => {
                let image = image.clone();
                Body::Image(cx.new(|cx| ImagePreview::new(image, cx)))
            }
            (BodyMode::Preview, Some(Preview::Pdf(bytes))) => {
                let bytes = bytes.clone();
                Body::Pdf(cx.new(|cx| PdfPreview::new(bytes, cx)))
            }
            (BodyMode::Pretty, _) => {
                if content.language == "xml" {
                    register_xml();
                }
                let text = content.pretty.clone().unwrap_or_default();
                let editor = cx.new(|cx| {
                    EditorState::new(window, cx)
                        .language(content.language)
                        .line_number(true)
                        .soft_wrap(wrap)
                        .searchable(true)
                        .replaceable(false)
                        .default_value(text)
                });
                Body::Pretty(cx.new(|_| ResponseBodyEditor(editor)))
            }
            (BodyMode::Hex, _) => {
                let body = content.body();
                let dump = hex_dump(&body[..body.len().min(HEX_LIMIT)]);
                Body::Raw {
                    view: cx.new(|cx| VirtualBody::new(dump.into(), false, cx)),
                    search: None,
                }
            }
            _ => Body::Raw {
                view: cx.new(|cx| VirtualBody::new(content.raw.clone(), wrap, cx)),
                search: None,
            },
        }
    }

    fn view(&self) -> AnyView {
        match self {
            Self::Raw { view, .. } => AnyView::from(view.clone()),
            Self::Pretty(editor) => AnyView::from(editor.clone()),
            Self::Html(preview) => AnyView::from(preview.clone()),
            Self::Image(preview) => AnyView::from(preview.clone()),
            Self::Pdf(preview) => AnyView::from(preview.clone()),
        }
    }
}

/// Cache the editor independently so selecting response details does not lay
/// out and paint an unchanged (potentially large) response body again.
pub(crate) struct ResponseBodyEditor(pub(crate) Entity<EditorState>);

impl Render for ResponseBodyEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ui::code_editor(&self.0, cx)
            .context_menu(|menu, _, _| crate::cite::field_menu(menu, false, true))
            .readonly(true)
            .aria_label("Response body")
    }
}

impl ResponseView {
    pub(super) fn body(
        &self,
        content: &ResponseContent,
        body: &Body,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mode = self.mode;
        let modes = content.modes();
        let text = matches!(mode, BodyMode::Pretty | BodyMode::Raw);
        let image = match &content.preview {
            Some(Preview::Image(image)) => Some(image.clone()),
            _ => None,
        };
        let size = content.body().len();
        let pages = match body {
            Body::Pdf(pdf) => pdf.read(cx).page_count(),
            _ => None,
        };
        let view = cx.entity().downgrade();
        let format_button = if modes.len() > 1 {
            ui::dropdown_button("response-format", mode.label())
                .debug_selector(|| "response-format".into())
        } else {
            toolbar_button("response-format")
                .disabled(true)
                .label(mode.label())
        };

        let muted_fg = cx.theme().muted_foreground;
        let muted = |selector: &'static str, text: SharedString| {
            div()
                .debug_selector(move || selector.into())
                .text_xs()
                .text_color(muted_fg)
                .child(text)
        };

        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .when(matches!(body, Body::Raw { .. }), |view| {
                view.capture_action(cx.listener(
                    |this, _: &gpui_kit::base::input::Search, window, cx| {
                        this.open_response_search(window, cx);
                        cx.stop_propagation();
                    },
                ))
            })
            .child(
                h_flex()
                    .flex_none()
                    .h_8()
                    .gap_2()
                    .child(ui::choice_menu(
                        format_button,
                        modes
                            .into_iter()
                            .map(|option| (option, option.label().into()))
                            .collect(),
                        Some(mode),
                        move |option, window, cx| {
                            let _ = view.update(cx, |view, cx| view.show(option, window, cx));
                        },
                    ))
                    .child(muted(
                        "response-kind",
                        match pages {
                            Some(1) => "PDF · 1 page".into(),
                            Some(pages) => format!("PDF · {pages} pages").into(),
                            None => SharedString::from(content.label()),
                        },
                    ))
                    .when(content.raw_only && text, |row| {
                        row.child(muted(
                            "response-raw-only",
                            "Large response · Raw only".into(),
                        ))
                    })
                    .when(mode == BodyMode::Hex && size > HEX_LIMIT, |row| {
                        row.child(muted(
                            "response-hex-limit",
                            format!(
                                "First {} of {} · Save to keep all of it",
                                ui::size_label(HEX_LIMIT),
                                ui::size_label(size)
                            )
                            .into(),
                        ))
                    })
                    .child(div().flex_1())
                    .when_some(self.saved.as_ref(), |row, saved| {
                        row.child(match saved {
                            Ok(path) => ui::saved_file_button("response-saved", path.clone())
                                .into_any_element(),
                            Err(error) => div()
                                .debug_selector(|| "response-save-error".into())
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(cx.theme().danger)
                                .child(error.clone())
                                .into_any_element(),
                        })
                    })
                    .when(text, |row| {
                        row.child(
                            toolbar_button("response-wrap")
                                .label("Wrap")
                                .selected(self.wrap)
                                .accessibility_label("Toggle response line wrapping")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_wrap(window, cx);
                                })),
                        )
                    })
                    .when(text || mode == BodyMode::Hex, |row| {
                        row.child(
                            Button::new("response-search")
                                .ghost()
                                .small()
                                .icon(IconName::Search)
                                .accessibility_label("Search response")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_response_search(window, cx);
                                })),
                        )
                    })
                    .when(!content.binary || image.is_some(), |row| {
                        row.child(
                            toolbar_button("response-copy")
                                .icon(IconName::Copy)
                                .accessibility_label(if image.is_some() {
                                    "Copy image"
                                } else {
                                    "Copy response body"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(image) = &image {
                                        cx.write_to_clipboard(ClipboardItem::new_image(image));
                                    } else if let ResponseState::Received { content, .. } =
                                        &this.state
                                    {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            content.raw.to_string(),
                                        ));
                                    }
                                })),
                        )
                    })
                    .when(self.citable && (text || content.preview.is_some()), |row| {
                        row.child(
                            toolbar_button("response-add-to-agent")
                                .icon(Icon::default().path("icons/sparkles.svg"))
                                .accessibility_label("Add to Agent")
                                .tooltip_with_action(
                                    "Add to Agent",
                                    &crate::AddToAgent,
                                    Some("Workspace"),
                                )
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(crate::AddToAgent.boxed_clone(), cx)
                                }),
                        )
                    })
                    .child(
                        toolbar_button("response-save")
                            .icon(Icon::default().path("icons/download.svg"))
                            .accessibility_label("Save response to a file")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_body(window, cx);
                            })),
                    ),
            )
            .when_some(
                match body {
                    Body::Raw { view, search } => search.as_ref().map(|search| (search, view)),
                    _ => None,
                },
                |body, (search, view)| body.child(Self::body_search_bar(search, view, cx)),
            )
            .child(
                div()
                    .debug_selector(|| "response-body".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(body.view().cached(StyleRefinement::default().size_full())),
            )
            .into_any_element()
    }

    /// Show the body in a mode. A mode the body does not have falls back to
    /// raw text, or to hex for a binary body.
    pub(super) fn show(&mut self, mode: BodyMode, window: &mut Window, cx: &mut Context<Self>) {
        let ResponseState::Received { content, body, .. } = &mut self.state else {
            return;
        };
        let mode = if content.modes().contains(&mode) {
            mode
        } else if !content.binary {
            BodyMode::Raw
        } else {
            BodyMode::Hex
        };

        *body = Body::new(content, mode, self.wrap, window, cx);
        self.mode = mode;
        cx.notify();
    }

    fn toggle_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.wrap = !self.wrap;
        match &self.state {
            ResponseState::Received {
                body: Body::Raw { view, .. },
                ..
            } => view.update(cx, |view, cx| view.set_wrap(self.wrap, cx)),
            ResponseState::Received {
                body: Body::Pretty(editor),
                ..
            } => {
                let editor = editor.read(cx).0.clone();
                editor.update(cx, |editor, cx| editor.set_soft_wrap(self.wrap, window, cx));
            }
            _ => {}
        }
        cx.notify();
    }
}

fn toolbar_button(id: &'static str) -> Button {
    Button::new(id)
        .debug_selector(move || id.into())
        .ghost()
        .small()
}

/// GPUI Kit has no XML grammar of its own.
pub(crate) fn register_xml() {
    static REGISTER: Once = Once::new();

    REGISTER.call_once(|| {
        LanguageRegistry::singleton().register(
            "xml",
            &LanguageConfig::new(
                "xml",
                tree_sitter::Language::new(tree_sitter_xml::LANGUAGE_XML),
                Vec::new(),
                tree_sitter_xml::XML_HIGHLIGHT_QUERY,
                "",
                "",
            ),
        );
    });
}
