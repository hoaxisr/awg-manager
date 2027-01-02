//! Models the tests start from.

use super::*;
use crate::link::node_key;

pub(super) fn model(changes: Value) -> Model {
    let mut value = serde_json::to_value(Model::default()).expect("serializes");
    for (key, change) in changes.as_object().expect("an object") {
        value[key] = change.clone();
    }
    serde_json::from_value(value).expect("a model")
}

pub(super) fn build(model: &Model, links: &[(&str, &str)]) -> Result<EngineConfig, Invalid> {
    build_with(model, &[], links)
}

pub(super) fn build_with(model: &Model, proxies: &[ProxyModel], links: &[(&str, &str)]) -> Result<EngineConfig, Invalid> {
    let links = links
        .iter()
        .map(|(id, kernel)| (id.parse().expect("an id"), (*kernel).to_owned()))
        .collect();
    let (run, data) = (Path::new("/run/s"), Path::new("/opt/etc/s"));
    let beside = Beside { proxies, autolist: &BTreeSet::new(), check_port: 41080 };
    model.engine_config(&beside, &links, "opkgtun0", run, data, &Secret::new("k"))
}

pub(super) fn rich() -> Model {
    model(json!({
        "rules": [
            {"domainSuffixes": ["example.com"], "ruleSets": ["ads"], "target": "block"},
            {"ipCidrs": ["203.0.113.0/24"], "target": {"tunnel": "t-aaaaaa"}},
            {"sources": ["192.168.1.5"], "target": {"group": "auto"}},
            {"domains": ["d.example"], "target": {"tunnel": "t-dddddd"}}
        ],
        "groups": [{"tag": "auto", "kind": "fallback", "members": [{"tunnel": "t-bbbbbb"}, {"tunnel": "t-aaaaaa"}]}],
        "ruleSets": [{"tag": "ads", "url": "https://example.com/a.srs", "format": "srs",
                      "updateInterval": "1d", "via": "t-cccccc"}]
    }))
}

/// What none but the data file may show.
pub(super) const SECRETS: [&str; 2] = ["s3cret", "4333-8444"];

/// A proxy with a subscription and pasted links, every secret of it one of
/// [`SECRETS`].
pub(super) fn proxy() -> Value {
    let vless = "vless://11111111-2222-4333-8444-555555555555@nl.example:443";
    json!({
        "id": "p1", "title": "Работа", "icon": "globe", "enabled": true, "pick": "manual",
        "uplink": "t-aaaaaa",
        "sources": [
            {"id": "s1", "subscription": {
                "url": "https://sub.example.org:8443/s3cret?token=s3cret", "profile": "happ",
                "headers": [{"name": "X-Key", "value": "s3cret"}], "hwid": "s3cret",
                "keep": [{"country": "NL"}, {"word": "fast"}], "drop": [{"server": "NL-2"}],
                "refreshHours": 24, "fetchedAt": 1798000000
            }, "nodes": [
                {"name": "NL-1", "item": {"link": format!("{vless}?security=tls&fp=qq#NL-1")}},
                {"name": "NL grpc", "item": {"link": format!("{vless}?type=grpc#NL grpc")}},
                {"name": "fast", "item": {"clash": {"name": "fast", "type": "Trojan",
                    "server": "192.0.2.7", "port": "443", "password": "s3cret"}}}
            ]},
            {"id": "s2", "subscription": null, "nodes": [
                {"name": "NL-1", "item": {"link": "hy2://s3cret@192.0.2.8:443#NL-1"}},
                {"name": "ss", "item": {"link": "ss://s3cret"}}
            ]}
        ],
        "disabled": [node_key("s2", "NL-1")], "chosen": node_key("s1", "fast")
    })
}

pub(super) fn read(proxy: Value) -> ProxyModel {
    serde_json::from_value(proxy).expect("a proxy")
}

pub(super) fn list(ranges: &[&str], omitted: u64) -> ListRanges {
    ListRanges {
        ranges: ranges.iter().map(|r| Net::parse(r).expect(r)).collect(),
        omitted,
    }
}

/// `count` single addresses from `first`, no two of which merge.
pub(super) fn scattered(first: u32, count: usize) -> ListRanges {
    let at = |i| Net::host(IpAddr::V4((first + 2 * i as u32).into()));
    ListRanges {
        ranges: (0..count).map(at).collect(),
        omitted: 0,
    }
}
