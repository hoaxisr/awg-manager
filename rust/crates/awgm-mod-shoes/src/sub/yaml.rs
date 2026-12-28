//! YAML into JSON values, event by event. The loader of `yaml-rust2` recurses
//! and copies every alias without bound, and this text comes from a stranger:
//! here both depth and size are capped. Scalars stay text, as written, but for
//! `true`, `false` and null.

use std::collections::HashMap;

use serde_json::{Map, Value};
use yaml_rust2::parser::{Event, Parser};
use yaml_rust2::scanner::TScalarStyle;

/// Levels of nesting a real configuration stays far under.
const MAX_DEPTH: usize = 32;
/// What the document may grow to, aliases expanded: bytes of text, and 32 a value.
const MAX_SIZE: usize = 32 << 20;

struct Open {
    /// None for a mapping.
    items: Option<Vec<Value>>,
    map: Map<String, Value>,
    key: Option<String>,
    anchor: usize,
    size: usize,
}

/// The first document; None if it is not YAML or is past a cap.
pub(super) fn load(text: &str) -> Option<Value> {
    let mut parser = Parser::new_from_str(text);
    let mut stack: Vec<Open> = Vec::new();
    let mut anchors: HashMap<usize, (Value, usize)> = HashMap::new();
    let mut total = 0usize;
    loop {
        let (event, _) = parser.next_token().ok()?;
        let (value, anchor, size) = match event {
            Event::StreamStart | Event::DocumentStart | Event::Nothing => continue,
            Event::Scalar(text, style, anchor, _) => {
                let size = 32 + text.len();
                total += size;
                let value = match (style, text.as_str()) {
                    (TScalarStyle::Plain, "" | "~" | "null" | "Null" | "NULL") => Value::Null,
                    (TScalarStyle::Plain, "true" | "True" | "TRUE") => Value::Bool(true),
                    (TScalarStyle::Plain, "false" | "False" | "FALSE") => Value::Bool(false),
                    _ => Value::String(text),
                };
                (value, anchor, size)
            }
            Event::Alias(id) => {
                let (value, size) = anchors.get(&id)?;
                total += size;
                if total > MAX_SIZE {
                    return None;
                }
                (value.clone(), 0, *size)
            }
            Event::SequenceStart(anchor, _) | Event::MappingStart(anchor, _) => {
                if stack.len() == MAX_DEPTH {
                    return None;
                }
                let items = matches!(event, Event::SequenceStart(..)).then(Vec::new);
                total += 32;
                stack.push(Open { items, map: Map::new(), key: None, anchor, size: 32 });
                continue;
            }
            Event::SequenceEnd | Event::MappingEnd => {
                let open = stack.pop()?;
                let value = open.items.map_or_else(|| Value::Object(merged(open.map)), Value::Array);
                (value, open.anchor, open.size)
            }
            Event::DocumentEnd | Event::StreamEnd => return None,
        };
        if total > MAX_SIZE {
            return None;
        }
        if anchor > 0 {
            total += size;
            anchors.insert(anchor, (value.clone(), size));
        }
        let Some(open) = stack.last_mut() else {
            return Some(value);
        };
        open.size += size;
        match (&mut open.items, open.key.take()) {
            (Some(items), _) => items.push(value),
            (None, Some(key)) => {
                open.map.insert(key, value);
            }
            // A key that is no text is of no use here.
            (None, None) => open.key = Some(value.as_str().map(str::to_string).unwrap_or_default()),
        }
    }
}

/// `<<: *defaults`: what the mapping does not say itself.
fn merged(mut map: Map<String, Value>) -> Map<String, Value> {
    let sources = match map.remove("<<") {
        Some(Value::Array(list)) => list,
        Some(one) => vec![one],
        None => return map,
    };
    for source in sources {
        if let Value::Object(source) = source {
            for (key, value) in source {
                map.entry(key).or_insert(value);
            }
        }
    }
    map
}
