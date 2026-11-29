use gpui_kit::component::{button::*, *};
use gpui_kit::{prelude::FluentBuilder as _, *};

use super::definition::DefinitionState;
use super::draft::GrpcDraft;
use super::invocation::Call;
use crate::ui;

impl GrpcDraft {
    /// The JSON message editor. Below it, streaming requests get Send and
    /// End Streaming while their call is open.
    pub(super) fn message_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let message = self.message_state(window, cx);
        let has_example = matches!(&self.definition, DefinitionState::Loaded { definition, .. }
            if definition.method(self.request.method.trim()).is_some());
        let (call, send_error) = match &self.call {
            Call::Open {
                call, send_error, ..
            } => (Some(call), send_error.clone()),
            _ => (None, None),
        };
        let streams_requests = call
            .map(|call| call.kind.streams_requests())
            .or_else(|| self.method_kind().map(|kind| kind.streams_requests()))
            .unwrap_or(false);
        let sending = call.is_some_and(|call| call.kind.streams_requests() && call.is_sending());

        v_flex()
            .size_full()
            .min_h_0()
            .gap_2()
            .child(message.render("grpc-message", "JSON message", cx))
            .child(
                h_flex()
                    .flex_none()
                    .h_8()
                    .gap_2()
                    .child(
                        Button::new("grpc-example-message")
                            .debug_selector(|| "grpc-example-message".into())
                            .ghost()
                            .small()
                            .icon(Icon::default().path("icons/wand-sparkles.svg"))
                            .label("Use Example Message")
                            .disabled(!has_example)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.use_example_message(window, cx)
                            })),
                    )
                    .child(
                        Button::new("grpc-format-message")
                            .debug_selector(|| "grpc-format-message".into())
                            .ghost()
                            .small()
                            .label("Format")
                            .disabled(!self.message_json_valid)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.format_message(window, cx)),
                            ),
                    )
                    .child(message.vim)
                    .child(div().flex_1())
                    .when_some(send_error, |row, error| {
                        row.child(
                            div()
                                .debug_selector(|| "grpc-send-error".into())
                                .min_w_0()
                                .text_ellipsis()
                                .text_xs()
                                .text_color(cx.theme().danger)
                                .child(error),
                        )
                    })
                    .when(streams_requests, |row| {
                        row.child(
                            Button::new("grpc-end-streaming")
                                .debug_selector(|| "grpc-end-streaming".into())
                                .outline()
                                .small()
                                .label("End Streaming")
                                .disabled(!sending)
                                .on_click(cx.listener(|this, _, _, cx| this.end_stream(cx))),
                        )
                        .child(
                            Button::new("grpc-send-message")
                                .debug_selector(|| "grpc-send-message".into())
                                .primary()
                                .small()
                                .label("Send")
                                .disabled(!sending)
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.send_message(window, cx)
                                    }),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    fn format_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(message) = &self.message {
            ui::format_json_editor(message.editor.clone(), window, cx, |_, _| {}).detach();
        }
    }
}
