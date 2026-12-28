//! The security and transport layers a link's query asks for.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::config::Secret;

use super::spec::*;
use super::uri::{Params, flag, param};
use super::xhttp;

/// Layers of a vless, trojan or vmess link. Vision is left off: it is VLESS's.
pub(crate) fn layers(params: &Params) -> Result<(Layers, Vec<Note>), LinkError> {
    let mut notes = Vec::new();
    if param(params, "fm").is_some() {
        return Err(Unsupported::Finalmask.into());
    }
    let sni = sni(params);
    let security = match lower(params, "security").as_str() {
        "" | "none" => Security::None,
        "tls" => Security::Tls(Tls {
            sni: sni.clone(),
            alpn: alpn(params),
            verify: verify(params),
            fingerprint: fingerprint(params, &mut notes),
            vision: false,
        }),
        "reality" => reality(params, sni.clone(), &mut notes)?,
        _ => return Err(Unsupported::Security.into()),
    };
    let transport = transport(params, sni)?;
    Ok((Layers { security, transport }, notes))
}

pub(crate) fn quic_tls(params: &Params) -> QuicTls {
    QuicTls {
        sni: sni(params),
        alpn: alpn(params),
        verify: verify(params) && !flag(params, "allow_insecure"),
    }
}

pub(super) fn lower(params: &Params, key: &str) -> String {
    param(params, key).unwrap_or_default().to_ascii_lowercase()
}

fn sni(params: &Params) -> Option<String> {
    ["sni", "servername", "peer"].iter().find_map(|k| param(params, k)).map(str::to_string)
}

fn verify(params: &Params) -> bool {
    !flag(params, "allowinsecure") && !flag(params, "insecure")
}

fn alpn(params: &Params) -> Vec<String> {
    let list = param(params, "alpn").unwrap_or_default();
    list.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect()
}

fn fingerprint(params: &Params, notes: &mut Vec<Note>) -> Option<&'static str> {
    match lower(params, "fp").as_str() {
        "" => None,
        "chrome" => Some("chrome"),
        "firefox" => Some("firefox"),
        _ => {
            notes.push(Note::Fingerprint);
            None
        }
    }
}

/// The keys are checked as the engine checks them: one bad key would fail the
/// whole configuration, not one node.
fn reality(params: &Params, sni: Option<String>, notes: &mut Vec<Note>) -> Result<Security, LinkError> {
    let public_key = param(params, "pbk").ok_or(BadLink::Reality)?;
    if URL_SAFE_NO_PAD.decode(public_key).map_or(true, |k| k.len() != 32) {
        return Err(BadLink::Reality.into());
    }
    let short_id = param(params, "sid");
    if short_id.is_some_and(|s| s.len() > 16 || !s.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Err(BadLink::Reality.into());
    }
    Ok(Security::Reality(Reality {
        sni,
        public_key: Secret::new(public_key),
        short_id: short_id.map(Secret::new),
        mldsa65_verify: param(params, "pqv").map(Secret::new),
        fingerprint: fingerprint(params, notes),
        vision: false,
    }))
}

fn transport(params: &Params, sni: Option<String>) -> Result<Transport, LinkError> {
    if lower(params, "headertype") == "http" {
        return Err(Unsupported::HeaderObfs.into());
    }
    if lower(params, "mode") == "gun" {
        return Err(Unsupported::Grpc.into());
    }
    let host = param(params, "host").map(str::to_string);
    Ok(match lower(params, "type").as_str() {
        "" | "tcp" | "raw" | "none" => Transport::Tcp,
        "ws" | "websocket" => Transport::Ws(ws(param(params, "path"), host)),
        "xhttp" | "splithttp" => Transport::Xhttp(xhttp::parse(params, host.or(sni))?),
        "grpc" | "gun" => return Err(Unsupported::Grpc.into()),
        "httpupgrade" => return Err(Unsupported::HttpUpgrade.into()),
        "h2" | "http" => return Err(Unsupported::Http2.into()),
        _ => return Err(Unsupported::Transport.into()),
    })
}

/// `ed=N` in the path is Xray's way to ask for early data, not part of the path.
fn ws(path: Option<&str>, host: Option<String>) -> Ws {
    let mut early_data = None;
    let path = path.map(|path| {
        let Some((base, query)) = path.split_once('?') else {
            return path.to_string();
        };
        let rest: Vec<&str> = query
            .split('&')
            .filter(|pair| match pair.strip_prefix("ed=") {
                Some(n) => {
                    early_data = n.parse().ok().filter(|n| *n > 0);
                    false
                }
                None => true,
            })
            .collect();
        if rest.is_empty() { base.to_string() } else { format!("{base}?{}", rest.join("&")) }
    });
    Ws { path: path.map(Secret::new), host, early_data }
}
