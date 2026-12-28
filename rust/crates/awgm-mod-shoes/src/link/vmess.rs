//! `vmess://`: base64 of v2rayN's JSON, or a URL with `uuid@`.

use serde_json::Value;

use super::spec::*;
use super::stream::layers;
use super::uri::{Params, b64, check_host, node, param, percent_decode, split_uri};
use super::uuid;

pub(crate) fn parse(rest: &str) -> Result<NodeSpec, LinkError> {
    let body = rest.split('#').next().unwrap_or_default();
    // Base64 has no `@`, so its presence means the URL form.
    if body.split('?').next().unwrap_or_default().contains('@') {
        url(rest)
    } else {
        json(body)
    }
}

fn url(rest: &str) -> Result<NodeSpec, LinkError> {
    let u = split_uri(rest, 443)?;
    let user = percent_decode(u.userinfo);
    let (scy, id) = user.split_once(':').map_or((None, user.as_str()), |(s, id)| (Some(s), id));
    let params = u.params;
    let scy = param(&params, "encryption").or_else(|| param(&params, "scy")).or(scy).unwrap_or_default();
    let aid = param(&params, "aid").or_else(|| param(&params, "alterid")).unwrap_or_default();
    let (cipher, uuid) = (cipher(scy, aid)?, uuid(id.trim())?);
    let mut params = params.clone();
    rename(&mut params, "net", "type");
    rename(&mut params, "tls", "security");
    let (layers, notes) = layers(&params)?;
    let proto = Proto::Vmess(Vmess { uuid, cipher, layers });
    Ok(node(&u.fragment, u.host, u.port, proto, notes))
}

fn rename(params: &mut Params, from: &str, to: &str) {
    if let Some(value) = params.get(from).filter(|v| !v.is_empty()).cloned() {
        params.entry(to.into()).or_insert(value);
    }
}

fn json(body: &str) -> Result<NodeSpec, LinkError> {
    let decoded = b64(body).filter(|d| !d.is_empty()).ok_or(BadLink::Base64)?;
    let v: Value = serde_json::from_slice(&decoded).map_err(|_| BadLink::Json)?;
    let v = v.as_object().ok_or(BadLink::Json)?;
    // Panels write numbers as numbers or as text.
    let field = |key: &str| match v.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    let add = field("add");
    let host = check_host(add.trim_start_matches('[').trim_end_matches(']'))?.to_string();
    let port = field("port").parse().ok().filter(|p| *p != 0).ok_or(BadLink::Port)?;
    let (cipher, uuid) = (cipher(&field("scy"), &field("aid"))?, uuid(&field("id"))?);

    let mut params = Params::new();
    for (from, to) in [("net", "type"), ("tls", "security"), ("type", "headertype")] {
        params.insert(to.into(), field(from));
    }
    for key in ["host", "path", "sni", "alpn", "fp"] {
        params.insert(key.into(), field(key));
    }
    // v2rayN leaves the SNI to the `Host`, then to the server.
    if param(&params, "sni").is_none() {
        let sni = param(&params, "host").unwrap_or(&host).to_string();
        params.insert("sni".into(), sni);
    }
    let (layers, notes) = layers(&params)?;
    let proto = Proto::Vmess(Vmess { uuid, cipher, layers });
    Ok(node(&field("ps"), host, port, proto, notes))
}

/// shoes has no `auto`, and no VMess without AEAD (`alterId` above zero).
fn cipher(scy: &str, alter_id: &str) -> Result<&'static str, LinkError> {
    match alter_id.trim() {
        "" => {}
        n => match n.parse::<u16>() {
            Ok(0) => {}
            Ok(_) => return Err(Unsupported::AlterId.into()),
            Err(_) => return Err(BadLink::Field.into()),
        },
    }
    Ok(match scy.trim().to_ascii_lowercase().as_str() {
        "" | "auto" | "any" => "any",
        "aes-128-gcm" => "aes-128-gcm",
        "chacha20-poly1305" | "chacha20-ietf-poly1305" => "chacha20-poly1305",
        "none" => "none",
        _ => return Err(Unsupported::Cipher.into()),
    })
}
