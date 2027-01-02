//! The rule lists as shoes keeps and reports them.
//!
//! A list that cannot be downloaded is named in the line `rule bootstrap
//! <name>: <error>`, by the name the module wrote for it (B48). The files of
//! the cache are another matter: shoes names them by the BLAKE3 of the source,
//! as `content_identity` of its `src/rule_set/mod.rs` computes it, whatever
//! name the source has, and [`identity`] repeats that for the cleanup (B56).

use std::collections::BTreeSet;
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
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

/// The name of the list and the error, from the line of shoes that says it
/// could not keep a downloaded list on disk (`src/rule_updater/mod.rs`).
pub fn cache_failure(line: &str) -> Option<(&str, &str)> {
    let (_, rest) = line.split_once("Remote rule cache not saved for ")?;
    let (name, error) = rest.split_once(": ")?;
    let error = error.split("; validated rules").next().unwrap_or(error);
    Some((name, error))
}

/// Whether the error of [`bootstrap_failure`] is a route that refuses the way
/// to the server or leads back into shoes (`src/loop_guard.rs`).
pub fn route_refused(error: &str) -> bool {
    error.contains("the route to ")
        && (error.contains(" is refused") || error.contains("leads into shoes' own TUN"))
}

/// Free space a cache needs beside its largest copy, which a refresh writes a
/// second time.
const CACHE_RESERVE: u64 = 16 << 20;

/// Why lists cannot be kept in `dir` now: too little free space. An error of
/// the reading is not one, shoes says its own.
pub fn shortage(dir: &Path) -> Option<String> {
    let largest = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok()?.metadata().ok())
        .map(|m| m.len())
        .max()
        .unwrap_or(0);
    let needed = CACHE_RESERVE.saturating_add(largest);
    let there = dir.ancestors().find(|p| p.is_dir())?;
    let free = free_space(there)?;
    (free < needed).then(|| {
        format!(
            "not enough free space for the copies of the rule lists: {} MiB free, {} MiB needed. \
             The lists are not kept on disk, and copies that are there are not read: until there \
             is room, a start needs the network",
            free >> 20,
            needed >> 20
        )
    })
}

fn free_space(dir: &Path) -> Option<u64> {
    let path = CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: the path is a C string, and statvfs writes the structure it is
    // given, of which a zeroed one is valid.
    let (rc, stat) = unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(path.as_ptr(), &mut stat), stat)
    };
    // The fields are narrower on 32-bit routers.
    #[allow(clippy::unnecessary_cast)]
    (rc == 0).then(|| (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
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

/// Removes all that shoes keeps in `dir`, and `dir` when that leaves it empty.
/// Never more: the model may have named a directory inside it.
pub fn clear(dir: &Path) -> io::Result<()> {
    remove_files(dir, |_| true)?;
    let gone = fs::remove_file(dir.join("owner.lock")).or_else(|e| match e.kind() {
        io::ErrorKind::NotFound => Ok(()),
        _ => Err(e),
    });
    gone?;
    fs::remove_dir(dir).or_else(|e| match e.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty => Ok(()),
        _ => Err(e),
    })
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
        Some((_, rest)) => {
            let path = rest.find('/').map_or("", |at| &rest[at..]);
            format!("{}{path}", shown_origin(url))
        }
        None => url.to_owned(),
    }
}

/// The scheme and the server alone: the path of a DoH server can be personal.
pub fn shown_origin(url: &str) -> String {
    let (scheme, rest) = url.split_at(url.find("://").map_or(0, |at| at + 3));
    let host = rest.split('/').next().unwrap_or_default();
    let host = host.rsplit('@').next().unwrap_or_default();
    let host = host.split(['?', '#']).next().unwrap_or_default();
    format!("{scheme}{host}")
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
                title: None,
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
