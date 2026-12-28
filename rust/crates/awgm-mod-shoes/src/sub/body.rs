//! The body: a list of share links, plain or in base64.

use std::fmt;

use crate::link::{b64, scheme_of};

#[derive(Clone, PartialEq, Eq)]
pub struct Body {
    /// Links of a known scheme, as they came.
    pub links: Vec<String>,
    /// Lines that held none.
    pub skipped: usize,
}

/// The links are credentials.
impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Body {{ links: {}, skipped: {} }}", self.links.len(), self.skipped)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyError {
    /// Something else: a page, a Clash or sing-box configuration.
    NotLinks,
    /// No link of a known scheme.
    Empty,
}

pub fn parse_body(raw: &[u8]) -> Result<Body, BodyError> {
    let mut text = std::str::from_utf8(raw).map_err(|_| BodyError::NotLinks)?.to_string();
    // Some panels encode twice. A plain list has `:`, which base64 has not.
    for _ in 0..2 {
        match b64(&text).and_then(|bytes| String::from_utf8(bytes).ok()) {
            Some(decoded) => text = decoded,
            None => break,
        }
    }
    let text = text.trim_start_matches('\u{feff}').trim_start();
    if text.starts_with(['<', '{', '[']) || text.lines().any(|l| l.starts_with("proxies:")) {
        return Err(BodyError::NotLinks);
    }
    let mut body = Body { links: Vec::new(), skipped: 0 };
    for line in text.split(['\n', '\r']).map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let starts = link_starts(line);
        if starts.is_empty() {
            body.skipped += 1;
        }
        // A link runs to the next one: names hold spaces.
        let ends = starts.iter().skip(1).copied().chain([line.len()]);
        for (start, end) in starts.iter().zip(ends) {
            body.links.push(line[*start..end].trim_end_matches([' ', '\t', ',']).to_string());
        }
    }
    if body.links.is_empty() { Err(BodyError::Empty) } else { Ok(body) }
}

/// Where a known `scheme://` stands at the start of a word.
fn link_starts(line: &str) -> Vec<usize> {
    let word = |(i, c): (usize, char)| c.is_whitespace().then_some(i + c.len_utf8());
    std::iter::once(0)
        .chain(line.char_indices().filter_map(word))
        .filter(|&i| scheme_of(&line[i..]).is_some())
        .collect()
}
