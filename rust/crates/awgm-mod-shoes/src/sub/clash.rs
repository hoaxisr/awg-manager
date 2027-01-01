//! One entry of Clash's (mihomo's) `proxies`. Its fields become the query of
//! the matching share link, so the rules of each protocol are written once.

use serde_json::{Map, Value};

use crate::link::uri::{Params, check_host, node as named, scalar};
use crate::link::{BadLink, LinkError, NodeSpec, Unsupported};
use crate::link::{anytls, check, hysteria2, shadowtls, ss, trojan, tuic, vless, vmess, ws};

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

/// What an entry may ask for and shoes cannot give; without it the node would
/// take another way or never connect.
const LACKING: [(&str, Unsupported); 9] = [
    ("dialer-proxy", Unsupported::DialerProxy),
    ("shadow-tls-opts", Unsupported::Wrapper),
    ("restls-opts", Unsupported::Wrapper),
    ("jls-opts", Unsupported::Wrapper),
    ("tlsmirror-opts", Unsupported::Wrapper),
    ("ss-opts", Unsupported::Wrapper),
    ("realm-opts", Unsupported::Realm),
    ("certificate", Unsupported::ClientCertificate),
    ("name-cert-verify", Unsupported::CertificateName),
];

pub(super) fn node(entry: &Value) -> Result<NodeSpec, LinkError> {
    let e = entry.as_object().ok_or(BadLink::Field)?;
    if let Some((_, lacking)) = LACKING.iter().find(|(key, _)| asks(e, key)) {
        return Err((*lacking).into());
    }
    let text = |key| scalar(e, key);
    let server = text("server");
    let mut host = check_host(server.trim_start_matches('[').trim_end_matches(']'))?.to_string();
    let kind = text("type").to_ascii_lowercase();
    // A list mihomo cannot read leaves the single port, as here.
    let ports = hysteria2::port_list(&text("ports").replace('/', ",")).filter(|_| kind == "hysteria2");
    let ports = ports.unwrap_or_default();
    let port = match text("port").as_str() {
        "" | "0" => ports.first().and_then(|p| p.split('-').next()).unwrap_or_default().to_string(),
        port => port.to_string(),
    };
    let port: u16 = port.parse().ok().filter(|p| *p != 0).ok_or(BadLink::Port)?;
    let (proto, notes) = match kind.as_str() {
        "vless" => {
            let mut params = stream(e, &host);
            put(&mut params, "flow", text("flow"));
            put(&mut params, "encryption", text("encryption"));
            vless::from_params(&text("uuid"), &params)?
        }
        "trojan" => {
            let mut params = stream(e, &host);
            // Without a `Host` mihomo's Trojan sends the SNI, and without an SNI
            // it takes the server, never the `Host`.
            if params.get("type").is_some_and(|t| t == "ws") && host_header(e).is_empty() {
                put(&mut params, "host", text("sni"));
            }
            params.entry("sni".into()).or_insert_with(|| host.clone());
            trojan::from_params(text("password"), params)?
        }
        "ss" => {
            let mut params = Params::new();
            let plugin = text("plugin");
            if !plugin.is_empty() {
                let options = object(e, "plugin-opts");
                let options = options.keys().map(|key| (key.as_str(), scalar(&options, key)));
                params.insert("plugin".into(), shadowtls::plugin_spec(&plugin, options));
            }
            put(&mut params, "fp", text("client-fingerprint"));
            ss::from_params(&text("cipher"), text("password"), &params)?
        }
        "vmess" => vmess::from_params(&text("uuid"), &text("cipher"), &text("alterId"), &stream(e, &host))?,
        "hysteria2" => {
            let mut params = stream(e, &host);
            for (from, to) in [
                ("obfs", "obfs"),
                ("obfs-password", "obfs-password"),
                ("up", "upmbps"),
                ("down", "downmbps"),
                ("hop-interval", "hop"),
            ] {
                put(&mut params, to, text(from));
            }
            hysteria2::from_params(text("password"), ports, &params)?
        }
        "tuic" => {
            let mut params = stream(e, &host);
            // The address may stand apart from the name.
            if !text("ip").is_empty() {
                let server = std::mem::replace(&mut host, check_host(&text("ip"))?.to_string());
                params.entry("sni".into()).or_insert(server);
            }
            put(&mut params, "disable_sni", text("disable-sni"));
            put(&mut params, "udp_relay_mode", text("udp-relay-mode"));
            put(&mut params, "congestion_control", text("congestion-controller"));
            tuic::from_params(text("uuid"), text("password"), &params)?
        }
        "anytls" => {
            let mut params = stream(e, &host);
            for key in anytls::POOL {
                put(&mut params, key, text(key));
            }
            anytls::from_params(text("password"), params)?
        }
        _ => return Err(Unsupported::Protocol.into()),
    };
    named(&text("name"), host, port, proto, notes)
}

/// Whether the entry has something under `key`, not switched off there.
fn asks(e: &Entry, key: &str) -> bool {
    match e.get(key) {
        Some(Value::Object(o)) => match o.get("enable").or(o.get("enabled")) {
            Some(_) => flag(o, "enable") || flag(o, "enabled"),
            // These are off until switched on.
            None => !o.is_empty() && !["ss-opts", "realm-opts", "ech-opts"].contains(&key),
        },
        _ => !scalar(e, key).is_empty(),
    }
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

fn is_host(name: &str) -> bool {
    name.eq_ignore_ascii_case("host")
}

fn host_header(e: &Entry) -> String {
    let headers = object(&object(e, "ws-opts"), "headers");
    headers.keys().find(|k| is_host(k)).map(|k| first(&headers, k)).unwrap_or_default()
}

/// TLS, REALITY and the transport, in the query keys of a link.
fn stream(e: &Entry, server: &str) -> Params {
    let mut p = Params::new();
    let network = scalar(e, "network").to_ascii_lowercase();
    put(&mut p, "type", network.clone());
    match network.as_str() {
        "ws" => {
            let ws = object(e, "ws-opts");
            put(&mut p, "path", scalar(&ws, "path"));
            // Without a name for the header mihomo puts the data in the path;
            // a node without early data suits that server as well.
            put(&mut p, "ed", scalar(&ws, "max-early-data"));
            let early = scalar(&ws, "early-data-header-name");
            put(&mut p, "eh", if early.is_empty() { "path".into() } else { early });
            // Without a `Host` mihomo sends the server, not the SNI.
            let host = host_header(e);
            put(&mut p, "host", if host.is_empty() { check::bracketed(server) } else { host });
            let mut headers = object(&ws, "headers");
            headers.retain(|name, _| !is_host(name));
            put(&mut p, ws::HEADERS, Value::Object(headers).to_string());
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
    put(&mut p, "pcs", scalar(e, "fingerprint"));
    if asks(e, "ech-opts") {
        p.insert("ech".into(), "1".into());
    }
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
    if let Some(name) = headers.keys().find(|k| is_host(k)).cloned() {
        put(p, "host", first(&headers, &name));
        headers.remove(&name);
    }
    if !headers.is_empty() {
        extra.insert("headers".into(), Value::Object(headers));
    }
    if !extra.is_empty() {
        p.insert("extra".into(), Value::Object(extra).to_string());
    }
}
