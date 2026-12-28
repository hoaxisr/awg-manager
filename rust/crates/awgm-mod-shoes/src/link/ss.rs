//! `ss://`, in its three spellings: the user part open, in base64, or the
//! whole body in base64.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use crate::config::Secret;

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
    Ok(node(&percent_decode(fragment), host, port, proto, notes))
}

pub(crate) fn from_params(method: &str, password: String, params: &Params) -> Result<(Proto, Vec<Note>), LinkError> {
    if param(params, "plugin").is_some() {
        return Err(Unsupported::Plugin.into());
    }
    let cipher = cipher(&method.to_ascii_lowercase(), &password)?;
    if password.is_empty() {
        return Err(BadLink::Credential.into());
    }
    Ok((Proto::Shadowsocks(Ss { cipher, password: Secret::new(password) }), Vec::new()))
}

fn pair(user: &str) -> Result<(String, String), BadLink> {
    let (method, password) = user.split_once(':').ok_or(BadLink::Credential)?;
    Ok((method.to_string(), password.to_string()))
}

/// A 2022 key of the wrong form would fail the whole configuration.
fn cipher(method: &str, password: &str) -> Result<&'static str, LinkError> {
    for (plain, blake3, key_len) in CIPHERS {
        if method == plain {
            return Ok(plain);
        }
        if method == blake3 {
            let sound = STANDARD.decode(password).is_ok_and(|key| key.len() == key_len);
            return if sound { Ok(blake3) } else { Err(Unsupported::SsKey.into()) };
        }
    }
    Err(Unsupported::Cipher.into())
}
