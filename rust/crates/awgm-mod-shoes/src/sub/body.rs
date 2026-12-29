//! The body, in mihomo's order: YAML with `proxies`, else share links, plain
//! or in base64.

use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::link::uri::{b64, scalar};
use crate::link::{LinkError, NodeSpec, name_of, parse, scheme_of};

use super::{clash, yaml};

/// A server as the subscription wrote it; this is what is kept.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Item {
    Link(String),
    /// One entry of Clash's `proxies`.
    Clash(Value),
}

impl Item {
    pub fn node(&self) -> Result<NodeSpec, LinkError> {
        match self {
            Self::Link(link) => parse(link),
            Self::Clash(entry) => clash::node(entry),
        }
    }
}

/// An item is a credential.
impl fmt::Debug for Item {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Link(_) => "Link(***)",
            Self::Clash(_) => "Clash(***)",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Unique within the body: a node is known by it.
    pub name: String,
    pub item: Item,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Body {
    pub entries: Vec<Entry>,
    /// Lines without a link; Clash entries without a name or with a taken one.
    pub skipped: usize,
    /// The numbers of those lines, from 1, in the list as it was decoded. None
    /// for Clash.
    pub skipped_lines: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyError {
    /// Something else: a page, a sing-box or Xray configuration.
    NotLinks,
    /// No server in it.
    Empty,
}

pub fn parse_body(raw: &[u8]) -> Result<Body, BodyError> {
    let text = std::str::from_utf8(raw).map_err(|_| BodyError::NotLinks)?;
    let text = text.trim_start_matches('\u{feff}');
    let body = match proxies(text) {
        Some(list) => clash_body(list),
        None => links(text)?,
    };
    if body.entries.is_empty() { Err(BodyError::Empty) } else { Ok(body) }
}

/// Clash's list, if the body is YAML with one.
fn proxies(text: &str) -> Option<Vec<Value>> {
    if !text.contains("proxies") {
        return None;
    }
    match yaml::load(text)? {
        Value::Object(mut root) => match root.remove("proxies")? {
            Value::Array(list) => Some(list),
            _ => Some(Vec::new()),
        },
        _ => None,
    }
}

/// A second entry of the same name is left out, as mihomo does.
fn clash_body(list: Vec<Value>) -> Body {
    let mut body = Body { entries: Vec::new(), skipped: 0, skipped_lines: Vec::new() };
    let mut seen = HashSet::new();
    for entry in list {
        let name = entry.as_object().map(|e| scalar(e, "name")).unwrap_or_default();
        if name.is_empty() || !seen.insert(name.clone()) {
            body.skipped += 1;
            continue;
        }
        body.entries.push(Entry { name, item: Item::Clash(entry) });
    }
    body
}

fn links(text: &str) -> Result<Body, BodyError> {
    let mut text = text.to_string();
    // Some panels encode twice. A plain list has `:`, which base64 has not.
    for _ in 0..2 {
        match b64(&text).and_then(|bytes| String::from_utf8(bytes).ok()) {
            Some(decoded) => text = decoded,
            None => break,
        }
    }
    let text = text.trim_start_matches('\u{feff}');
    if text.trim_start().starts_with(['<', '{', '[']) {
        return Err(BodyError::NotLinks);
    }
    let mut body = Body { entries: Vec::new(), skipped: 0, skipped_lines: Vec::new() };
    let mut taken = HashSet::new();
    let mut repeats = std::collections::HashMap::new();
    let text = text.replace("\r\n", "\n");
    for (number, line) in (1..).zip(text.split(['\n', '\r']).map(str::trim)) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let starts = link_starts(line);
        if starts.is_empty() {
            body.skipped += 1;
            body.skipped_lines.push(number);
        }
        // A link runs to the next one: names hold spaces.
        let ends = starts.iter().skip(1).copied().chain([line.len()]);
        for (start, end) in starts.iter().zip(ends) {
            let link = line[*start..end].trim_end_matches([' ', '\t', ',']);
            // A repeated name gets `-01`, `-02`, as mihomo writes them.
            let base = name_of(link);
            let mut name = base.clone();
            while !taken.insert(name.clone()) {
                let n: &mut usize = repeats.entry(base.clone()).or_default();
                *n += 1;
                name = format!("{base}-{n:02}");
            }
            body.entries.push(Entry { name, item: Item::Link(link.to_string()) });
        }
    }
    Ok(body)
}

/// Where a known `scheme://` stands at the start of a word.
fn link_starts(line: &str) -> Vec<usize> {
    let word = |(i, c): (usize, char)| c.is_whitespace().then_some(i + c.len_utf8());
    std::iter::once(0)
        .chain(line.char_indices().filter_map(word))
        .filter(|&i| scheme_of(&line[i..]).is_some())
        .collect()
}
