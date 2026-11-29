use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _,
    button::*,
    h_flex,
    input::{Input, InputEvent, InputState},
    progress::Progress,
    select::{Select, SelectState},
    v_flex,
};
use gpui_kit::{prelude::*, *};
use preferences::{HttpVersion, Preferences, RequestPreferences, UpdateTrack};
use updater::{INSTALLS_IN_APP, UpdateStatus, Updater};

use crate::layout::{
    SelectOptions, enum_select, error_text, page_header, page_shell, row, save_preferences,
    section, stacked_field, switch_row,
};

const RELAUNCH_NOTE: &str = "You can keep working. Relaunch when you're ready.";

const UPDATE_TRACKS: [(UpdateTrack, &str); 2] = [
    (UpdateTrack::Stable, "Stable"),
    (UpdateTrack::Nightly, "Nightly"),
];

const HTTP_VERSIONS: [(HttpVersion, &str); 3] = [
    (HttpVersion::Auto, "Auto"),
    (HttpVersion::Http1_1, "HTTP/1.1"),
    (HttpVersion::Http2, "HTTP/2"),
];

#[derive(Clone, Copy, Default)]
enum UpdateAction {
    #[default]
    Check,
    Download,
    Relaunch,
}

#[derive(Default)]
struct UpdateView {
    message: String,
    failed: bool,
    progress: Option<(&'static str, Option<f32>, Option<String>)>,
    note: Option<&'static str>,
    action: UpdateAction,
    button_label: &'static str,
    button_disabled: bool,
}

pub(crate) struct GeneralSettings {
    updater: Entity<Updater>,
    update_track: Entity<SelectState<SelectOptions>>,
    http_version: Entity<SelectState<SelectOptions>>,
    timeout: Entity<InputState>,
    max_response_size: Entity<InputState>,
    update_track_error: Option<String>,
    editor_error: Option<String>,
    request_error: Option<String>,
    usage_data_error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl GeneralSettings {
    pub(crate) fn new(
        updater: Entity<Updater>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (track, http_version) = {
            let preferences = cx.global::<Preferences>();
            (preferences.update_track, preferences.request.http_version)
        };

        // The updater follows the saved preference and checks the new track.
        let (update_track, track_sub) =
            enum_select(&UPDATE_TRACKS, track, window, cx, |this, track, cx| {
                this.update_track_error =
                    save_preferences("the update track", |p| p.update_track = track, cx);
                cx.notify();
            });
        let (http_version, version_sub) =
            enum_select(&HTTP_VERSIONS, http_version, window, cx, |this, v, cx| {
                this.save_request(|r| r.http_version = v, cx);
            });
        let (timeout, timeout_sub) =
            numeric_input(|r| r.timeout_ms, |r, v| r.timeout_ms = v, window, cx);
        let (max_response_size, size_sub) = numeric_input(
            |r| r.max_response_size_mb,
            |r, v| r.max_response_size_mb = v,
            window,
            cx,
        );

        let subscriptions = vec![
            cx.observe(&updater, |_, _, cx| cx.notify()),
            cx.observe_global::<Preferences>(|_, cx| cx.notify()),
            track_sub,
            version_sub,
            timeout_sub,
            size_sub,
        ];

        Self {
            updater,
            update_track,
            http_version,
            timeout,
            max_response_size,
            update_track_error: None,
            editor_error: None,
            request_error: None,
            usage_data_error: None,
            _subscriptions: subscriptions,
        }
    }

    fn save_request(
        &mut self,
        change: impl FnOnce(&mut RequestPreferences),
        cx: &mut Context<Self>,
    ) {
        self.request_error = save_preferences("request settings", |p| change(&mut p.request), cx);
        cx.notify();
    }
}

fn numeric_input(
    get: fn(&RequestPreferences) -> u64,
    set: fn(&mut RequestPreferences, u64),
    window: &mut Window,
    cx: &mut Context<GeneralSettings>,
) -> (Entity<InputState>, Subscription) {
    let initial = get(&cx.global::<Preferences>().request);
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(initial.to_string())
            .validate(|value, _| {
                value.is_empty()
                    || (value.bytes().all(|byte| byte.is_ascii_digit())
                        && value.parse::<u64>().is_ok())
            })
    });
    let subscription = cx.subscribe_in(
        &input,
        window,
        move |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                if let Ok(value) = input.read(cx).value().parse::<u64>() {
                    this.save_request(|request| set(request, value), cx);
                }
            }
            InputEvent::Blur | InputEvent::PressEnter { .. } => {
                let value = get(&cx.global::<Preferences>().request);
                input.update(cx, |input, cx| {
                    input.set_value(value.to_string(), window, cx)
                });
            }
            _ => {}
        },
    );

    (input, subscription)
}

