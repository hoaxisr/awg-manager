//! The rule lists as shoes keeps and reports them.
//!
//! A list that cannot be downloaded is named in the line `rule bootstrap
//! <name>: <error>`, by the name the module wrote for it (B48). The files of
//! the cache are another matter: shoes names them by the BLAKE3 of the source,
//! as `content_identity` of its `src/rule_set/mod.rs` computes it, whatever
//! name the source has, and [`identity`] repeats that for the cleanup (B56).

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;

use crate::data::{ListFormat, RuleSetModel};

/// The name of the list and the error, from a line of shoes. What shoes calls
/// an unnamed source, a path or a shortened URL, is not a name.
pub fn bootstrap_failure(line: &str) -> Option<(&str, &str)> {
    let (_, rest) = line.split_once("rule bootstrap ")?;
    let (name, error) = rest.split_once(": ")?;
    let named = (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    named.then_some((name, error))
}

/// The name of the cache file of the list, without `.rules`.
pub fn identity(set: &RuleSetModel) -> String {
    let format = match set.format {
        ListFormat::Srs => "srs",
        ListFormat::Json => "singbox_json",
    };
    // (url, format, behavior, code, attributes)
    let source = serde_json::json!([set.url, format, null, null, []]).to_string();
    blake3::hash(source.as_bytes()).to_hex().to_string()
}

/// Removes from `dir` what shoes kept for lists that are not in `sets`: shoes
/// itself never deletes (B56). Its files are `<identity>.rules` and, beside
/// each, its own sidecars under longer names.
pub fn prune(dir: &Path, sets: &[RuleSetModel]) -> io::Result<()> {
    let kept: BTreeSet<String> = sets.iter().map(identity).collect();
    remove_files(dir, |hash| !kept.contains(hash))
}

/// Removes the files of these lists.
pub fn remove(dir: &Path, sets: &[RuleSetModel]) -> io::Result<()> {
    let gone: BTreeSet<String> = sets.iter().map(identity).collect();
    remove_files(dir, |hash| gone.contains(hash))
}

/// Removes the files of shoes whose list `gone` names; a missing directory has
/// none.
fn remove_files(dir: &Path, gone: impl Fn(&str) -> bool) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some((hash, rest)) = name.to_str().and_then(|n| n.split_at_checked(64)) else {
            continue;
        };
        let ours = rest.starts_with(".rules") && hash.bytes().all(|b| b.is_ascii_hexdigit());
        if ours && gone(hash) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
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

    // B48: the lines of shoes (`src/rule_updater/bootstrap.rs`) at a start
    // and at a rejected reload.
    #[test]
    fn b48_the_line_names_the_list() {
        for line in [
            "I shoes: shoes: Could not validate config files [\"/r/shoes.yaml\"]: rule bootstrap ads.v4_x-1: HTTP 404: x",
            "I shoes: Reload rejected; current servers retained: rule bootstrap ads.v4_x-1: HTTP 404: x",
        ] {
            assert_eq!(
                bootstrap_failure(line),
                Some(("ads.v4_x-1", "HTTP 404: x")),
                "{line}"
            );
        }
        let long = format!("I shoes: rule bootstrap {}: x", "a".repeat(65));
        for line in [
            "I shoes: Bootstrapping remote rules ads",
            "I shoes: rule bootstrap https://h.example/...#0123abcd: x",
            "I shoes: rule bootstrap /var/lists/a.srs: x",
            "I shoes: Servers ready",
            &long,
        ] {
            assert_eq!(bootstrap_failure(line), None, "{line}");
        }
    }

    // B56: the names of the cache files, as shoes `d6d54d69` printed them for
    // these two lists.
    #[test]
    fn b56_the_file_names_are_those_of_shoes() {
        for (url, format, name) in [
            (
                "http://127.0.0.1:8099/missing.json?token=s3cret",
                ListFormat::Json,
                "8e987c8d06366dabf3c13ff7d88f96d6454dae9bb7c05eb2e1b583f81b9b7380",
            ),
            (
                "http://127.0.0.1:8099/missing.srs?token=s3cret",
                ListFormat::Srs,
                "37ad40b35f0d5dce7bc664f93af3ffca8d2b6bf0309cb879fe563f6c2cecba48",
            ),
        ] {
            let set = RuleSetModel {
                tag: "a".to_owned(),
                url: url.to_owned(),
                format,
                update_interval: Some("1d".to_owned()),
                via: None,
            };
            assert_eq!(identity(&set), name, "{url}");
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
