//! Checking and quoting the single values that go into the file.

use std::fmt::Write as _;
use std::net::IpAddr;
use std::path::Path;

use super::*;

/// A kernel interface name: 1 to 15 bytes (`IFNAMSIZ` less the NUL).
pub(super) fn interface(value: &str) -> Result<&str, ConfigError> {
    let valid = (1..=15).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if valid {
        Ok(value)
    } else {
        Err(ConfigError::InvalidInterface {
            value: value.to_owned(),
        })
    }
}

pub(super) fn absolute(path: &Path) -> Result<&str, ConfigError> {
    path.to_str()
        .filter(|_| path.is_absolute())
        .ok_or_else(|| ConfigError::InvalidPath {
            path: path.to_path_buf(),
        })
}

/// Lowercases a domain name and drops one root dot; `None` when it is not a
/// name shoes accepts (ASCII labels of 1 to 63 bytes, 253 in total).
pub(super) fn domain(value: &str) -> Option<String> {
    let name = value
        .strip_suffix('.')
        .unwrap_or(value)
        .to_ascii_lowercase();
    let valid = (1..=253).contains(&name.len())
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        });
    valid.then_some(name)
}

/// Normalizes an address or a CIDR to `address/prefix`. `None` also for an
/// IPv4-mapped IPv6 address: shoes compares those as IPv4 and refuses the
/// mapped spelling.
pub(super) fn cidr(value: &str) -> Option<String> {
    let (address, prefix) = match value.split_once('/') {
        Some((address, prefix)) => (address, Some(prefix)),
        None => (value, None),
    };
    let address: IpAddr = address.parse().ok()?;
    if address.to_canonical() != address {
        return None;
    }
    let width = if address.is_ipv4() { 32 } else { 128 };
    let prefix = match prefix {
        Some(prefix) if prefix.bytes().all(|byte| byte.is_ascii_digit()) => prefix
            .parse::<u8>()
            .ok()
            .filter(|prefix| *prefix <= width)?,
        Some(_) => return None,
        None => width,
    };
    Some(format!("{address}/{prefix}"))
}

/// `["a", "b"]`.
pub(super) fn list(values: &[String]) -> String {
    let values: Vec<String> = values.iter().map(|value| quoted(value)).collect();
    format!("[{}]", values.join(", "))
}

/// What YAML takes for a line break or does not take at all: one of these as it
/// is, and shoes refuses the whole file.
fn unprintable(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}')
}

/// A YAML double-quoted scalar.
pub(super) fn quoted(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if unprintable(c) => write!(out, "\\u{:04x}", c as u32).expect("String"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
