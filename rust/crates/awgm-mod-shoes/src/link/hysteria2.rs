//! `hysteria2://password@host:port?…#name`; the port may be a list to hop over.

use axum::http::HeaderValue;

use crate::config::Secret;

use super::spec::*;
use super::stream::quic_tls;
use super::uri::{Params, node, param, percent_decode, split_uri};

/// shoes unfolds the ranges into single ports, repeats too.
const MAX_PORTS: u64 = 65536;

pub(crate) fn parse(rest: &str) -> Result<NodeSpec, LinkError> {
    let (rest, mut ports) = split_ports(rest);
    let u = split_uri(&rest, 443)?;
    if let Some(extra) = param(&u.params, "mport").and_then(port_list) {
        if ports.is_empty() {
            ports.push(u.port.to_string());
        }
        ports.extend(extra);
    }
    let (proto, notes) = from_params(percent_decode(u.userinfo), ports, &u.params)?;
    node(&u.fragment, u.host, u.port, proto, notes)
}

/// `ports` are those to hop over, checked by [`port_list`].
pub(crate) fn from_params(password: String, ports: Vec<String>, params: &Params) -> Result<(Proto, Vec<Note>), LinkError> {
    // The password travels in a header.
    if password.is_empty() || HeaderValue::from_bytes(password.as_bytes()).is_err() {
        return Err(BadLink::Credential.into());
    }
    let count: u64 = ports.iter().filter_map(|item| range(item)).map(|(from, to)| u64::from(to - from) + 1).sum();
    if count > MAX_PORTS {
        return Err(BadLink::Port.into());
    }
    let hopping = (!ports.is_empty()).then(|| Hopping {
        ports: ports.join(","),
        interval: param(params, "hop").and_then(interval),
    });
    let obfs = match param(params, "obfs") {
        None | Some("none") => None,
        Some(kind) if kind.eq_ignore_ascii_case("salamander") => {
            // shoes takes no salamander password under 4 bytes.
            let password = param(params, "obfs-password").filter(|p| p.len() >= 4);
            Some(Secret::new(password.ok_or(BadLink::Credential)?))
        }
        Some(_) => return Err(Unsupported::Obfs.into()),
    };
    let mut notes = Vec::new();
    if ["upmbps", "downmbps"].iter().any(|k| param(params, k).is_some()) {
        notes.push(Note::Bandwidth);
    }
    let tls = quic_tls(params, &mut notes)?;
    let proto = Proto::Hysteria2(Hy2 { password: Secret::new(password), tls, obfs, hopping });
    Ok((proto, notes))
}

/// `443,20000-50000` item by item; nothing at all if one item is off.
pub(crate) fn port_list(spec: &str) -> Option<Vec<String>> {
    let items = spec.split(',').map(str::trim).filter(|i| !i.is_empty());
    let list: Option<Vec<String>> = items.map(|item| range(item).map(|_| item.to_string())).collect();
    list.filter(|l| !l.is_empty())
}

/// `443` or `20000-50000`.
fn range(item: &str) -> Option<(u16, u16)> {
    let (from, to) = item.split_once('-').unwrap_or((item, item));
    let (from, to): (u16, u16) = (from.parse().ok()?, to.parse().ok()?);
    (from != 0 && from <= to).then_some((from, to))
}

/// A port list in the authority is no URL: take it out and leave its first port.
fn split_ports(rest: &str) -> (String, Vec<String>) {
    let end = rest.find(['?', '#']).unwrap_or(rest.len());
    let at = rest[..end].rfind('@').map_or(0, |i| i + 1);
    let end = rest[at..end].find('/').map_or(end, |i| at + i);
    let host_end = rest[at..end].rfind(']').map_or(at, |i| at + i);
    let unchanged = || (rest.to_string(), Vec::new());
    let Some(colon) = rest[host_end..end].rfind(':').map(|i| host_end + i) else {
        return unchanged();
    };
    let spec = &rest[colon + 1..end];
    if !spec.contains(['-', ',']) {
        return unchanged();
    }
    let Some(list) = port_list(spec) else { return unchanged() };
    let first = list[0].split('-').next().unwrap_or_default();
    (format!("{}{first}{}", &rest[..=colon], &rest[end..]), list)
}

/// `hop=30` or `hop=10-30`, seconds; shoes takes none under 5.
fn interval(spec: &str) -> Option<(u16, u16)> {
    let (a, b) = spec.split_once('-').unwrap_or((spec, spec));
    let (a, b): (u16, u16) = (a.parse().ok()?, b.parse().ok()?);
    (a.min(b) >= 5).then(|| (a.min(b), a.max(b)))
}
