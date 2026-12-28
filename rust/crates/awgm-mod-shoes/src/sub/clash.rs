//! One entry of Clash's (mihomo's) `proxies`. Its fields become the query of
//! the matching share link, so the rules of each protocol are written once.

use serde_json::{Map, Value};

use crate::link::uri::{Params, check_host, node as named, scalar};
use crate::link::{BadLink, LinkError, NodeSpec, Unsupported};
use crate::link::{hysteria2, ss, trojan, tuic, vless, vmess};

type Entry = Map<String, Value>;

/// mihomo's `xhttp-opts` under the names Xray's `extra` has for them.
const XHTTP: [(&str, &str); 20] = [
    ("x-padding-bytes", "xPaddingBytes"),
    ("no-grpc-header", "noGRPCHeader"),
    ("sc-max-each-post-bytes", "scMaxEachPostBytes"),
    ("sc-min-posts-interval-ms", "scMinPostsIntervalMs"),
    ("x-padding-obfs-mode", "xPaddingObfsMode"),
    ("x-padding-key", "xPaddingKey"),
    ("x-padding-header", "xPaddingHeader"),
    ("x-padding-placement", "xPaddingPlacement"),
    ("x-padding-method", "xPaddingMethod"),
    ("uplink-http-method", "uplinkHTTPMethod"),
    ("session-placement", "sessionIDPlacement"),
    ("session-key", "sessionIDKey"),
    ("session-table", "sessionIDTable"),
    ("session-length", "sessionIDLength"),
    ("seq-placement", "seqPlacement"),
    ("seq-key", "seqKey"),
    ("uplink-data-placement", "uplinkDataPlacement"),
    ("uplink-data-key", "uplinkDataKey"),
    ("uplink-chunk-size", "uplinkChunkSize"),
    ("download-settings", "downloadSettings"),
];

pub(super) fn node(entry: &Value) -> Result<NodeSpec, LinkError> {
    let e = entry.as_object().ok_or(BadLink::Field)?;
    let server = scalar(e, "server");
    let host = check_host(server.trim_start_matches('[').trim_end_matches(']'))?.to_string();
    let port: u16 = scalar(e, "port").parse().ok().filter(|p| *p != 0).ok_or(BadLink::Port)?;
    let text = |key| scalar(e, key);
    let (proto, notes) = match text("type").to_ascii_lowercase().as_str() {
        "vless" => {
            let mut params = stream(e, &server);
            put(&mut params, "flow", text("flow"));
            put(&mut params, "encryption", text("encryption"));
            vless::from_params(&text("uuid"), &params)?
        }
        "trojan" => {
            let mut params = stream(e, &server);
            // Without a `Host` mihomo's Trojan sends the SNI.
            if text("network") == "ws" && header(&object(e, "ws-opts"), "Host").is_empty() {
                put(&mut params, "host", text("sni"));
            }
            trojan::from_params(text("password"), params)?
        }
        "ss" => {
            let mut params = Params::new();
            put(&mut params, "plugin", text("plugin"));
            ss::from_params(&text("cipher"), text("password"), &params)?
        }
        "vmess" => vmess::from_params(&text("uuid"), &text("cipher"), &text("alterId"), &stream(e, &server))?,
        "hysteria2" => {
            let mut params = stream(e, &server);
            for (from, to) in [
                ("obfs", "obfs"),
                ("obfs-password", "obfs-password"),
                ("up", "upmbps"),
                ("down", "downmbps"),
                ("fingerprint", "pinsha256"),
                ("hop-interval", "hop"),
            ] {
                put(&mut params, to, text(from));
            }
            if e.contains_key("ech-opts") {
                put(&mut params, "ech", "1".into());
            }
            // A list mihomo cannot read leaves the single port, as here.
            let ports = hysteria2::port_list(&text("ports").replace('/', ",")).unwrap_or_default();
            hysteria2::from_params(text("password"), ports, &params)?
        }
        "tuic" => {
            let mut params = stream(e, &server);
            put(&mut params, "udp_relay_mode", text("udp-relay-mode"));
            put(&mut params, "congestion_control", text("congestion-controller"));
            tuic::from_params(text("uuid"), text("password"), &params)?
        }
        _ => return Err(Unsupported::Protocol.into()),
    };
    Ok(named(&text("name"), host, port, proto, notes))
}

