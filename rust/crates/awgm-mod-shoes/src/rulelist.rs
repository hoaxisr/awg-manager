//! Telling which rule list shoes could not download (B48, Q18).
//!
//! shoes prints `rule bootstrap <name>: <error>`, where `<name>` ends in the
//! BLAKE3 of the source as `content_identity` of its `src/rule_set/mod.rs`
//! computes it.

use crate::data::{ListFormat, RuleSetModel};

/// The line as the module keeps it: the hash of the list and the error.
pub fn bootstrap_failure(line: &str) -> Option<(&str, &str)> {
    let (_, rest) = line.split_once("rule bootstrap ")?;
    let (name, error) = rest.split_once(".rules: ")?;
    let hash = name.get(name.len().checked_sub(64)?..)?;
    hash.bytes()
        .all(|b| b.is_ascii_hexdigit())
        .then_some((hash, error))
}

/// shoes' name of the list, without `.rules`.
pub fn identity(set: &RuleSetModel) -> String {
    let format = match set.format {
        ListFormat::Srs => "srs",
        ListFormat::Json => "singbox_json",
    };
    // (url, format, behavior, code, attributes)
    let source = serde_json::json!([set.url, format, null, null, []]).to_string();
    blake3::hash(source.as_bytes()).to_hex().to_string()
}

/// The URL without the parts that can hold a token.
pub fn shown_url(url: &str) -> String {
    let url = url.split(['?', '#']).next().unwrap_or_default();
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            let host = host.rsplit('@').next().unwrap_or_default();
            format!("{scheme}://{host}{path}")
        }
        None => url.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // B48: the line of shoes (`src/rule_updater/bootstrap.rs`), with and without
    // a cache directory.
    #[test]
    fn b48_the_line_names_the_list() {
        let hash = "0123456789abcdef".repeat(4);
        for name in [format!("remote:{hash}"), format!("/var/cache/{hash}")] {
            let line = format!("I shoes: Error: rule bootstrap {name}.rules: HTTP 404: x");
            assert_eq!(
                bootstrap_failure(&line),
                Some((hash.as_str(), "HTTP 404: x")),
                "{name}"
            );
        }
        for line in [
            "I shoes: Bootstrapping remote rules remote:ab.rules",
            "I shoes: rule bootstrap short.rules: x",
            "I shoes: Servers ready",
        ] {
            assert_eq!(bootstrap_failure(line), None, "{line}");
        }
    }

    // B48: what of a URL may be shown.
    #[test]
    fn b48_the_shown_url_has_no_token() {
        assert_eq!(
            shown_url("https://u:p@h.example:8/a/b.srs?t=1#f"),
            "https://h.example:8/a/b.srs"
        );
        assert_eq!(shown_url("https://h.example"), "https://h.example");
    }
}
