//! What shoes checks when it loads its configuration. One node it rejects
//! fails the whole configuration, so a node is held to the same rules here.

use std::net::{IpAddr, Ipv6Addr};

use axum::http::HeaderName;
use axum::http::uri::{Authority, PathAndQuery};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Map, Value};

use crate::config::Secret;

use super::spec::*;

/// Far above any real path; the engine holds a request line under 4096.
const MAX_PATH: usize = 2048;
const MAX_HEADERS: usize = 24;
const MAX_HEADER_BYTES: usize = 8192;

/// Headers a transport writes itself.
pub(super) const FRAMING: &[&str] = &[
    "host", "keep-alive", "proxy-connection", "content-length", "transfer-encoding", "connection",
    "upgrade", "te", "trailer", "referer",
];

/// A DNS name as rustls takes one: letters, digits, `-` and `_`, the last label
/// not a number, or it would be an address.
pub(crate) fn dns_name(name: &str) -> bool {
    let label = |l: &str| {
        (1..=63).contains(&l.len())
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    let bare = name.strip_suffix('.').unwrap_or(name);
    let last = bare.rsplit('.').next().unwrap_or_default();
    let hex = last.strip_prefix("0x").or_else(|| last.strip_prefix("0X"));
    let number = last.bytes().all(|b| b.is_ascii_digit())
        || hex.is_some_and(|h| h.bytes().all(|b| b.is_ascii_hexdigit()));
    name.len() <= 253 && bare.split('.').all(label) && !number
}

pub(crate) fn server_name(name: &str) -> bool {
    name.parse::<IpAddr>().is_ok() || dns_name(name)
}

/// A `Host`, with or without a port.
pub(super) fn host(host: &str) -> Result<&str, BadLink> {
    let sound = host.parse::<Authority>().is_ok_and(|a| !a.host().is_empty());
    if sound && host.len() <= 260 && !host.contains('@') { Ok(host) } else { Err(BadLink::Host) }
}

/// A path is written into the request; shoes escapes only XHTTP's, up to the query.
pub(super) fn path(path: &str) -> Result<&str, BadLink> {
    let query = path.split_once('?').map_or("", |(_, q)| q);
    let sound = path.len() <= MAX_PATH && format!("/?{query}").parse::<PathAndQuery>().is_ok();
    if sound { Ok(path) } else { Err(BadLink::Path) }
}

/// `len` bytes in the one spelling shoes reads keys in.
pub(super) fn key(text: &str, len: usize) -> bool {
    URL_SAFE_NO_PAD.decode(text).is_ok_and(|k| k.len() == len)
}

/// The name of a header or a cookie.
pub(super) fn token(name: &str) -> bool {
    HeaderName::from_bytes(name.as_bytes()).is_ok()
}

/// `headers` of a transport: an object of texts.
pub(super) fn headers(map: Option<&Value>) -> Result<Vec<(String, Secret)>, BadLink> {
    let none = Map::new();
    let map = match map {
        None | Some(Value::Null) => &none,
        Some(Value::Object(map)) => map,
        Some(_) => return Err(BadLink::Header),
    };
    let mut out: Vec<(String, Secret)> = Vec::new();
    let mut bytes = 0;
    for (name, value) in map {
        let lower = name.to_ascii_lowercase();
        let taken = FRAMING.contains(&lower.as_str())
            || lower.starts_with("sec-websocket-")
            || out.iter().any(|(seen, _)| seen.eq_ignore_ascii_case(name));
        let value = value.as_str().filter(|v| {
            !v.chars().any(|c| c.is_control() && c != '\t') && *v == v.trim_matches([' ', '\t'])
        });
        let value = value.filter(|_| token(name) && !taken).ok_or(BadLink::Header)?;
        bytes += name.len() + value.len();
        if out.len() == MAX_HEADERS || bytes > MAX_HEADER_BYTES {
            return Err(BadLink::Header);
        }
        out.push((name.clone(), Secret::new(value)));
    }
    Ok(out)
}

/// What only the server's address decides: the `Host` of a transport without
/// one, and REALITY's name, which cannot be an address.
pub(super) fn settle(server: &str, proto: &mut Proto) -> Result<(), BadLink> {
    let layers = match proto {
        Proto::Vless(v) => &mut v.layers,
        Proto::Trojan(t) => &mut t.layers,
        Proto::Vmess(v) => &mut v.layers,
        Proto::AnyTls(a) => &mut a.layers,
        Proto::Naive(n) => &mut n.layers,
        Proto::Shadowsocks(_) | Proto::Hysteria2(_) | Proto::Tuic(_) => return Ok(()),
    };
    if matches!(&layers.security, Security::Reality(r) if !dns_name(r.sni.as_deref().unwrap_or(server))) {
        return Err(BadLink::Sni);
    }
    if let Some(host @ None) = layers.transport.host_mut() {
        *host = Some(bracketed(server));
    }
    Ok(())
}

/// An address as a `Host` has it.
pub(crate) fn bracketed(server: &str) -> String {
    if server.parse::<Ipv6Addr>().is_ok() { format!("[{server}]") } else { server.to_string() }
}
