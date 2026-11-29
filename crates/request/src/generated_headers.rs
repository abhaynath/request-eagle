use percent_encoding::percent_decode_str;
use url::{Position, Url};

use crate::{Field, Method};

/// The client name requests send unless they name their own. Some servers
/// turn away requests without one, or with the name of a command-line tool.
pub const USER_AGENT: &str = "RequestEagle";

/// Defaults shared by request execution and the header editor's preview.
/// Host is conveyed as :authority on HTTP/2. Explicit header names take
/// precedence, case-insensitively. Body length is in bytes, not characters.
pub fn generated_headers(
    method: Method,
    path: &str,
    headers: &[Field],
    body_bytes: usize,
) -> Vec<(String, String)> {
    let has = |name: &str| Field::has_ignore_ascii_case(headers, name);
    let mut generated = Vec::new();

    if let Ok(url) = Url::parse(path)
        && matches!(url.scheme(), "http" | "https")
    {
        if !has("host") {
            generated.push((
                "Host".into(),
                url[Position::BeforeHost..Position::AfterPort].to_owned(),
            ));
        }

        if !has("authorization")
            && let Ok(username) = percent_decode_str(url.username()).decode_utf8()
        {
            let password = url
                .password()
                .and_then(|value| percent_decode_str(value).decode_utf8().ok());

            if !username.is_empty() || password.is_some() {
                generated.push((
                    "Authorization".into(),
                    crate::auth::basic(&username, password.as_deref().unwrap_or_default()),
                ));
            }
        }
    }

    if !has("user-agent") {
        generated.push(("User-Agent".into(), USER_AGENT.into()));
    }

    if !has("accept") {
        generated.push(("Accept".into(), "*/*".into()));
    }

    // Byte ranges apply to the selected representation. Do not opt range
    // requests into compression unless the caller explicitly asks for it.
    if !has("accept-encoding") && !has("range") {
        generated.push((
            "Accept-Encoding".into(),
            crate::response_encoding::ACCEPTED_CODINGS.into(),
        ));
    }

    if !has("content-length")
        && !has("transfer-encoding")
        && (body_bytes > 0 || matches!(method, Method::Post | Method::Put | Method::Patch))
    {
        generated.push(("Content-Length".into(), body_bytes.to_string()));
    }

    generated
}