fn put(params: &mut Params, key: &str, value: String) {
    if !value.is_empty() {
        params.insert(key.into(), value);
    }
}

fn object(e: &Entry, key: &str) -> Entry {
    e.get(key).and_then(Value::as_object).cloned().unwrap_or_default()
}

fn flag(e: &Entry, key: &str) -> bool {
    ["true", "1", "yes"].iter().any(|t| scalar(e, key).eq_ignore_ascii_case(t))
}

/// Text, or the first of a list.
fn first(e: &Entry, key: &str) -> String {
    match e.get(key) {
        Some(Value::Array(list)) => list.iter().find_map(Value::as_str).unwrap_or_default().to_string(),
        _ => scalar(e, key),
    }
}

fn header(options: &Entry, name: &str) -> String {
    first(&object(options, "headers"), name)
}

/// TLS, REALITY and the transport, in the query keys of a link.
fn stream(e: &Entry, server: &str) -> Params {
    let mut p = Params::new();
    let network = scalar(e, "network").to_ascii_lowercase();
    put(&mut p, "type", network.clone());
    match network.as_str() {
        "ws" => {
            let ws = object(e, "ws-opts");
            let mut path = scalar(&ws, "path");
            let early = scalar(&ws, "max-early-data");
            if !early.is_empty() {
                let and = if path.contains('?') { '&' } else { '?' };
                path = format!("{path}{and}ed={early}");
            }
            put(&mut p, "path", path);
            // Without a `Host` mihomo sends the server, not the SNI.
            let host = header(&ws, "Host");
            put(&mut p, "host", if host.is_empty() { server.to_string() } else { host });
            if flag(&ws, "v2ray-http-upgrade") {
                p.insert("type".into(), "httpupgrade".into());
            }
        }
        // mihomo's `http` is TCP dressed as HTTP, not HTTP/2.
        "http" => {
            p.insert("type".into(), "tcp".into());
            p.insert("headertype".into(), "http".into());
        }
        "xhttp" | "splithttp" => xhttp(&object(e, "xhttp-opts"), &mut p),
        _ => {}
    }
    let reality = object(e, "reality-opts");
    if !reality.is_empty() {
        p.insert("security".into(), "reality".into());
        put(&mut p, "pbk", scalar(&reality, "public-key"));
        put(&mut p, "sid", scalar(&reality, "short-id"));
    } else if flag(e, "tls") {
        p.insert("security".into(), "tls".into());
    }
    let sni = scalar(e, "servername");
    put(&mut p, "sni", if sni.is_empty() { scalar(e, "sni") } else { sni });
    if flag(e, "skip-cert-verify") {
        p.insert("insecure".into(), "1".into());
    }
    let alpn = match e.get("alpn") {
        Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(","),
        _ => scalar(e, "alpn"),
    };
    put(&mut p, "alpn", alpn);
    put(&mut p, "fp", scalar(e, "client-fingerprint"));
    p
}

fn xhttp(options: &Entry, p: &mut Params) {
    for key in ["path", "host", "mode"] {
        put(p, key, scalar(options, key));
    }
    let mut extra: Entry = XHTTP
        .iter()
        .filter_map(|(ours, xray)| Some((xray.to_string(), options.get(*ours)?.clone())))
        .collect();
    let mut headers = object(options, "headers");
    // shoes takes the host apart from the headers.
    if let Some(Value::String(host)) = headers.remove("Host") {
        put(p, "host", host);
    }
    if !headers.is_empty() {
        extra.insert("headers".into(), Value::Object(headers));
    }
    if !extra.is_empty() {
        p.insert("extra".into(), Value::Object(extra).to_string());
    }
}
