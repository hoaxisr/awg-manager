//! Models the tests start from.

use super::*;

pub(super) fn model(changes: Value) -> Model {
    let mut value = serde_json::to_value(Model::default()).expect("serializes");
    for (key, change) in changes.as_object().expect("an object") {
        value[key] = change.clone();
    }
    serde_json::from_value(value).expect("a model")
}

pub(super) fn build(model: &Model, links: &[(&str, &str)]) -> Result<EngineConfig, Invalid> {
    let links = links
        .iter()
        .map(|(id, kernel)| (id.parse().expect("an id"), (*kernel).to_owned()))
        .collect();
    let (run, data) = (Path::new("/run/s"), Path::new("/opt/etc/s"));
    model.engine_config(&links, "opkgtun0", run, data, &Secret::new("k"))
}

pub(super) fn rich() -> Model {
    model(json!({
        "rules": [
            {"domainSuffixes": ["example.com"], "ruleSets": ["ads"], "target": "block"},
            {"ipCidrs": ["203.0.113.0/24"], "target": {"tunnel": "t-aaaaaa"}},
            {"sources": ["192.168.1.5"], "target": {"group": "auto"}}
        ],
        "groups": [{"tag": "auto", "kind": "fallback", "members": ["t-bbbbbb", "t-aaaaaa"]}],
        "ruleSets": [{"tag": "ads", "url": "https://example.com/a.srs", "format": "srs",
                      "updateInterval": "1d", "via": "t-cccccc"}],
        "fallback": {"tunnel": "t-dddddd"}
    }))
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
