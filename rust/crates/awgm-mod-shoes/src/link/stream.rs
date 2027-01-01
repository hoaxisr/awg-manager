//! The security and transport layers a link's query asks for.

use crate::config::Secret;

use super::check;
use super::spec::*;
use super::uri::{Params, flag, param};
use super::{ws, xhttp};

/// Layers of a vless, trojan or vmess link. Vision is left off: it is VLESS's.
pub(crate) fn layers(params: &Params) -> Result<(Layers, Vec<Note>), LinkError> {
    let mut notes = Vec::new();
    if param(params, "fm").is_some() {
        return Err(Unsupported::Finalmask.into());
    }
    let mut transport = transport(params)?;
    // Clients take the name of the `Host` when the link has no SNI.
    let host = || param(params, "host").and_then(host_name);
    let security = match lower(params, "security").as_str() {
        "" | "none" => Security::None,
        "tls" => {
            let alpn = tls_alpn(params, &transport)?;
            let QuicTls { sni, verify, pins, .. } = quic_tls(params, &mut notes)?;
            let sni = sni.or_else(host);
            Security::Tls(Tls { sni, alpn, verify, pins, fingerprint: fingerprint(params, &mut notes), vision: false })
        }
        "reality" => {
            let sni = sni(params)?.or_else(host);
            Security::Reality(reality(params, sni, &mut notes)?)
        }
        _ => return Err(Unsupported::Security.into()),
    };
    let sni = match &security {
        Security::None => &None,
        Security::Tls(tls) => &tls.sni,
        Security::Reality(reality) => &reality.sni,
    };
    if let Some(host @ None) = transport.host_mut() {
        *host = sni.as_deref().map(check::bracketed);
    }
    Ok((Layers { security, transport }, notes))
}

/// Layers of a protocol that is TLS unless the link says otherwise.
pub(crate) fn tls_layers(mut params: Params) -> Result<(Layers, Vec<Note>), LinkError> {
    if params.get("security").is_none_or(String::is_empty) {
        params.insert("security".into(), "tls".into());
    }
    layers(&params)
}

/// A password that has to be there, and the layers around it.
pub(crate) fn password_layers(password: String, params: Params) -> Result<(Secret, Layers, Vec<Note>), LinkError> {
    if password.is_empty() {
        return Err(BadLink::Credential.into());
    }
    let (layers, notes) = tls_layers(params)?;
    Ok((Secret::new(password), layers, notes))
}

/// What TLS of both kinds shares; `alpn` as the link has it.
pub(crate) fn quic_tls(params: &Params, notes: &mut Vec<Note>) -> Result<QuicTls, LinkError> {
    if param(params, "ech").is_some() {
        notes.push(Note::Ech);
    }
    let pins = pins(params)?;
    let insecure = ["allowinsecure", "allow_insecure", "insecure"].iter().any(|k| flag(params, k));
    Ok(QuicTls {
        sni: sni(params)?,
        alpn: alpn(params),
        // The engine would ask for both the pin and a known authority.
        verify: !insecure && pins.is_empty(),
        pins,
        no_sni: false,
    })
}

pub(super) fn lower(params: &Params, key: &str) -> String {
    param(params, key).unwrap_or_default().to_ascii_lowercase()
}

fn sni(params: &Params) -> Result<Option<String>, BadLink> {
    match ["sni", "servername", "peer"].iter().find_map(|k| param(params, k)) {
        Some(name) if !check::server_name(name) => Err(BadLink::Sni),
        name => Ok(name.map(str::to_string)),
    }
}

fn host_name(host: &str) -> Option<String> {
    let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    check::dns_name(name).then(|| name.to_string())
}

/// `pinSHA256` of Hysteria2, `pcs` of Xray: hex, by commas.
fn pins(params: &Params) -> Result<Vec<String>, BadLink> {
    let list = ["pinsha256", "pcs"].iter().find_map(|k| param(params, k)).unwrap_or_default();
    let pins = list.split(',').map(|pin| pin.trim().replace([':', '-'], "")).filter(|pin| !pin.is_empty());
    pins.map(|pin| {
        let sound = pin.len() == 64 && pin.bytes().all(|b| b.is_ascii_hexdigit());
        if sound { Ok(pin) } else { Err(BadLink::Pin) }
    })
    .collect()
}

