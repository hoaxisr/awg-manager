//! `userinfo@host:port?query#name`, taken apart without trusting any of it.

use std::collections::BTreeMap;

use base64::Engine;
use base64::alphabet::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use serde_json::{Map, Value};

use super::spec::{BadLink, NodeSpec, Note, Proto};

/// The query, names in lower case.
pub(crate) type Params = BTreeMap<String, String>;

pub(crate) struct SplitUri<'a> {
    /// Still percent-encoded.
    pub userinfo: &'a str,
    pub host: String,
    pub port: u16,
    pub params: Params,
    pub fragment: String,
}

/// `default_port` 0: the link has to name one.
pub(crate) fn split_uri(rest: &str, default_port: u16) -> Result<SplitUri<'_>, BadLink> {
    let (rest, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    // The last `@` first: a password may hold `@` and `/`.
    let (userinfo, hostport) = rest.rsplit_once('@').unwrap_or(("", rest));
    let hostport = hostport.split_once('/').map_or(hostport, |(h, _)| h);
    let (host, port) = parse_host_port(hostport, default_port)?;
    Ok(SplitUri {
        userinfo,
        host,
        port,
        params: parse_query(query),
        fragment: percent_decode(fragment),
    })
}

pub(crate) fn parse_host_port(text: &str, default_port: u16) -> Result<(String, u16), BadLink> {
    let text = text.trim();
    let (host, port) = if let Some(after) = text.strip_prefix('[') {
        let (ip, tail) = after.split_once(']').ok_or(BadLink::Address)?;
        ip.parse::<std::net::Ipv6Addr>().map_err(|_| BadLink::Address)?;
        match tail.strip_prefix(':') {
            Some(port) => (ip, Some(port)),
            None if tail.is_empty() => (ip, None),
            None => return Err(BadLink::Address),
        }
    } else if text.parse::<std::net::Ipv6Addr>().is_ok() {
        (text, None)
    } else {
        match text.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        }
    };
    let port = match port {
        Some(port) => port.parse().map_err(|_| BadLink::Port)?,
        None => default_port,
    };
    if port == 0 {
        return Err(BadLink::Port);
    }
    Ok((check_host(host)?.to_string(), port))
}

/// A name or an address, and nothing that could mean more to the engine.
pub(crate) fn check_host(host: &str) -> Result<&str, BadLink> {
    let plain = host.chars().all(|c| c.is_alphanumeric() || ".-_".contains(c));
    let sound = !host.is_empty() && host.len() <= 253;
    if sound && (plain || host.parse::<std::net::Ipv6Addr>().is_ok()) {
        Ok(host)
    } else {
        Err(BadLink::Address)
    }
}

fn parse_query(query: &str) -> Params {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(key).to_ascii_lowercase(), percent_decode(value))
        })
        .collect()
}

/// `+` stays `+`: keys in links are base64.
pub(crate) fn percent_decode(text: &str) -> String {
    let hex = |b: &u8| char::from(*b).to_digit(16);
    let mut bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    while let Some((&first, mut tail)) = bytes.split_first() {
        let mut byte = first;
        if first == b'%'
            && let [hi, lo, after @ ..] = tail
            && let (Some(hi), Some(lo)) = (hex(hi), hex(lo))
        {
            byte = (hi * 16 + lo) as u8;
            tail = after;
        }
        out.push(byte);
        bytes = tail;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A parameter that is there and not empty.
pub(crate) fn param<'a>(params: &'a Params, key: &str) -> Option<&'a str> {
    params.get(key).map(String::as_str).filter(|v| !v.is_empty())
}

pub(crate) fn flag(params: &Params, key: &str) -> bool {
    param(params, key).is_some_and(|v| ["1", "true", "yes"].iter().any(|t| v.eq_ignore_ascii_case(t)))
}

/// Base64 in any of its spellings: either alphabet, padded or not.
pub(crate) fn b64(text: &str) -> Option<Vec<u8>> {
    const ANY: GeneralPurpose = GeneralPurpose::new(
        &STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    let text: String = text
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            c => c,
        })
        .collect();
    ANY.decode(text).ok()
}

/// A field of a JSON object as text: panels write numbers as numbers or text.
pub(crate) fn scalar(object: &Map<String, Value>, key: &str) -> String {
    match object.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

/// A nameless node is called by its address.
pub(crate) fn node(name: &str, host: String, port: u16, proto: Proto, notes: Vec<Note>) -> NodeSpec {
    let name = match name.trim() {
        "" if host.contains(':') => format!("[{host}]:{port}"),
        "" => format!("{host}:{port}"),
        name => name.to_string(),
    };
    NodeSpec { name, host, port, proto, notes }
}
