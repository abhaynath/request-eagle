use std::time::Duration;

use gpui_kit::base::{ElementExt as _, SelectableText, TextSelectionScopeId};
use gpui_kit::component::{hover_card::HoverCard, *};
use gpui_kit::{prelude::FluentBuilder as _, *};
use request::{HttpMetrics, StatusCode};

use super::{
    content::ResponseContent,
    timing::{duration_label, timing_details},
    view::ResponseView,
};
use crate::ui;

impl ResponseView {
    /// The status, time, size and HTTP version. A status wider than
    /// `max_width` is shortened.
    pub(super) fn metadata(
        &self,
        content: &ResponseContent,
        max_width: Option<Pixels>,
        cx: &Context<Self>,
    ) -> Div {
        let response = content.http();
        let status = response.status;
        let metrics = response.metrics;
        let body_bytes = content.omitted_body.unwrap_or(content.body().len());
        let downloaded_body_bytes = metrics.encoded_response_body_bytes.unwrap_or(body_bytes);
        let processing = content.processing;
        let elapsed = content.execution.elapsed + processing;
        let encoded = response
            .headers
            .get_all("content-encoding")
            .iter()
            .any(|value| {
                value.to_str().map_or(true, |value| {
                    value
                        .split(',')
                        .any(|encoding| !encoding.trim().eq_ignore_ascii_case("identity"))
                })
            });
        let decoded = !encoded || metrics.encoded_response_body_bytes.is_some();
        let color = status_color(status, cx);

        // Details that do not fit wrap onto a second line, which is clipped,
        // so they hide whole, from the last. Each part fills the line's
        // height, so none of the second line shows. The status stays: the
        // line is at least as wide as its widest part.
        h_flex()
            .debug_selector(|| "response-metadata".into())
            .h_8()
            .flex_wrap()
            .justify_end()
            .gap_x_2()
            .overflow_hidden()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(
                h_flex().h_8().child(
                    self.hover_detail(
                        "response-status-details",
                        "response-status-overlay",
                        0,
                        ui::status_badge(
                            SelectableText::new("response-status-text", status.to_string()),
                            color,
                            cx,
                        )
                        .debug_selector(|| "response-status".into())
                        .truncate()
                        .cursor_text()
                        .when_some(max_width, |pill, width| pill.max_w(width)),
                        move |panel, _| {
                            panel
                                .w_64()
                                .child(
                                    div().font_weight(FontWeight::SEMIBOLD).text_xs().child(
                                        SelectableText::new("status-title", status.to_string()),
                                    ),
                                )
                                .child(
                                    SelectableText::new(
                                        "status-description",
                                        status_description(status),
                                    )
                                    .document_order(1),
                                )
                        },
                        cx,
                    ),
                ),
            )
            .child(detail(self.hover_detail(
                "response-time-details",
                "response-time-overlay",
                1,
                text_trigger(
                    "response-time",
                    "response-time-text",
                    duration_label(elapsed),
                    1,
                ),
                move |panel, cx| {
                    panel
                        .w(rems(28.))
                        .child(timing_details(metrics, processing, elapsed, cx))
                },
                cx,
            )))
            .child(detail(self.hover_detail(
                "response-size-details",
                "response-size-overlay",
                2,
                text_trigger(
                    "response-size",
                    "response-size-text",
                    ui::size_label(downloaded_body_bytes + metrics.response_header_bytes),
                    2,
                ),
                move |panel, cx| {
                    size_details(
                        panel,
                        metrics,
                        body_bytes,
                        downloaded_body_bytes,
                        decoded,
                        cx,
                    )
                },
                cx,
            )))
            .child(detail(
                div().whitespace_nowrap().cursor_text().child(
                    SelectableText::new("response-version", format!("{:?}", response.version))
                        .document_order(3),
                ),
            ))
    }

