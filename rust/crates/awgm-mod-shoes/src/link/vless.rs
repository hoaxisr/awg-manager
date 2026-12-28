//! `vless://uuid@host:port?…#name`.

use crate::config::Secret;

use super::encryption;
use super::spec::*;
use super::stream::{layers, lower};
use super::uri::{Params, node, param, percent_decode, split_uri};
use super::uuid;

/// What panels write for "no encryption of VLESS' own".
const NO_ENCRYPTION: [&str; 8] = [
    "", "none", "auto", "zero", "aes-128-gcm", "aes-256-gcm", "aes-128-cfb", "chacha20-poly1305",
];

pub(crate) fn parse(rest: &str) -> Result<NodeSpec, LinkError> {
    let u = split_uri(rest, 443)?;
    let (proto, notes) = from_params(&percent_decode(u.userinfo), &u.params)?;
    Ok(node(&u.fragment, u.host, u.port, proto, notes))
}

/// The rules of VLESS, for a link and for a Clash entry alike.
pub(crate) fn from_params(id: &str, params: &Params) -> Result<(Proto, Vec<Note>), LinkError> {
    let uuid = uuid(id)?;
    let raw = param(params, "encryption").unwrap_or_default();
    let encryption = if NO_ENCRYPTION.contains(&raw.trim().to_ascii_lowercase().as_str()) {
        None
    } else if encryption::sound(raw) {
        Some(Secret::new(raw))
    } else {
        return Err(Unsupported::Encryption.into());
    };
    let vision = match lower(params, "flow").as_str() {
        "" | "none" => false,
        "xtls-rprx-vision" | "xtls-rprx-vision-udp443" => true,
        _ => return Err(Unsupported::Flow.into()),
    };
    let (mut layers, notes) = layers(params)?;
    // With VLESS' own encryption Vision sits on `vless`, over any transport;
    // else on the security layer, right under `vless`.
    if vision && encryption.is_none() {
        if layers.transport != Transport::Tcp {
            return Err(Unsupported::VisionTransport.into());
        }
        match &mut layers.security {
            Security::Tls(tls) => tls.vision = true,
            Security::Reality(reality) => reality.vision = true,
            Security::None => return Err(Unsupported::Flow.into()),
        }
    }
    let vision = vision && encryption.is_some();
    let proto = Proto::Vless(Vless { uuid, encryption, vision, layers });
    Ok((proto, notes))
}
