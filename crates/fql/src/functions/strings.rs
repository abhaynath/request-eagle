use base64::{Engine as _, engine::general_purpose::STANDARD};
use indexmap::IndexMap;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use regex::Regex;

use super::registry::{Args, builtins, stringify};
use crate::error::{Error, Result};
use crate::value::{Frame, Value};

builtins! {
    "string" "(arg[, prettify])" [ctx "x", "b?"] => string,
        "Casts a value to a string; other values become JSON";
    "length" "(str)" [ctx] => |a| Ok(a.string(0)?.map_or(Value::Undefined, |s| Value::Number(s.chars().count() as f64))),
        "The number of characters in a string";
    "substring" "(str, start[, length])" [ctx "s", "n", "n?"] => substring,
        "Characters from start, which counts from the end when negative";
    "substringBefore" "(str, chars)" [ctx "s", "s"] => |a| substring_split(a, true),
        "The part before the first occurrence of chars";
    "substringAfter" "(str, chars)" [ctx "s", "s"] => |a| substring_split(a, false),
        "The part after the first occurrence of chars";
    "uppercase" "(str)" [ctx] => |a| map_string(a, str::to_uppercase), "The string in upper case";
    "lowercase" "(str)" [ctx] => |a| map_string(a, str::to_lowercase), "The string in lower case";
    "trim" "(str)" [ctx] => |a| map_string(a, |s| {
        s.split([' ', '\t', '\n', '\r']).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ")
    }), "Removes surrounding whitespace and collapses the rest to single spaces";
    "pad" "(str, width[, char])" [ctx "s", "n", "s?"] => pad,
        "Pads to width on the right, or on the left when width is negative";
    "contains" "(str, pattern)" [ctx "s", "sf"] => contains,
        "Whether the string contains the text or matches the regular expression";
    "split" "(str, separator[, limit])" [ctx "s", "sf", "n?"] => split,
        "Splits a string by text or a regular expression";
    "join" "(array[, separator])" [1..=2] => join, "Joins an array of strings";
    "match" "(str, pattern[, limit])" [ctx "s", "sf", "n?"] => match_,
        "Matches of a regular expression, with their index and groups";
    "replace" "(str, pattern, replacement[, limit])" [ctx "s", "sf", "sf", "n?"] => replace,
        "Replaces text or regular expression matches; $1 refers to a group";
    "eval" "(expr[, context])" [1..=2] => eval, "Evaluates an expression written in a string";
    "base64encode" "(str)" [ctx] => |a| map_string(a, |s| STANDARD.encode(s)),
        "Encodes UTF-8 text as Base64";
    "base64decode" "(str)" [ctx] => base64_decode, "Decodes Base64 to UTF-8 text";
    "encodeUrlComponent" "(str)" [ctx] => |a| map_string(a, |s| utf8_percent_encode(s, COMPONENT).to_string()),
        "Percent-encodes a URL component";
    "encodeUrl" "(str)" [ctx] => |a| map_string(a, |s| utf8_percent_encode(s, URL).to_string()),
        "Percent-encodes a URL, keeping its reserved characters";
    "decodeUrlComponent" "(str)" [ctx] => |a| decode_url(a, false),
        "Decodes a percent-encoded URL component";
    "decodeUrl" "(str)" [ctx] => |a| decode_url(a, true), "Decodes a percent-encoded URL";
}

fn map_string<'a>(
    args: &Args<'a, '_>,
    transform: impl FnOnce(&str) -> String,
) -> Result<Value<'a>> {
    Ok(args
        .string(0)?
        .map_or(Value::Undefined, |text| Value::string(transform(text))))
}

fn string<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let value = args.get(0);
    if value.is_undefined() {
        return Ok(Value::Undefined);
    }
    let pretty = args.boolean(1)?.unwrap_or(false);
    stringify(&value, pretty).map(Value::string)
}

