//! Модели, туннели и интерфейсы, из которых собирают сценарий.

use super::*;

pub(super) fn iface(description: &str) -> Value {
    json!({"id": "OpkgTun0", "type": "OpkgTun", "description": description, "state": "up",
           "linkUp": true, "conf": "running", "address": "172.18.0.1", "kernel": "opkgtun0"})
}

/// The tunnel of `MODULES.md` §1 under these ids, each with this kernel device.
pub(super) fn tunnels(list: &[(&str, Option<&str>)]) -> Value {
    let base: Value =
        serde_json::from_str(include_str!("../../../../awgm-proto/testdata/tunnel.json")).expect("json");
    Value::Array(
        list.iter()
            .map(|(id, kernel)| {
                let mut t = base.clone();
                t["id"] = json!(id);
                t["name"] = json!(format!("name of {id}"));
                t["link"] = kernel.map_or(Value::Null, |k| json!({"ndms": "X", "kernel": k}));
                t
            })
            .collect(),
    )
}

pub(super) fn model(changes: Value) -> Value {
    with(serde_json::to_value(crate::data::Model::default()).expect("serializes"), changes)
}

/// `value` with the fields of `changes` for its own.
pub(super) fn with(mut value: Value, changes: Value) -> Value {
    for (key, change) in changes.as_object().expect("an object") {
        value[key] = change.clone();
    }
    value
}

/// A proxy of pasted links: a trojan node at `<name>.example` for each name.
pub(super) fn proxy(id: &str, pick: &str, names: &[&str]) -> Value {
    let node = |name: &&str| json!({"name": name, "item": {"link": format!("trojan://p@{name}.example:443")}});
    let nodes: Vec<Value> = names.iter().map(node).collect();
    json!({"id": id, "title": id, "enabled": true, "pick": pick, "uplink": null, "disabled": [],
           "sources": [{"id": "s1", "subscription": null, "nodes": nodes}], "chosen": null})
}

/// Tunnels as the members of a group.
pub(super) fn members(ids: &[&str]) -> Value {
    ids.iter().map(|id| json!({ "tunnel": id })).collect()
}

pub(super) fn one_rule() -> Value {
    model(json!({"rules": [{"ipCidrs": ["203.0.113.0/24"], "target": {"tunnel": "t-aaaaaa"}}]}))
}

/// The default model with one name sent to `target`; no address, so no route.
pub(super) fn sending(target: Value) -> Value {
    model(json!({"rules": [{"domains": ["a.example"], "target": target}]}))
}

pub(super) fn alive(pid: &str) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(pid.parse().expect("a pid"), 0) == 0 }
}

pub(super) fn right_time() -> (SystemTime, Instant) {
    (SystemTime::now(), Instant::now())
}

/// A rule that sends the list `ads` into a tunnel, with a rule by address.
pub(super) fn one_list() -> Value {
    model(json!({
        "ruleSets": [{"tag": "ads", "url": "https://lists.example/a.srs", "format": "srs",
                      "updateInterval": null, "via": null}],
        "rules": [{"ipCidrs": ["203.0.113.0/24"], "ruleSets": ["ads"],
                   "target": {"tunnel": "t-aaaaaa"}}],
        "fakeIp": {"enabled": false, "ipv4Range": "198.18.0.0/15", "ipv6Range": null}
    }))
}

pub(super) fn ranges(list: &[&str]) -> Vec<String> {
    list.iter().map(|r| (*r).to_owned()).collect()
}

pub(super) const C: &str = "255.255.255.0";

/// The time servers of B68 in their order: the two addresses, then the names of
/// the router itself.
pub(super) const NTP: [&str; 4] = [
    "89.109.251.21",
    "194.190.168.1",
    "1.ntp.keenetic.ru",
    "2.ntp.keenetic.ru",
];

/// [`one_list`] with other addresses and without its list.
pub(super) fn no_list() -> Value {
    let mut other = one_list();
    other["rules"][0]["ipCidrs"] = json!(["198.51.100.0/24"]);
    other["rules"][0]["ruleSets"] = json!([]);
    other["ruleSets"] = json!([]);
    other
}

pub(super) const REJECTED: &str = "Reload rejected; current servers retained: x\n";

/// [`one_rule`] with other addresses.
pub(super) fn other_rule() -> Value {
    let mut other = one_rule();
    other["rules"][0]["ipCidrs"] = json!(["198.51.100.0/24"]);
    other
}
