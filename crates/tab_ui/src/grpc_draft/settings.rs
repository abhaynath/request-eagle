use gpui_kit::component::{
    input::{Input, InputEvent, InputState},
    switch::Switch,
    *,
};
use gpui_kit::*;

use super::draft::GrpcDraft;
use crate::request_settings::{
    follow_preference, preferences, row, rows, timeout_field, timeout_row, verify_certificates_row,
};

impl GrpcDraft {
    /// Create the settings inputs when the Settings tab is first shown.
    pub(super) fn settings_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.server_name.is_some() {
            return;
        }

        let settings = &self.request.settings;
        let timeout_ms = settings.timeout_ms;
        let server_name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Host name")
                .default_value(settings.server_name.clone())
        });
        let max_message = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(preferences(cx).max_response_size_mb.to_string())
                .default_value(
                    settings
                        .max_response_message_mb
                        .map(|megabytes| megabytes.to_string())
                        .unwrap_or_default(),
                )
        });
        let timeout = timeout_field(
            timeout_ms,
            window,
            cx,
            &mut self._subscriptions,
            |this, timeout, cx| {
                this.request.settings.timeout_ms = timeout;
                cx.notify();
            },
        );

        self._subscriptions.push(cx.subscribe_in(
            &server_name,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.request.settings.server_name = input.read(cx).value().trim().to_owned();
                    this.schedule_reflection(window, cx);
                    cx.notify();
                }
            },
        ));
        self._subscriptions.push(cx.subscribe(
            &max_message,
            |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value();

                    // An empty or invalid value follows the preference.
                    this.request.settings.max_response_message_mb = value.trim().parse().ok();
                    cx.notify();
                }
            },
        ));
        self._subscriptions.push(follow_preference(
            &max_message,
            |preferences| preferences.max_response_size_mb.to_string(),
            window,
            cx,
        ));
        self.server_name = Some(server_name);
        self.max_message = Some(max_message);
        self.timeout = Some(timeout);
    }

    pub(super) fn settings_tab(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.settings_inputs(window, cx);

        let settings = &self.request.settings;
        let include_defaults = settings.include_default_fields;

        rows(
            [
                verify_certificates_row(
                    "grpc-verify-certificates",
                    "Verify the server certificate when invoking a method over a secure connection. Follows Settings until changed here.",
                    settings.verify_certificates,
                    cx.listener(|this, value: &Option<bool>, window, cx| {
                        this.request.settings.verify_certificates = *value;
                        this.schedule_reflection(window, cx);
                        this.redraw(cx);
                    }),
                    cx,
                ),
                row(
                    "Override server name for certificate verification",
                    "Check the certificate against this name instead of the URL's host.",
                    div()
                        .debug_selector(|| "grpc-server-name".into())
                        .w_40()
                        .child(Input::new(self.server_name.as_ref().unwrap())),
                    cx,
                ),
                timeout_row(
                    "grpc-timeout",
                    "Request timeout",
                    "How long to wait for a unary call or server reflection, in ms. Streams stay open until they end. To never time out, set to 0. Empty follows Settings.",
                    self.timeout.as_ref().unwrap(),
                    cx,
                ),
                row(
                    "Include fields with default values in the response",
                    "Show response fields with default values, such as empty strings and zeros. Turn this off to leave them out.",
                    div()
                        .debug_selector(|| "grpc-include-default-fields".into())
                        .child(
                            Switch::new("grpc-include-default-fields")
                                .accessibility_label(
                                    "Include fields with default values in the response",
                                )
                                .checked(include_defaults)
                                .on_click(cx.listener(|this, checked, _, cx| {
                                    this.request.settings.include_default_fields = *checked;
                                    this.redraw(cx);
                                })),
                        ),
                    cx,
                ),
                row(
                    "Maximum response message size",
                    "The largest message to receive, in MB. To receive messages of any size, set to 0. Empty follows Settings.",
                    div()
                        .debug_selector(|| "grpc-max-message".into())
                        .w_40()
                        .child(
                            Input::new(self.max_message.as_ref().unwrap())
                                .suffix(div().text_color(cx.theme().muted_foreground).child("MB")),
                        ),
                    cx,
                ),
            ],
            cx,
        )
        .debug_selector(|| "grpc-settings".into())
        .into_any_element()
    }
}
