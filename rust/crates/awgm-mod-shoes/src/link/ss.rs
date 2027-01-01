//! `ss://`, in its three spellings: the user part open, in base64, or the
//! whole body in base64.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use crate::config::Secret;

use super::shadowtls;
use super::spec::*;
use super::uri::{Params, b64, node, param, parse_host_port, percent_decode, split_uri};

/// The ciphers shoes knows, with the key length of their 2022 form.
const CIPHERS: [(&str, &str, usize); 4] = [
    ("chacha20-ietf-poly1305", "2022-blake3-chacha20-ietf-poly1305", 32),
    ("chacha20-poly1305", "2022-blake3-chacha20-poly1305", 32),
    ("aes-256-gcm", "2022-blake3-aes-256-gcm", 32),
    ("aes-128-gcm", "2022-blake3-aes-128-gcm", 16),
];

pub(crate) fn parse(rest: &str) -> Result<NodeSpec, LinkError> {
    let (rest, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let (body, query) = rest.split_once('?').unwrap_or((rest, ""));
    // Standard base64 has `/`: only a trailing one is the URL's.
    let body = body.trim_end_matches('/');
    let text = |encoded: &str| b64(encoded).and_then(|b| String::from_utf8(b).ok()).ok_or(BadLink::Base64);
    let (user, hostport) = match body.rsplit_once('@') {
        Some((user, hostport)) => match user.split_once(':') {
            Some((m, p)) => ((percent_decode(m), percent_decode(p)), hostport.to_string()),
            None => (pair(&text(&percent_decode(user))?)?, hostport.to_string()),
        },
        None => {
            let decoded = text(body)?;
            let (user, hostport) = decoded.rsplit_once('@').ok_or(BadLink::Address)?;
            (pair(user)?, hostport.to_string())
        }
    };
    let (method, password) = user;
    let (host, port) = parse_host_port(&hostport, 0)?;
    let params = split_uri(&format!("h:1?{query}"), 1)?.params;
    let (proto, notes) = from_params(&method, password, &params)?;
    node(&percent_decode(fragment), host, port, proto, notes)
}

pub(crate) fn from_params(method: &str, password: String, params: &Params) -> Result<(Proto, Vec<Note>), LinkError> {
    // Shadowrocket names a plugin as a parameter of its own; without it the node would never connect.
    if ["shadow-tls", "v2ray-plugin"].iter().any(|key| param(params, key).is_some()) {
        return Err(Unsupported::Plugin.into());
    }
    let shadow_tls = param(params, "plugin").map(shadowtls::plugin).transpose()?;
    let (cipher, password) = checked(&method.to_ascii_lowercase(), password)?;
    if password.is_empty() {
        return Err(BadLink::Credential.into());
    }
    // The engine's ShadowTLS sends a hello of no browser.
    let notes = if shadow_tls.is_some() && param(params, "fp").is_some() { vec![Note::Fingerprint] } else { Vec::new() };
    Ok((Proto::Shadowsocks(Ss { cipher, password: Secret::new(password), shadow_tls }), notes))
}

fn pair(user: &str) -> Result<(String, String), BadLink> {
    let (method, password) = user.split_once(':').ok_or(BadLink::Credential)?;
    Ok((method.to_string(), password.to_string()))
}

/// The cipher under the engine's name and the password as it reads it. A key of
/// the wrong form would fail the whole configuration.
fn checked(method: &str, password: String) -> Result<(&'static str, String), LinkError> {
    for (plain, blake3, key_len) in CIPHERS {
        if method == plain {
            return Ok((plain, password));
        }
        if method == blake3 {
            // `k1:k2` is a server's key and a user's on it.
            if password.contains(':') && !blake3.contains("aes") {
                return Err(Unsupported::SsIdentity.into());
            }
            let key = |text| b64(text).filter(|k| k.len() == key_len).map(|k| STANDARD.encode(k));
            let keys: Option<Vec<String>> = password.split(':').map(key).collect();
            return Ok((blake3, keys.ok_or(Unsupported::SsKey)?.join(":")));
        }
    }
    Err(Unsupported::Cipher.into())
}
