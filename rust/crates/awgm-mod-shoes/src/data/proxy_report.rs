//! The proxies in the diagnostics report (P45): counts and codes, no names and
//! no servers, as the core cannot replace those by aliases.

use std::collections::BTreeMap;

use serde::Serialize;

use super::*;

#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyReport {
    pub proxies: usize,
    pub sources: usize,
    /// How many nodes there are of each protocol.
    pub nodes: BTreeMap<&'static str, usize>,
    /// How many of them shoes does not get, by the code of the reason.
    pub unsupported: BTreeMap<String, usize>,
    /// The codes of the downloads that were refused.
    pub errors: BTreeMap<String, usize>,
}

/// The type of an entry is the subscription's own words, so only those of the
/// module are passed on.
const PROTOCOLS: [&str; 8] = ["vless", "trojan", "ss", "vmess", "hysteria2", "tuic", "anytls", "naive"];

pub fn report(data: &Data, seen: &Seen) -> ProxyReport {
    let fake = data.model.fake_ip.ranges();
    let mut out = ProxyReport { proxies: data.proxies.len(), ..ProxyReport::default() };
    for source in data.proxies.iter().flat_map(|proxy| &proxy.sources) {
        out.sources += 1;
        for entry in &source.nodes {
            let node = shown(entry, &fake);
            let protocol = PROTOCOLS.into_iter().find(|p| node.protocol.as_deref() == Some(p));
            *out.nodes.entry(protocol.unwrap_or("other")).or_default() += 1;
            if let Some(reason) = node.unsupported
                && let Ok(serde_json::Value::String(code)) = serde_json::to_value(reason)
            {
                *out.unsupported.entry(code).or_default() += 1;
            }
        }
    }
    for code in seen.values().filter_map(|told| told.error.clone()) {
        *out.errors.entry(code).or_default() += 1;
    }
    out
}
