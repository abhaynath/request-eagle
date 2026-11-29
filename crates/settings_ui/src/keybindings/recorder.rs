use gpui_kit::component::button::*;
use gpui_kit::component::*;
use gpui_kit::{prelude::FluentBuilder as _, *};
use keybindings_service::{self as keybindings, Command};
use request_eagle_theme::shortcut_keycaps;

use super::KeybindingsPage;

pub(super) struct Recording {
    pub(super) command: Command,
    pub(super) keystroke: Option<Keystroke>,
    pub(super) error: Option<String>,
}

impl KeybindingsPage {
    pub(super) fn recorder_subscriptions(
        recorder_scope: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [Subscription; 2] {
        let view = cx.weak_entity();
        let settings_window = window.window_handle();

        // Intercept before GPUI resolves actions. An ordinary key listener is too
        // late to stop shortcuts such as Quit while the recorder is active.
        let interceptor = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != settings_window {
                return;
            }

            let _ = view.update(cx, |this, cx| {
                // Focus changes immediately on activation; its parent scope is
                // only present after the next paint, so do not wait for that tree.
                if this.search_by_shortcut && this.search_focus.is_focused(window) {
                    this.record_search_key(&event.keystroke, cx);
                } else if this.recording.is_some() && this.recorder_focus.is_focused(window) {
                    this.record_key(&event.keystroke, cx);
                } else {
                    return;
                }

                window.prevent_default();
                cx.stop_propagation();
            });
        });

        let blur_subscription = cx.on_focus_out(recorder_scope, window, |this, _, _, cx| {
            if this.recording.take().is_some() {
                cx.notify();
            }
        });

        [interceptor, blur_subscription]
    }

    pub(super) fn start_recording(
        &mut self,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.recording = Some(Recording {
            command,
            keystroke: None,
            error: None,
        });
        self.error = None;

        window.focus(&self.recorder_focus, cx);

        cx.notify();
    }

    pub(super) fn cancel_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recording = None;
        self.focus_search(window, cx);

        cx.notify();
    }

    fn record_key(&mut self, stroke: &Keystroke, cx: &mut Context<Self>) {
        if is_modifier_only(stroke) {
            return;
        }

        let Some(recording) = &mut self.recording else {
            return;
        };

        recording.keystroke = Some(stroke.clone());
        recording.error = keybindings::validate_override(
            recording.command.id,
            &stroke.unparse(cx.platform_info().os),
            cx,
        )
        .err()
        .map(|e| e.to_string());

        cx.notify();
    }

    fn apply_recording(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(recording) = &self.recording else {
            return;
        };
        let id = recording.command.id;
        let keys = if save {
            if recording.error.is_some() {
                return;
            }
            let Some(stroke) = &recording.keystroke else {
                return;
            };
            Some(stroke.unparse(cx.platform_info().os))
        } else {
            None
        };

        match keybindings::set_override(id, keys.as_deref(), cx) {
            Ok(()) => {
                self.error = None;
                self.cancel_recording(window, cx);
            }
            Err(error) => {
                if let Some(recording) = &mut self.recording {
                    recording.error = Some(error.to_string());
                }

                cx.notify();
            }
        }
    }

    pub(super) fn recorder_buttons(
        &self,
        recording: &Recording,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let has_binding = recording.command.binding.is_some();
        let button = |id: &'static str,
                      icon: IconName,
                      tooltip: &'static str,
                      disabled: bool,
                      action: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            Button::new(id)
                .debug_selector(move || id.into())
                .ghost()
                .small()
                .icon(icon)
                .tooltip(tooltip)
                .disabled(disabled)
                .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
        };

        h_flex()
            .gap_1()
            .child(button(
                "save-recording",
                IconName::Check,
                "Save shortcut",
                recording.keystroke.is_none() || recording.error.is_some(),
                |this, w, cx| this.apply_recording(true, w, cx),
            ))
            .child(
                button(
                    "remove-recording",
                    IconName::Delete,
                    "Remove shortcut",
                    !has_binding,
                    |this, w, cx| this.apply_recording(false, w, cx),
                )
                .when(has_binding, |this| {
                    this.text_color(cx.theme().muted_foreground)
                }),
            )
            .child(button(
                "cancel-recording",
                IconName::Close,
                "Cancel recording",
                false,
                Self::cancel_recording,
            ))
    }

    pub(super) fn render_recorder(
        &self,
        recording: &Recording,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let accent = if recording.error.is_some() {
            cx.theme().danger
        } else {
            cx.theme().primary
        };

        h_flex()
            .id("inline-keybinding-recorder")
            .debug_selector(|| "inline-keybinding-recorder".into())
            .track_focus(&self.recorder_scope)
            .w_full()
            .h_9()
            .child(
                h_flex()
                    .id("keybinding-recorder-input")
                    .role(Role::Button)
                    .aria_label(format!(
                        "Record shortcut for {}. All keys are captured. Click Save, Cancel, or Remove to finish.",
                        recording.command.label
                    ))
                    .track_focus(&self.recorder_focus)
                    .size_full()
                    .px_3()
                    .gap_1()
                    .rounded(cx.theme().radius_tokens().lg)
                    .border_1()
                    .border_color(accent)
                    .bg(accent.opacity(0.08))
                    .shadow(vec![BoxShadow {
                        color: accent.opacity(0.18),
                        offset: point(px(0.), px(0.)),
                        blur_radius: px(0.),
                        spread_radius: px(3.),
                        inset: false,
                    }])
                    .overflow_hidden()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            window.focus(&this.recorder_focus, cx);
                            window.prevent_default();
                        }),
                    )
                    .child(match &recording.keystroke {
                        Some(stroke) => h_flex()
                            .w_full()
                            .justify_end()
                            .child(shortcut_keycaps(stroke, cx))
                            .into_any_element(),
                        None => h_flex()
                            .gap_1()
                            .child(div().w(px(1.)).h_4().bg(cx.theme().foreground))
                            .child(
                                div()
                                    .text_sm()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_color(cx.theme().muted_foreground)
                                    .child("Press shortcut"),
                            )
                            .into_any_element(),
                    }),
            )
    }
}

/// Recorders wait for a key that completes a shortcut, ignoring modifier
/// presses on their own.
pub(super) fn is_modifier_only(stroke: &Keystroke) -> bool {
    stroke.key.is_empty()
        || matches!(
            stroke.key.as_str(),
            "cmd" | "platform" | "control" | "ctrl" | "alt" | "shift" | "function" | "fn"
        )
}