fn substring<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(text) = args.string(0)? else {
        return Ok(Value::Undefined);
    };
    let start = args.number(1)?.ok_or_else(|| args.mismatch(1))?;
    let length = args.number(2)?;
    let chars: Vec<char> = text.chars().collect();
    let count = chars.len() as i64;

    // As JavaScript's slice, which counts negative positions from the end.
    let clamp = |position: f64| -> usize {
        let position = position.trunc() as i64;
        let position = if position < 0 {
            count + position
        } else {
            position
        };
        position.clamp(0, count) as usize
    };

    let start_number = if count as f64 + start < 0. { 0. } else { start };
    let (from, to) = match length {
        Some(length) if length <= 0. => return Ok(Value::string("")),
        Some(length) => {
            let end = if start_number >= 0. {
                start_number + length
            } else {
                count as f64 + start_number + length
            };
            (clamp(start_number), clamp(end))
        }
        None => (clamp(start_number), count as usize),
    };

    Ok(Value::string(
        chars
            .get(from..to.max(from))
            .unwrap_or_default()
            .iter()
            .collect::<String>(),
    ))
}

fn substring_split<'a>(args: &Args<'a, '_>, before: bool) -> Result<Value<'a>> {
    let Some(text) = args.string(0)? else {
        return Ok(Value::Undefined);
    };
    let chars = args.string(1)?.ok_or_else(|| args.mismatch(1))?;
    let part = match text.split_once(chars) {
        Some((head, tail)) => {
            if before {
                head
            } else {
                tail
            }
        }
        None => text,
    };

    Ok(Value::string(part))
}

fn pad<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(text) = args.string(0)? else {
        return Ok(Value::Undefined);
    };
    let width = args.number(1)?.ok_or_else(|| args.mismatch(1))?;
    let padding = match args.string(2)? {
        Some("") | None => " ",
        Some(padding) => padding,
    };

    let length = text.chars().count() as i64;
    let missing = (width.abs().trunc() as i64 - length).max(0) as usize;
    let fill: String = padding.chars().cycle().take(missing).collect();

    Ok(Value::string(if width < 0. {
        format!("{fill}{text}")
    } else {
        format!("{text}{fill}")
    }))
}

/// A string or regular expression argument.
enum Pattern<'r> {
    Text(&'r str),
    Regex(&'r Regex),
}

fn pattern<'r>(args: &'r Args<'_, '_>, index: usize) -> Result<Pattern<'r>> {
    match args.values.get(index) {
        Some(Value::String(text)) => Ok(Pattern::Text(text.as_str())),
        Some(Value::Regex(regex)) => Ok(Pattern::Regex(regex)),
        _ => Err(args.mismatch(index)),
    }
}

fn contains<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(text) = args.string(0)? else {
        return Ok(Value::Undefined);
    };

    Ok(Value::Bool(match pattern(args, 1)? {
        Pattern::Text(token) => text.contains(token),
        Pattern::Regex(regex) => regex.is_match(text),
    }))
}

fn limit(args: &Args, index: usize, code: &'static str) -> Result<usize> {
    match args.number(index)? {
        Some(limit) if limit < 0. => Err(args.error(
            code,
            format!(
                "Third argument of {} function must evaluate to a positive number",
                args.name
            ),
        )),
        Some(limit) => Ok(limit as usize),
        None => Ok(usize::MAX),
    }
}

fn split<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(text) = args.string(0)? else {
        return Ok(Value::Undefined);
    };
    let limit = limit(args, 2, "D3020")?;

    let parts = match pattern(args, 1)? {
        Pattern::Text("") => text
            .chars()
            .take(limit)
            .map(|ch| Value::string(ch.to_string()))
            .collect(),
        Pattern::Text(separator) => text
            .split(separator)
            .take(limit)
            .map(Value::string)
            .collect(),
        Pattern::Regex(regex) => regex.split(text).take(limit).map(Value::string).collect(),
    };

    Ok(Value::array(parts))
}

