//! The Mustache subset Template blocks fill: `{{name}}`, dotted names,
//! `{{.}}`, sections, inverted sections and comments. Values are not
//! HTML-escaped, and objects and lists render as JSON.

use serde_json::Value;

enum Node<'a> {
    Text(&'a str),
    Value(&'a str),
    Section {
        name: &'a str,
        inverted: bool,
        children: Vec<Node<'a>>,
    },
}

pub(crate) fn render(template: &str, data: &Value) -> Result<String, String> {
    let (nodes, rest) = parse(template, None)?;
    debug_assert!(rest.is_empty());

    let mut output = String::new();
    let mut stack = vec![data];
    render_nodes(&nodes, &mut stack, &mut output);

    Ok(output)
}

/// Parse until the end of the template, or the closing tag of `section`.
/// Returns the nodes and what follows the closing tag.
fn parse<'a>(
    mut source: &'a str,
    section: Option<&str>,
) -> Result<(Vec<Node<'a>>, &'a str), String> {
    let mut nodes = Vec::new();

    while let Some(start) = source.find("{{") {
        if start > 0 {
            nodes.push(Node::Text(&source[..start]));
        }

        if let Some(rest) = source[start..].strip_prefix("{{{") {
            let (tag, after) = rest
                .split_once("}}}")
                .ok_or("A {{{ tag is not closed with }}}")?;
            source = after;
            nodes.push(Node::Value(tag.trim()));
            continue;
        }

        let (tag, after) = source[start + 2..]
            .split_once("}}")
            .ok_or("A {{ tag is not closed with }}")?;
        source = after;

        let tag = tag.trim();
        if let Some(name) = tag.strip_prefix('/') {
            let name = name.trim();
            return match section {
                Some(open) if open == name => Ok((nodes, source)),
                Some(open) => Err(format!(
                    "Section {{{{#{open}}}}} is closed by {{{{/{name}}}}}"
                )),
                None => Err(format!("{{{{/{name}}}}} closes no section")),
            };
        } else if let Some(rest) = tag.strip_prefix(['#', '^']) {
            let name = rest.trim();
            let (children, after) = parse(source, Some(name))?;
            source = after;
            nodes.push(Node::Section {
                name,
                inverted: tag.starts_with('^'),
                children,
            });
        } else if !tag.starts_with('!') {
            nodes.push(Node::Value(tag.strip_prefix('&').unwrap_or(tag).trim()));
        }
    }

    if let Some(open) = section {
        return Err(format!("Section {{{{#{open}}}}} is not closed"));
    }
    if !source.is_empty() {
        nodes.push(Node::Text(source));
    }

    Ok((nodes, ""))
}

fn render_nodes(nodes: &[Node<'_>], stack: &mut Vec<&Value>, output: &mut String) {
    for node in nodes {
        match node {
            Node::Text(text) => output.push_str(text),
            Node::Value(name) => {
                if let Some(value) = lookup(stack, name) {
                    push_value(value, output);
                }
            }
            Node::Section {
                name,
                inverted,
                children,
            } => {
                let value = lookup(stack, name);
                let truthy = value.is_some_and(|value| match value {
                    Value::Null | Value::Bool(false) => false,
                    Value::Array(items) => !items.is_empty(),
                    Value::String(text) => !text.is_empty(),
                    _ => true,
                });

                if *inverted {
                    if !truthy {
                        render_nodes(children, stack, output);
                    }
                    continue;
                }

                let items = match value {
                    Some(Value::Array(items)) => items.as_slice(),
                    Some(value) if truthy => std::slice::from_ref(value),
                    _ => &[],
                };
                for item in items {
                    stack.push(item);
                    render_nodes(children, stack, output);
                    stack.pop();
                }
            }
        }
    }
}

/// A dotted name's first part is looked up from the innermost context out.
fn lookup<'a>(stack: &[&'a Value], name: &str) -> Option<&'a Value> {
    if name == "." {
        return stack.last().copied();
    }

    let mut parts = name.split('.');
    let first = parts.next()?;
    let value = stack
        .iter()
        .rev()
        .find_map(|context| child(context, first))?;

    parts.try_fold(value, child)
}

fn child<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(object) => object.get(key),
        Value::Array(items) => items.get(key.parse::<usize>().ok()?),
        _ => None,
    }
}

fn push_value(value: &Value, output: &mut String) {
    match value {
        Value::Null => {}
        Value::String(text) => output.push_str(text),
        value => output.push_str(&value.to_string()),
    }
}