fn describe_update(status: &UpdateStatus) -> UpdateView {
    let check = |message: &str, failed: bool| UpdateView {
        message: message.to_owned(),
        failed,
        button_label: "Check for updates",
        ..Default::default()
    };
    let in_app_note = INSTALLS_IN_APP.then_some(RELAUNCH_NOTE);

    match status {
        UpdateStatus::Idle => check("Check for a new version of Request Eagle.", false),
        UpdateStatus::UpToDate => check("You're up to date.", false),
        UpdateStatus::Managed => check(
            "Your package manager delivers updates for this copy.",
            false,
        ),
        UpdateStatus::Error(error) => check(error, true),
        UpdateStatus::Checking => UpdateView {
            message: "Checking for updates…".into(),
            progress: Some(("Checking for updates", None, None)),
            button_label: "Checking…",
            button_disabled: true,
            ..Default::default()
        },
        UpdateStatus::Available(manifest) => UpdateView {
            message: format!("Version {} is available.", manifest.version),
            note: Some(if INSTALLS_IN_APP {
                RELAUNCH_NOTE
            } else {
                "The update downloads in your browser. Open it to install."
            }),
            action: UpdateAction::Download,
            button_label: "Download update",
            ..Default::default()
        },
        UpdateStatus::Downloading {
            version,
            downloaded_bytes,
            total_bytes,
        } => {
            let total = total_bytes.filter(|&total| total > 0);
            let percentage = total.map(|total| {
                (*downloaded_bytes as f64 / total as f64 * 100.).clamp(0., 100.) as f32
            });
            let mb = |bytes: u64| bytes as f64 / 1_000_000.;
            let bytes = match total {
                Some(total) => format!("{:.1} MB of {:.1} MB", mb(*downloaded_bytes), mb(total)),
                None => format!("{:.1} MB downloaded", mb(*downloaded_bytes)),
            };

            UpdateView {
                message: format!("Downloading version {version}…"),
                progress: Some(("Update download progress", percentage, Some(bytes))),
                note: in_app_note,
                action: UpdateAction::Download,
                button_label: "Downloading…",
                button_disabled: true,
                ..Default::default()
            }
        }
        UpdateStatus::Verifying(version) => UpdateView {
            message: format!("Verifying version {version}…"),
            progress: Some(("Verifying update", None, None)),
            note: in_app_note,
            action: UpdateAction::Download,
            button_label: "Verifying…",
            button_disabled: true,
            ..Default::default()
        },
        UpdateStatus::Ready(version) => UpdateView {
            message: format!("Version {version} is ready to install."),
            note: Some("Download verified. Quit and relaunch to finish installing the update."),
            action: UpdateAction::Relaunch,
            button_label: "Quit and relaunch",
            ..Default::default()
        },
    }
}