fn join<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(items) = args.array(0) else {
        return Ok(Value::Undefined);
    };
    let separator = args.string(1)?.unwrap_or_default();

    let texts = items
        .iter()
        .map(|item| {
            item.as_str().ok_or_else(|| {
                args.error(
                    "T0412",
                    "Argument 1 of function \"join\" must be an array of strings",
                )
            })
        })
        .collect::<Result<Vec<_>>>()?;

    Ok(Value::string(texts.join(separator)))
}

/// A match object: the text, its character index and its groups.
fn match_object<'a>(text: &str, captures: &regex::Captures) -> Value<'a> {
    let whole = captures.get(0).expect("a match has its whole text");
    let groups = captures
        .iter()
        .skip(1)
        .map(|group| Value::string(group.map_or("", |group| group.as_str())))
        .collect();

    Value::object(IndexMap::from([
        ("match".to_owned(), Value::string(whole.as_str())),
        (
            "index".to_owned(),
            Value::Number(text[..whole.start()].chars().count() as f64),
        ),
        ("groups".to_owned(), Value::array(groups)),
    ]))
}

fn match_<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(text) = args.string(0)? else {
        return Ok(Value::Undefined);
    };
    let Pattern::Regex(regex) = pattern(args, 1)? else {
        return Err(args.mismatch(1));
    };
    let limit = limit(args, 2, "D3040")?;

    let matches = regex
        .captures_iter(text)
        .take(limit)
        .map(|captures| match_object(text, &captures))
        .collect();

    Ok(Value::sequence(matches))
}

/// When a regular expression is called like a function: its first match.
pub(crate) fn regex_match<'a>(
    regex: &Regex,
    argument: Option<&Value<'a>>,
    position: usize,
) -> Result<Value<'a>> {
    let Some(Value::String(text)) = argument else {
        return match argument {
            None | Some(Value::Undefined) => Ok(Value::Undefined),
            Some(_) => Err(Error::at(
                "T0410",
                position,
                "A regular expression matches strings",
            )),
        };
    };

    Ok(regex
        .captures(text.as_str())
        .map_or(Value::Undefined, |captures| {
            match_object(text.as_str(), &captures)
        }))
}

fn replace<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(text) = args.string(0)? else {
        return Ok(Value::Undefined);
    };
    let pattern = pattern(args, 1)?;
    let replacement = args.get(2);
    let limit = limit(args, 3, "D3011")?;

    match pattern {
        Pattern::Text("") => Err(args.error(
            "D3010",
            "Second argument of replace function cannot be an empty string",
        )),
        Pattern::Text(token) => {
            let Value::String(replacement) = &replacement else {
                return Err(args.mismatch(2));
            };
            Ok(Value::string(text.replacen(
                token,
                replacement.as_str(),
                limit,
            )))
        }
        Pattern::Regex(regex) => {
            let mut result = String::new();
            let mut last = 0;
            for captures in regex.captures_iter(text).take(limit) {
                let whole = captures.get(0).expect("a match has its whole text");
                if whole.as_str().is_empty() {
                    return Err(
                        args.error("D1004", "Regular expression matches zero length string")
                    );
                }
                result.push_str(&text[last..whole.start()]);
                match &replacement {
                    Value::String(template) => expand(template.as_str(), &captures, &mut result),
                    function if function.is_function() => {
                        match args.apply(function, vec![match_object(text, &captures)])? {
                            Value::String(text) => result.push_str(text.as_str()),
                            _ => {
                                return Err(args.error(
                                    "D3012",
                                    "Attempted to replace a matched string with a non-string value",
                                ));
                            }
                        }
                    }
                    _ => return Err(args.mismatch(2)),
                }
                last = whole.end();
            }
            result.push_str(&text[last..]);
            Ok(Value::string(result))
        }
    }
}