/// The handshake holds a name of 255 bytes at most, and the list under 64 KB.
fn alpn(params: &Params) -> Vec<String> {
    let list = param(params, "alpn").unwrap_or_default().split(',').map(str::trim);
    list.filter(|name| (1..=255).contains(&name.len())).take(16).map(str::to_string).collect()
}

/// WebSocket lives in HTTP/1.1, whatever the link says, and shoes takes three
/// lists for XHTTP and no other; without a list it writes the usual one itself.
fn tls_alpn(params: &Params, transport: &Transport) -> Result<Vec<String>, Unsupported> {
    let asked = alpn(params);
    let list = |names: &[&str]| names.iter().map(|n| n.to_string()).collect();
    Ok(match transport {
        Transport::Tcp if asked.is_empty() => list(&["h2", "http/1.1"]),
        Transport::Tcp => asked,
        Transport::Ws(_) => list(&["http/1.1"]),
        Transport::Xhttp(_) if asked == ["h3"] => return Err(Unsupported::Http3),
        Transport::Xhttp(_) if asked == ["http/1.1"] => asked,
        Transport::Xhttp(_) => Vec::new(),
    })
}

/// Clients look like Chrome unless told otherwise. shoes knows two browsers;
/// for the rest Chrome does, and the node says so.
fn fingerprint(params: &Params, notes: &mut Vec<Note>) -> &'static str {
    let asked = lower(params, "fp");
    if asked.contains("firefox") {
        return "firefox";
    }
    if !asked.is_empty() && !asked.contains("chrome") {
        notes.push(Note::Fingerprint);
    }
    "chrome"
}

/// The keys are checked as the engine checks them.
fn reality(params: &Params, sni: Option<String>, notes: &mut Vec<Note>) -> Result<Reality, LinkError> {
    let public_key = param(params, "pbk").filter(|k| check::key(k, 32)).ok_or(BadLink::Reality)?;
    let short_id = param(params, "sid");
    if short_id.is_some_and(|s| s.len() > 16 || !s.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Err(BadLink::Reality.into());
    }
    let mldsa65_verify = param(params, "pqv");
    if mldsa65_verify.is_some_and(|k| !check::key(k, 1952)) {
        return Err(BadLink::Reality.into());
    }
    Ok(Reality {
        sni,
        public_key: Secret::new(public_key),
        short_id: short_id.map(Secret::new),
        mldsa65_verify: mldsa65_verify.map(Secret::new),
        fingerprint: fingerprint(params, notes),
        vision: false,
    })
}

fn transport(params: &Params) -> Result<Transport, LinkError> {
    let kind = lower(params, "type");
    Ok(match kind.as_str() {
        // gRPC's mode, in a link that forgot to say `grpc`.
        "" if lower(params, "mode") == "gun" => return Err(Unsupported::Grpc.into()),
        "" | "tcp" | "raw" | "none" if lower(params, "headertype") == "http" => {
            return Err(Unsupported::HeaderObfs.into());
        }
        "" | "tcp" | "raw" | "none" => Transport::Tcp,
        "ws" | "websocket" => Transport::Ws(ws::parse(params)?),
        "xhttp" | "splithttp" => Transport::Xhttp(xhttp::parse(params)?),
        "grpc" | "gun" => return Err(Unsupported::Grpc.into()),
        "httpupgrade" => return Err(Unsupported::HttpUpgrade.into()),
        "h2" | "http" => return Err(Unsupported::Http2.into()),
        _ => return Err(Unsupported::Transport.into()),
    })
}

/// The `Host` of a transport, if the link has one.
pub(super) fn host(params: &Params) -> Result<Option<String>, BadLink> {
    param(params, "host").map(|host| check::host(host).map(str::to_string)).transpose()
}
