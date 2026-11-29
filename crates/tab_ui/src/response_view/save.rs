use std::path::Path;

use gpui_kit::*;

use super::content::{Preview, ResponseContent};
use super::view::{ResponseState, ResponseView};

impl ResponseView {
    /// Ask where to save the body's bytes, as received after decompression.
    pub(super) fn save_body(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ResponseState::Received { content, .. } = &self.state else {
            return;
        };

        let body = content.body().to_vec();
        let file_name = content.file_name();
        let response = self.responses;

        self.save_task = Some(crate::ui::save_file(
            &file_name,
            "Could not save the response",
            window,
            cx,
            move || Ok(body),
            move |this, saved, cx| {
                // Report a save next to the response it saved, not a later one.
                if this.responses == response {
                    this.saved = Some(saved);
                    cx.notify();
                }
            },
        ));
    }
}

impl ResponseContent {
    /// A name for the saved body: the one the server suggests, else the last
    /// segment of the request's path, else a generic one. Each has an
    /// extension for the body's kind when it lacks one.
    pub(super) fn file_name(&self) -> String {
        let name = self
            .http()
            .headers
            .get("content-disposition")
            .and_then(|value| value.to_str().ok())
            .and_then(disposition_file_name)
            .or_else(|| self.url_name.clone())
            .unwrap_or_else(|| "response".to_owned());

        if Path::new(&name).extension().is_some() {
            name
        } else {
            format!("{name}.{}", self.extension())
        }
    }

    fn extension(&self) -> &'static str {
        match &self.preview {
            Some(Preview::Image(image)) => image.format.extension(),
            Some(Preview::Pdf(_)) => "pdf",
            _ if self.binary => "bin",
            _ => match self.language {
                "json" => "json",
                "html" => "html",
                "xml" => "xml",
                "javascript" => "js",
                "css" => "css",
                "yaml" => "yaml",
                _ => "txt",
            },
        }
    }
}

/// The last segment of a URL's path, when it can name a file. Segments with
/// unresolved variables cannot.
pub(super) fn url_file_name(url: &str) -> Option<String> {
    let url = url.split(['?', '#']).next()?;
    let path = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/').map_or("", |(_, path)| path),
        None => url,
    };
    let segment = path.rsplit('/').next()?;

    if segment.contains("{{") {
        return None;
    }

    file_name(&percent_decode(segment))
}

/// The file name in a Content-Disposition header, preferring the encoded
/// `filename*` form.
fn disposition_file_name(value: &str) -> Option<String> {
    let parameters = disposition_parameters(value);
    let find = |key: &str| {
        parameters
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    };
    let encoded = find("filename*").and_then(|value| {
        // charset'language'percent-encoded name
        let (charset, rest) = value.split_once('\'')?;
        let (_, name) = rest.split_once('\'')?;
        charset
            .eq_ignore_ascii_case("utf-8")
            .then(|| percent_decode(name))
    });

    encoded
        .as_deref()
        .or_else(|| find("filename"))
        .and_then(file_name)
}

/// A header's `name=value` parameters, with quoted values unquoted. Quoted
/// values may contain semicolons and backslash-escaped characters.
fn disposition_parameters(value: &str) -> Vec<(String, String)> {
    let mut parameters = vec![String::new()];
    let (mut quoted, mut escaped) = (false, false);

    for character in value.chars() {
        match character {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => {
                parameters.push(String::new());
                continue;
            }
            _ => {}
        }
        parameters.last_mut().unwrap().push(character);
    }

    parameters
        .iter()
        .filter_map(|parameter| parameter.split_once('='))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), unquote(value.trim())))
        .collect()
}

fn unquote(value: &str) -> String {
    let Some(quoted) = value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
    else {
        return value.to_owned();
    };

    let mut text = String::with_capacity(quoted.len());
    let mut escaped = false;
    for character in quoted.chars() {
        if character == '\\' && !escaped {
            escaped = true;
        } else {
            escaped = false;
            text.push(character);
        }
    }

    text
}

/// The final component of a suggested name, without control characters.
fn file_name(name: &str) -> Option<String> {
    let name: String = name
        .rsplit(['/', '\\'])
        .next()?
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    let name = name.trim();

    (!name.is_empty() && name != "." && name != "..").then(|| name.to_owned())
}

fn percent_decode(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();

    while let Some((&byte, tail)) = rest.split_first() {
        let decoded = (byte == b'%')
            .then(|| tail.get(..2))
            .flatten()
            .and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());

        match decoded {
            Some(decoded) => {
                bytes.push(decoded);
                rest = &tail[2..];
            }
            None => {
                bytes.push(byte);
                rest = tail;
            }
        }
    }

    String::from_utf8_lossy(&bytes).into_owned()
}