/// A replacement with `$0`… replaced by groups and `$$` by `$`. A number
/// with more digits than groups uses fewer digits.
fn expand(template: &str, captures: &regex::Captures, result: &mut String) {
    let mut chars = template.char_indices().peekable();

    while let Some((_, ch)) = chars.next() {
        if ch != '$' {
            result.push(ch);
            continue;
        }

        match chars.peek() {
            Some((_, '$')) => {
                chars.next();
                result.push('$');
            }
            Some((start, digit)) if digit.is_ascii_digit() => {
                let digits: String = template[*start..]
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect();
                // The longest prefix of the digits that names a group.
                let mut used = digits.len();
                while used > 1
                    && digits[..used]
                        .parse::<usize>()
                        .map_or(true, |group| group >= captures.len())
                {
                    used -= 1;
                }
                let group: usize = digits[..used].parse().unwrap_or(0);
                if group < captures.len() {
                    result.push_str(captures.get(group).map_or("", |group| group.as_str()));
                }
                for _ in 0..used {
                    chars.next();
                }
            }
            _ => result.push('$'),
        }
    }
}

fn eval<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(source) = args.string(0)? else {
        return Ok(Value::Undefined);
    };
    let expression = args.evaluation.parse(source).map_err(|error| {
        args.error(
            "D3120",
            format!(
                "Syntax error in expression passed to function eval: {}",
                error.message
            ),
        )
    })?;

    // The expression sees the variables where `$eval` is called.
    let input = match args.get(1) {
        Value::Undefined if args.len() < 2 => args.input.clone(),
        value => Value::context(value),
    };
    let scope = args.evaluation.scope().unwrap_or_else(Frame::root);
    args.evaluation
        .evaluate(expression, &input, &scope)
        .map_err(|error| {
            args.error(
                "D3121",
                format!(
                    "Dynamic error evaluating the expression passed to function eval: {}",
                    error.message
                ),
            )
        })
}

fn base64_decode<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(text) = args.string(0)? else {
        return Ok(Value::Undefined);
    };
    let bytes = STANDARD
        .decode(text.trim())
        .map_err(|_| args.error("D3137", "The argument of $base64decode is not Base64"))?;

    Ok(Value::string(String::from_utf8_lossy(&bytes).into_owned()))
}

/// What encodeURIComponent leaves as it is.
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// What encodeURI leaves as it is, which also keeps a URL's structure.
const URL: &AsciiSet = &COMPONENT
    .remove(b';')
    .remove(b',')
    .remove(b'/')
    .remove(b'?')
    .remove(b':')
    .remove(b'@')
    .remove(b'&')
    .remove(b'=')
    .remove(b'+')
    .remove(b'$')
    .remove(b'#');

fn decode_url<'a>(args: &Args<'a, '_>, keep_reserved: bool) -> Result<Value<'a>> {
    let Some(text) = args.string(0)? else {
        return Ok(Value::Undefined);
    };

    let input = if keep_reserved {
        // Escapes of reserved characters stay escaped, as decodeURI leaves them.
        let mut kept = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(index) = rest.find('%') {
            kept.push_str(&rest[..index]);
            let escape = rest.get(index..index + 3).unwrap_or(&rest[index..]);
            let reserved = u8::from_str_radix(escape.get(1..).unwrap_or_default(), 16)
                .ok()
                .is_some_and(|byte| b";/?:@&=+$,#".contains(&byte));
            if reserved {
                kept.push_str("%25");
                kept.push_str(&escape[1..]);
            } else {
                kept.push_str(escape);
            }
            rest = &rest[index + escape.len()..];
        }
        kept.push_str(rest);
        std::borrow::Cow::Owned(kept)
    } else {
        std::borrow::Cow::Borrowed(text)
    };

    percent_decode_str(&input)
        .decode_utf8()
        .map(|text| Value::string(text.into_owned()))
        .map_err(|_| args.error("D3140", format!("Malformed URL passed to ${}()", args.name)))
}