    fn hover_detail(
        &self,
        id: &'static str,
        overlay: &'static str,
        slot: usize,
        trigger: impl IntoElement + 'static,
        build: impl Fn(Div, &App) -> Div + 'static,
        cx: &Context<Self>,
    ) -> HoverCard {
        let focus = self.focus.clone();
        let owner = cx.entity_id();

        HoverCard::new(id)
            .on_open_change(cx.listener(move |this, open, _, cx| {
                this.detail_open[slot] = *open;
                cx.notify();
            }))
            .anchor(Anchor::TopRight)
            .open_delay(Duration::from_millis(250))
            .p_2()
            .trigger(trigger)
            .content(move |_, _, cx| {
                build(panel(overlay, focus.clone(), owner, cx), cx)
                    .text_selection_scope(TextSelectionScopeId::default())
            })
    }

    /// The status of an event stream that is open, whose time and size are
    /// still growing, or that broke before they were measured. A status wider
    /// than `max_width` is shortened.
    pub(super) fn stream_status(
        &self,
        content: &ResponseContent,
        streaming: bool,
        max_width: Option<Pixels>,
        cx: &Context<Self>,
    ) -> Div {
        let status = content.http().status;
        let color = status_color(status, cx);

        // Like the metadata, the badge hides when it does not fit, and the
        // status stays.
        h_flex()
            .debug_selector(|| "response-stream-status".into())
            .h_8()
            .flex_wrap()
            .justify_end()
            .gap_x_2()
            .overflow_hidden()
            .whitespace_nowrap()
            .child(
                h_flex().h_8().child(
                    ui::status_badge(status.to_string(), color, cx)
                        .debug_selector(|| "response-status".into())
                        .when_some(max_width, |pill, width| pill.max_w(width))
                        .truncate(),
                ),
            )
            .when(streaming, |row| {
                row.child(
                    h_flex().h_8().child(
                        ui::status_badge("STREAMING", cx.theme().info, cx)
                            .debug_selector(|| "response-streaming".into()),
                    ),
                )
            })
    }
}

/// The color of an HTTP status, by its class.
pub fn status_color(status: StatusCode, cx: &App) -> Hsla {
    if status.is_success() {
        cx.theme().success
    } else if status.is_redirection() {
        cx.theme().warning
    } else if status.is_informational() {
        cx.theme().info
    } else {
        cx.theme().danger
    }
}

fn text_trigger(selector: &'static str, id: &'static str, text: String, order: u64) -> Div {
    div()
        .debug_selector(move || selector.into())
        .whitespace_nowrap()
        .cursor_text()
        .child(SelectableText::new(id, text).document_order(order))
}

fn size_details(
    panel: Div,
    metrics: HttpMetrics,
    body_bytes: usize,
    downloaded: usize,
    decoded: bool,
    cx: &App,
) -> Div {
    let response_total = downloaded + metrics.response_header_bytes;
    let request_total = metrics.request_header_bytes + metrics.request_body_bytes;
    let response_rows = [
        ("response-total", "Response size", Some(response_total)),
        (
            "response-headers",
            "Headers (estimated)",
            Some(metrics.response_header_bytes),
        ),
        ("response-body", "Downloaded body", Some(downloaded)),
        (
            "response-decoded",
            "Uncompressed",
            decoded.then_some(body_bytes),
        ),
    ];
    let request_rows = [
        ("request-total", "Request size (known)", Some(request_total)),
        (
            "request-headers",
            "Prepared headers",
            Some(metrics.request_header_bytes),
        ),
        ("request-body", "Body", Some(metrics.request_body_bytes)),
    ];

    panel
        .w_72()
        .children(size_rows(response_rows, 0))
        .child(div().h(px(1.)).my_1().bg(cx.theme().border))
        .children(size_rows(request_rows, 4))
        .child(
            div()
                .pt_1()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(
                    SelectableText::new(
                        "size-note",
                        "Header sizes estimate prepared name: value text, excluding transport framing, HTTP/2 pseudo-headers and header compression.",
                    )
                    .document_order(14),
                ),
        )
}

