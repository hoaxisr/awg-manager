//! Connections of the router as what traffic is sent through (B89).

use super::*;

const WG: &str = "Wireguard0";
const WIFI: &str = "WifiMaster0/WifiStation0";

/// Everything that can name a connection, with two of them and a tunnel.
fn everywhere() -> Model {
    model(json!({
        "rules": [{"ipCidrs": ["203.0.113.0/24"], "target": {"iface": WG}},
                  {"domains": ["a.example"], "ruleSets": ["ads"], "target": {"group": "auto"}}],
        "groups": [{"tag": "auto", "kind": "selector",
                    "members": [{"iface": WIFI}, {"tunnel": "t-aaaaaa"}, {"iface": WG}]}],
        "ruleSets": [{"tag": "ads", "url": "https://e.example/a.srs", "format": "srs",
                      "updateInterval": null, "via": format!("iface:{WG}")}],
        "fallback": {"iface": WIFI}
    }))
}

// B89: an id is a string of the router, so its form is looked at. Mutations: no
// check; `/` or `.` refused; no limit of the length; a first character of any
// kind: red.
#[test]
fn b89_the_form_of_an_id() {
    let long = "W".repeat(64);
    for id in [WG, WIFI, "PPPoE0", "GigabitEthernet0/Vlan2.5", "a_b-c", &long] {
        let kept = serde_json::from_value::<Member>(json!({"iface": id})).expect(id);
        assert_eq!(serde_json::to_value(&kept).expect("serializes"), json!({"iface": id}));
        let tag = format!("iface:{id}");
        assert_eq!(kept.to_string(), tag);
        assert_eq!(tag.parse::<Exit>().map(Member::from), Ok(kept));
    }
    for id in ["", "0a", "/a", "../net", "a b", "a\"b", "a:b", "a\nb", "Б0", &"W".repeat(65)] {
        assert!(serde_json::from_value::<Member>(json!({"iface": id})).is_err(), "{id:?}");
        assert!(serde_json::from_value::<Exit>(json!(format!("iface:{id}"))).is_err(), "{id:?}");
    }
}

// B41, B89: a tunnel is written as before the connections of the router were
// there. Mutations: another form of a tunnel in `via` or `uplink`; the schema
// raised: red.
#[test]
fn b89_what_was_there_keeps_its_form() {
    let old = json!({
        "schema": 2,
        "model": serde_json::to_value(rich()).expect("serializes"),
        "proxies": [proxy()],
        "owned": {"tun": "OpkgTun0", "routes": [], "ntp": []},
        "choices": {"auto": {"tunnel": "t-bbbbbb"}}
    });
    assert_eq!(old["model"]["ruleSets"][0]["via"], "t-cccccc");
    assert_eq!(old["model"]["rules"][1]["target"], json!({"tunnel": "t-aaaaaa"}));
    let data: Data = serde_json::from_value(old.clone()).expect("reads");
    let mut written = serde_json::to_value(data).expect("serializes");
    assert_eq!(written["proxies"][0]["uplink"], "t-aaaaaa");
    written["proxies"] = old["proxies"].clone();
    assert_eq!(written, old);
    assert_eq!(SCHEMA, 2);

    let new = serde_json::to_value(everywhere()).expect("serializes");
    assert_eq!(new["ruleSets"][0]["via"], "iface:Wireguard0");
    assert_eq!(new["fallback"], json!({"iface": WIFI}));
}

// B47, B89: the one mechanism for both kinds: with a device it is bound to it,
// without one to the device that is not there. Mutations: a connection without a
// device left out, or sent direct; the id taken for the device: red.
#[test]
fn b47_b89_a_connection_is_bound_as_a_tunnel_is() {
    let yaml = |links: &[(&str, &str)]| render(&build(&everywhere(), links).expect("builds")).expect("renders");
    let bound = yaml(&[("iface:Wireguard0", "nwg0"), ("iface:WifiMaster0/WifiStation0", "apcli0"), ("t-aaaaaa", "opkgtun3")]);
    let client = |tag: &str, device: &str| {
        format!(
            "- client_group: \"via.{tag}\"\n  client_chains:\n    - chain:\n        - name: \"{tag}\"\n          \
             bind_interface: \"{device}\"\n          protocol: {{type: direct}}\n"
        )
    };
    for (tag, device) in [("t-aaaaaa", "opkgtun3"), ("iface:Wireguard0", "nwg0"), ("iface:WifiMaster0/WifiStation0", "apcli0")] {
        assert!(bound.contains(&client(tag, device)), "{bound}");
    }
    assert!(bound.contains("client_chain: {bind_interface: \"nwg0\", protocol"), "{bound}");
    assert!(bound.contains("{any_destination: true}\n      client_chain: \"via.iface:WifiMaster0/WifiStation0\""), "{bound}");

    // Without devices nothing but the devices changes.
    let mut lost = bound;
    for device in ["opkgtun3", "nwg0", "apcli0"] {
        lost = lost.replace(&format!("\"{device}\""), &format!("\"{NO_LINK}\""));
    }
    assert_eq!(yaml(&[]), lost);
}

// B71, B89: a proxy reached through a connection of the router: its nodes are
// bound to the device, and there are none without it. Mutation: the nodes stay
// without a device to go out through: red.
#[test]
fn b71_b89_a_proxy_is_reached_through_a_connection() {
    let mut proxy = proxy();
    proxy["uplink"] = json!("iface:PPPoE0");
    let proxies = [read(proxy)];
    let of = |links: &[(&str, &str)]| build_with(&model(json!({})), &proxies, links).expect("builds").proxies.remove(0);
    let with = of(&[("iface:PPPoE0", "ppp0")]);
    assert_eq!((with.uplink.as_deref(), with.nodes.is_empty()), (Some("ppp0"), false));
    let without = of(&[("t-aaaaaa", "opkgtun3")]);
    assert_eq!((without.uplink, without.nodes), (None, Vec::new()));
}

// B14: a tag of a group cannot be the name of a connection.
#[test]
fn b14_a_group_cannot_take_the_name_of_a_connection() {
    let group = json!([{"tag": "iface:Wireguard0", "kind": "selector", "members": [{"iface": WG}]}]);
    let refused = build(&model(json!({"groups": group})), &[]).expect_err("refused");
    assert_eq!(refused.field.as_deref(), Some("groups[0]"));
}
