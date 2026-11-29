//! What a message can mention: saved requests, flows and collections, found
//! by typing `@` and part of a name.

use std::{ops::Range, path::PathBuf};

use gpui_kit::component::{ActiveTheme as _, Icon};
use gpui_kit::{App, SharedString, Styled as _};
use request_eagle_theme::protocol_icon;
use unicode_segmentation::UnicodeSegmentation as _;

/// A saved request, flow or collection named in a message.
#[derive(Clone, Debug, PartialEq)]
pub struct Mention {
    pub kind: MentionKind,
    pub name: SharedString,
    /// The file a request or flow is saved in, or a collection's folder.
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MentionKind {
    Request {
        /// Its HTTP method, or `gRPC` or `WS`.
        method: &'static str,
        /// Where it is sent, as written.
        url: String,
        collection: String,
        /// The folders between the collection and the request, outermost
        /// first.
        folders: Vec<String>,
    },
    Flow,
    Collection,
}

impl MentionKind {
    /// The icon representing this kind of mention, in its accent color where
    /// applicable.
    pub(crate) fn icon(&self, cx: &App) -> Icon {
        match self {
            Self::Request { method, .. } => match *method {
                "gRPC" | "WS" => protocol_icon(method, cx),
                _ => protocol_icon("HTTP", cx),
            },
            // In the color the sidebar shows flows in.
            Self::Flow => Icon::default()
                .path("icons/workflow.svg")
                .text_color(cx.theme().chart_4),
            Self::Collection => Icon::default().path("icons/package.svg"),
        }
    }
}

impl Mention {
    /// Where the menu says it is: a request's collection and folders, or
    /// what it is.
    pub(crate) fn location(&self) -> String {
        match &self.kind {
            MentionKind::Request {
                collection,
                folders,
                ..
            } => std::iter::once(collection.as_str())
                .chain(folders.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" › "),
            MentionKind::Flow => "Flow".to_owned(),
            MentionKind::Collection => "Collection".to_owned(),
        }
    }

    /// The name on one line, as the menu and the mention's chip show it. A
    /// name can have line or paragraph separators, which a chip cannot.
    pub(crate) fn label(&self) -> SharedString {
        let line_break = |character: char| {
            character.is_control() || matches!(character, '\u{2028}' | '\u{2029}')
        };
        if self.name.contains(line_break) {
            self.name.replace(line_break, " ").into()
        } else {
            self.name.clone()
        }
    }
}

/// The `@` before `cursor` and the word it starts, while that is a mention
/// being written: the `@` starts the text or follows a space, no space is
/// between it and the cursor, and it is not in one of `tokens`. The word
/// ends at a space or a token.
pub(crate) fn typed_mention(
    text: &str,
    cursor: usize,
    tokens: &[Range<usize>],
) -> Option<Range<usize>> {
    let before = text.get(..cursor)?;
    let start = before.rfind('@')?;

    let starts_word = before[..start]
        .chars()
        .next_back()
        .is_none_or(char::is_whitespace);
    let one_word = !before[start..].contains(char::is_whitespace);
    let in_token = tokens.iter().any(|token| token.contains(&start));
    if !starts_word || !one_word || in_token {
        return None;
    }

    // The word ends between characters as people see them: a space can
    // belong to the character before it, such as after U+0600.
    let word: usize = text[cursor..]
        .graphemes(true)
        .take_while(|grapheme| !grapheme.contains(char::is_whitespace))
        .map(str::len)
        .sum();
    let end = tokens
        .iter()
        .map(|token| token.start)
        .filter(|token_start| *token_start >= cursor)
        .fold(cursor + word, usize::min);

    Some(start..end)
}

/// The mentions that match `query`, by their index, best first: names that
/// start with it, then names with a word that starts with it, then names
/// that have it, spaces aside, then those whose method, URL, collection or
/// folder has it. Each group keeps the order of `mentions`. Case does not
/// matter, and an empty query matches all of them.
pub(crate) fn matching(mentions: &[Mention], query: &str) -> Vec<usize> {
    let query = strip_whitespace(&query.to_lowercase());

    let mut ranked: Vec<(usize, usize)> = mentions
        .iter()
        .enumerate()
        .filter_map(|(index, mention)| Some((rank(mention, &query)?, index)))
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);

    ranked.into_iter().map(|(_, index)| index).collect()
}

fn strip_whitespace(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

fn rank(mention: &Mention, query: &str) -> Option<usize> {
    let name = mention.name.to_lowercase();
    let compact = strip_whitespace(&name);

    if compact.starts_with(query) {
        Some(0)
    } else if name
        .split(|character: char| !character.is_alphanumeric())
        .any(|word| word.starts_with(query))
    {
        Some(1)
    } else if compact.contains(query) {
        Some(2)
    } else {
        let details = match &mention.kind {
            MentionKind::Request { method, url, .. } => {
                format!("{} {method} {url}", mention.location())
            }
            _ => mention.location(),
        };
        details.to_lowercase().contains(query).then_some(3)
    }
}