fn size_rows<const N: usize>(
    rows: [(&'static str, &'static str, Option<usize>); N],
    start: u64,
) -> impl Iterator<Item = Div> {
    rows.into_iter()
        .enumerate()
        .map(move |(index, (id, label, bytes))| {
            let value = bytes.map_or_else(|| "Not decoded".to_owned(), bytes_label);
            detail_row(id, start + index as u64, label, value)
                .when(index == 0, |row| row.font_weight(FontWeight::SEMIBOLD))
        })
}

fn panel(id: &'static str, focus: FocusHandle, owner: EntityId, cx: &App) -> Div {
    v_flex()
        .debug_selector(move || id.to_owned())
        .gap_2()
        .text_xs()
        .text_color(cx.theme().foreground)
        .capture_any_mouse_down(move |event: &MouseDownEvent, window, cx| {
            if event.button == MouseButton::Left {
                window.focus(&focus, cx);
                cx.notify(owner);
            }
        })
        .on_mouse_move(move |event, _, cx| {
            if event.pressed_button == Some(MouseButton::Left) {
                cx.notify(owner);
            }
        })
}

/// A detail after the status, with the dot that separates it.
fn detail(value: impl IntoElement) -> Div {
    h_flex().h_8().gap_2().child("•").child(value)
}

fn detail_row(id: &'static str, order: u64, label: &'static str, value: String) -> Div {
    h_flex()
        .debug_selector(move || format!("detail-{id}"))
        .gap_2()
        .child(
            div()
                .flex_1()
                .cursor_text()
                .child(SelectableText::new((id, 0usize), label).document_order(order * 2)),
        )
        .child(
            div()
                .cursor_text()
                .child(SelectableText::new((id, 1usize), value).document_order(order * 2 + 1)),
        )
}

fn bytes_label(bytes: usize) -> String {
    if bytes < 1024 {
        ui::size_label(bytes)
    } else {
        format!("{} ({bytes} B)", ui::size_label(bytes))
    }
}

fn status_description(status: StatusCode) -> &'static str {
    match status.as_u16() {
        200 => "Request successful. The server returned the requested response.",
        201 => "Request successful. A new resource was created.",
        202 => "The request was accepted for processing, which may not be complete yet.",
        204 => "Request successful. The server returned no response body.",
        301 | 308 => "The resource has moved permanently. See the Location response header.",
        302 | 303 | 307 => "The server redirected this request. See the Location response header.",
        304 => "The resource has not changed. A cached representation can be used.",
        400 => "The server could not process the request because it was invalid.",
        401 => "Authentication is required or the supplied credentials were rejected.",
        403 => "The server refused access to the requested resource.",
        404 => "The server could not find the requested resource.",
        405 => "This HTTP method is not allowed for the resource. See the Allow header.",
        408 => "The server timed out waiting for the request.",
        409 => "The request conflicts with the current state of the resource.",
        413 => "The request body exceeds the server's size limit.",
        415 => "The server does not support this request's media type.",
        422 => "The server understood the request format but could not process its contents.",
        429 => "Too many requests. Check the Retry-After header before retrying.",
        500 => "The server encountered an unexpected error while processing the request.",
        502 => "The gateway received an invalid response from an upstream server.",
        503 => "The server is temporarily unable to handle the request.",
        504 => "The gateway timed out waiting for an upstream server.",
        _ if status.is_informational() => "An informational response from the server.",
        _ if status.is_success() => "The server successfully processed the request.",
        _ if status.is_redirection() => "The server returned a redirection response.",
        _ if status.is_client_error() => {
            "The server rejected the request. Inspect the response for details."
        }
        _ if status.is_server_error() => {
            "The server failed to complete the request. Inspect the response for details."
        }
        _ => "The server returned a non-standard HTTP status code.",
    }
}