impl Render for GeneralSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cx: &Context<Self> = cx;
        let (version_title, update) = {
            let updater = self.updater.read(cx);
            (
                format!("Request Eagle {}", updater.current_version()),
                describe_update(updater.status()),
            )
        };
        let prefs = cx.global::<Preferences>();
        let muted = cx.theme().muted_foreground;

        let percentage = update.progress.as_ref().and_then(|(_, pct, _)| *pct);
        let track_disabled =
            matches!(update.action, UpdateAction::Download) && update.button_disabled;
        let (button_id, primary, external) = match update.action {
            UpdateAction::Check => ("check-for-updates", false, false),
            UpdateAction::Download => ("download-update", true, !INSTALLS_IN_APP),
            UpdateAction::Relaunch => ("relaunch-update", true, false),
        };
        let action = update.action;
        let update_button = Button::new(button_id)
            .debug_selector(move || button_id.into())
            .map(|b| if primary { b.primary() } else { b.outline() })
            .disabled(update.button_disabled)
            .label(update.button_label)
            .when(external, |b| b.icon(IconName::ExternalLink))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.updater.update(cx, |updater, cx| match action {
                    UpdateAction::Check => updater.check(cx),
                    UpdateAction::Download => updater.download(cx),
                    UpdateAction::Relaunch => updater.relaunch(cx),
                });
            }));

        let update_status = v_flex()
            .w_full()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .when(update.failed, |this| this.text_color(cx.theme().danger))
                            .child(update.message),
                    )
                    .when_some(percentage, |this, percentage| {
                        this.child(div().flex_shrink_0().child(format!("{percentage:.0}%")))
                    }),
            )
            .when_some(update.progress, |this, (label, percentage, bytes)| {
                this.child(
                    Progress::new("update-progress")
                        .accessibility_label(label)
                        .small()
                        .value(percentage.unwrap_or(0.))
                        .loading(percentage.is_none()),
                )
                .children(bytes)
            })
            .children(update.note);

        let numeric_field = |input: &Entity<InputState>, unit: &'static str| {
            div().w_40().flex_shrink_0().child(
                Input::new(input)
                    .suffix(div().text_color(muted).child(unit))
                    .w_full(),
            )
        };
        let request_switch = |id: &'static str,
                              title: &'static str,
                              description: &'static str,
                              checked: bool,
                              set: fn(&mut RequestPreferences, bool)| {
            switch_row(
                id,
                title,
                description,
                checked,
                cx.listener(move |this, checked, _, cx| {
                    this.save_request(|r| set(r, *checked), cx);
                }),
                cx,
            )
        };
        let request_switches = [
            request_switch(
                "ssl-certificate-verification",
                "SSL certificate verification",
                "Verify the server certificate before sending requests. Disabling this allows untrusted certificates. A request can change this in its Settings tab.",
                prefs.request.ssl_certificate_verification,
                |r, v| r.ssl_certificate_verification = v,
            ),
            request_switch(
                "follow-all-redirects",
                "Follow all redirects",
                "Automatically follow HTTP redirects to the final response. A request can change this in its Settings tab.",
                prefs.request.follow_all_redirects,
                |r, v| r.follow_all_redirects = v,
            ),
            request_switch(
                "cookie-jar",
                "Cookie jar",
                "Keep the cookies that responses set and send them with later requests to the same sites.",
                prefs.request.cookie_jar,
                |r, v| r.cookie_jar = v,
            ),
        ];
        let cli_link = |id: &'static str, label: &'static str, outline: bool, url: &'static str| {
            Button::new(id)
                .map(|b| if outline { b.outline() } else { b.ghost() })
                .label(label)
                .icon(IconName::ExternalLink)
                .on_click(move |_, _, cx| cx.open_url(url))
        };

        page_shell()
            .child(page_header("General", None, None, cx))
            .child(
                section("Updates")
                    .child(row(
                        version_title,
                        update_status,
                        div().flex_shrink_0().child(update_button),
                        cx,
                    ))
                    .child(row(
                        "Update track",
                        "Use stable releases or nightly builds. Switch back anytime.",
                        div().w_40().flex_shrink_0().child(
                            Select::new(&self.update_track)
                                .accessibility_label("Update track")
                                .disabled(track_disabled)
                                .w_full(),
                        ),
                        cx,
                    ))
                    .children(error_text(self.update_track_error.as_deref(), cx)),
            )
            .child(
                section("Editor")
                    .child(
                        switch_row(
                            "vim-mode",
                            "Vim mode",
                            "Use Vim keybindings in request body and script editors.",
                            prefs.vim_mode,
                            cx.listener(|this, checked, _, cx| {
                                this.editor_error =
                                    save_preferences("Vim mode", |p| p.vim_mode = *checked, cx);
                                cx.notify();
                            }),
                            cx,
                        )
                        .debug_selector(|| "vim-mode-row".into()),
                    )
                    .children(error_text(self.editor_error.as_deref(), cx)),
            )
            .child(
                section("Request")
                    .child(row(
                        "HTTP version",
                        "Select the HTTP version to use for sending the request.",
                        div().w_40().flex_shrink_0().child(
                            Select::new(&self.http_version)
                                .accessibility_label("HTTP version")
                                .w_full(),
                        ),
                        cx,
                    ))
                    .child(row(
                        "Request timeout",
                        "Set how long a request should wait for a response before timing out. To never time out, set to 0. A request can change this in its Settings tab.",
                        numeric_field(&self.timeout, "ms"),
                        cx,
                    ))
                    .child(row(
                        "Max response size",
                        "Set the maximum size of a response to download. To download a response of any size, set to 0.",
                        numeric_field(&self.max_response_size, "MB"),
                        cx,
                    ))
                    .children(request_switches)
                    .children(error_text(self.request_error.as_deref(), cx)),
            )
            .child(
                section("Agent CLI")
                    .debug_selector(|| "cli-install-section".into())
                    .child(stacked_field(
                        "Request Eagle CLI",
                        "Let AI agents manage saved collections, run requests, and edit settings from the terminal. The CLI works independently of the app and is a separate download for macOS and Linux.",
                        h_flex()
                            .pt_1()
                            .flex_wrap()
                            .gap_2()
                            .child(cli_link(
                                "download-cli",
                                "Download CLI",
                                true,
                                "https://github.com/gregor-tokarev/request-eagle/releases/latest",
                            ))
                            .child(cli_link(
                                "cli-instructions",
                                "Installation instructions",
                                false,
                                "https://github.com/gregor-tokarev/request-eagle/blob/main/docs/cli.md#install",
                            )),
                        cx,
                    )),
            )
            .child(
                section("Privacy")
                    .child(switch_row(
                        "share-usage-data",
                        "Share usage data",
                        "Send anonymous statistics about which features you use, to help improve Request Eagle. Your requests, responses and collections are never sent.",
                        prefs.share_usage_data,
                        cx.listener(|this, checked, _, cx| {
                            this.usage_data_error = save_preferences(
                                "the usage data setting",
                                |p| p.share_usage_data = *checked,
                                cx,
                            );

                            // Turning usage data off stops it until the app quits,
                            // even when the choice could not be saved.
                            if this.usage_data_error.is_some() && !*checked {
                                cx.global_mut::<Preferences>().share_usage_data = false;
                            }

                            cx.notify();
                        }),
                        cx,
                    ))
                    .children(error_text(self.usage_data_error.as_deref(), cx)),
            )
    }
}
