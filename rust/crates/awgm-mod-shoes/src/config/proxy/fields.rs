//! One flow mapping of a client: `{type: tls, verify: false}`.

use super::*;

#[derive(Default)]
pub(super) struct Fields(Vec<String>);

impl Fields {
    pub(super) fn of(kind: &str) -> Self {
        Self::default().plain("type", kind)
    }

    /// A value of the module's own: a number, a word, another mapping.
    pub(super) fn plain(mut self, field: &str, value: impl std::fmt::Display) -> Self {
        self.0.push(format!("{field}: {value}"));
        self
    }

    /// Any text; it stays one value whatever is in it.
    pub(super) fn text(self, field: &str, value: &str) -> Self {
        self.plain(field, quoted(value))
    }

    /// Text there may be none of: shoes takes an empty one for a value.
    pub(super) fn maybe(self, field: &str, value: Option<&str>) -> Self {
        match value.filter(|value| !value.is_empty()) {
            Some(value) => self.text(field, value),
            None => self,
        }
    }

    pub(super) fn secret(self, field: &str, value: Option<&Secret>) -> Self {
        self.maybe(field, value.map(Secret::expose))
    }

    pub(super) fn list(self, field: &str, values: &[String]) -> Self {
        if values.is_empty() { self } else { self.plain(field, list(values)) }
    }

    /// `true` where shoes takes `false` without the field.
    pub(super) fn on(self, field: &str, on: bool) -> Self {
        if on { self.plain(field, true) } else { self }
    }

    /// Names and values of HTTP headers.
    pub(super) fn headers<'a>(self, field: &str, headers: impl Iterator<Item = (&'a str, &'a str)>) -> Self {
        // `?`: without it YAML takes no name over 1024 characters.
        let all: Vec<_> = headers.map(|(name, value)| format!("? {} : {}", quoted(name), quoted(value))).collect();
        if all.is_empty() { self } else { self.plain(field, format!("{{{}}}", all.join(", "))) }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn end(self) -> String {
        format!("{{{}}}", self.0.join(", "))
    }
}
