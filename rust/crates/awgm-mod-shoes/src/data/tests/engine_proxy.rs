//! Proxies in the engine configuration (B34, B47, B71, B73).

use super::*;
use crate::link::node_key;

const LINKS: [(&str, &str); 1] = [("t-aaaaaa", "nwg0")];

/// The group shoes gets of `proxy` with these links.
fn group_of(proxy: &ProxyModel, links: &[(&str, &str)]) -> ProxyGroup {
    let config = build_with(&Model::default(), std::slice::from_ref(proxy), links).expect("builds");
    config.proxies.into_iter().next().expect("one")
}

fn keys(group: &ProxyGroup) -> Vec<&str> {
    group.nodes.iter().map(|node| node.key.as_str()).collect()
}

/// A proxy of pasted links, by name and address.
fn pasted(hosts: &[(&str, &str)]) -> ProxyModel {
    let node = |(name, host): &(&str, &str)| json!({"name": name, "item": {"link": format!("hy2://p@{host}:443")}});
    let nodes: Vec<Value> = hosts.iter().map(node).collect();
    read(json!({"id": "p1", "title": "P", "enabled": true, "pick": "first", "uplink": null, "disabled": [],
                "chosen": null, "sources": [{"id": "s1", "subscription": null, "nodes": nodes}]}))
}

// B71: the nodes that can be used, in the order of the user. Mutations: the
// disabled ones left in; the sources the other way round; one kind for another;
// no uplink: red.
#[test]
fn b71_the_usable_nodes_go_in_the_order_of_the_user() {
    let mut proxy = read(proxy());
    let (s1, s2) = ([node_key("s1", "NL-1"), node_key("s1", "fast")], node_key("s2", "NL-1"));
    // `NL grpc` and `ss` are not for shoes, and `NL-1` of `s2` is off.
    let group = group_of(&proxy, &LINKS);
    assert_eq!((group.id.as_str(), keys(&group)), ("p1", vec![s1[0].as_str(), &s1[1]]));
    assert_eq!((group.kind, group.uplink.as_deref()), (GroupKind::Selector, Some("nwg0")));
    assert_eq!((group.nodes[1].host.as_str(), group.nodes[1].port), ("192.0.2.7", 443));

    proxy.disabled.clear();
    proxy.sources.reverse();
    proxy.uplink = None;
    for (pick, kind) in [(PickModel::Fastest, GroupKind::UrlTest), (PickModel::First, GroupKind::Fallback)] {
        proxy.pick = pick;
        let group = group_of(&proxy, &[]);
        assert_eq!(keys(&group), [&s2, &s1[0], &s1[1]]);
        assert_eq!((group.kind, group.uplink), (kind, None));
    }
}

// B47: whatever a proxy cannot be used for, its group has no node, so it leads
// nowhere, and its other settings change nothing in it. Mutations: `enabled` not
// looked at; the nodes kept with a lost uplink, bound to nothing or to
// `awgm.nolink`; `pick` in a group without nodes: red.
#[test]
fn b47_a_proxy_that_cannot_be_used_leads_nowhere() {
    let whole = read(proxy());
    let nowhere = ProxyGroup { id: "p1".to_owned(), kind: GroupKind::Selector, uplink: None, nodes: Vec::new() };
    let off = ProxyModel { enabled: false, ..whole.clone() };
    assert_eq!(group_of(&off, &LINKS), nowhere);
    assert_eq!(group_of(&whole, &[]), nowhere);
    let mut none = ProxyModel { pick: PickModel::Fastest, ..whole };
    none.disabled.extend([node_key("s1", "NL-1"), node_key("s1", "fast")]);
    assert_eq!(group_of(&none, &LINKS), nowhere);

    let model = model(json!({"rules": [{"domains": ["a.example"], "target": {"proxy": "p1"}}]}));
    let yaml = render(&build_with(&model, &[off], &LINKS).expect("builds")).expect("renders");
    let nowhere = "- name: \"px.p1.none\"\n          bind_interface: \"awgm.nolink\"\n";
    assert!(yaml.contains(nowhere), "{yaml}");
    assert!(yaml.contains("{domain: [\"a.example\"]}\n      client_chain: \"px.p1\"\n"), "{yaml}");
}

// B71, B73: a server at an address of Fake DNS is left out, and the answer says
// why. shoes reads an IPv4 address inside an IPv6 one. Mutations: IPv4 alone,
// without `to_canonical`; the ranges of a Fake DNS that is off: red.
#[test]
fn b71_a_server_in_the_fake_range_is_left_out() {
    let hosts = [("v4", "198.18.0.1"), ("v6", "[fc00::1]"), ("mapped", "[::ffff:198.19.0.1]"),
                 ("out", "198.20.0.1"), ("name", "a.example")];
    let proxy = pasted(&hosts);
    let mut model = Model::default();
    let sent = |model: &Model| {
        let config = build_with(model, std::slice::from_ref(&proxy), &[]).expect("builds");
        config.proxies[0].nodes.iter().map(|node| node.host.clone()).collect::<Vec<_>>()
    };
    let told = |model: &Model| {
        let nodes = view(model, &proxy, &Seen::new()).nodes;
        nodes.iter().map(|node| serde_json::to_value(node.shown.unsupported).expect("serializes")).collect::<Vec<_>>()
    };
    assert_eq!(sent(&model), ["198.20.0.1", "a.example"]);
    let fake = json!("fake_range");
    assert_eq!(told(&model), [fake.clone(), fake.clone(), fake, Value::Null, Value::Null]);
    model.fake_ip.enabled = false;
    assert_eq!(sent(&model).len(), hosts.len());
    assert_eq!(told(&model), vec![Value::Null; hosts.len()]);
}

// B71: shoes refuses the whole file for a name that is there twice. Mutation:
// the second one written too: red.
#[test]
fn b71_a_node_that_is_there_twice_is_written_once() {
    let group = group_of(&pasted(&[("a", "a.example"), ("a", "b.example")]), &[]);
    assert_eq!(group.nodes.iter().map(|node| node.host.as_str()).collect::<Vec<_>>(), ["a.example"]);
}

// B10, B71: what a change of a proxy costs. Mutations: a node or a proxy that is
// off written; no uplink: red.
#[test]
fn b71_only_what_shoes_reads_is_a_reload() {
    let config = |proxy: Value, links: &[(&str, &str)]| {
        build_with(&Model::default(), &[read(proxy)], links).expect("builds")
    };
    let running = config(proxy(), &LINKS);
    let changed = |place: &str, value: Value| {
        let mut proxy = proxy();
        *proxy.pointer_mut(place).expect(place) = value;
        apply_kind(&running, &config(proxy, &LINKS))
    };
    let moved = json!({"link": "ss://aes-128-gcm:p@192.0.2.9:1"});
    for (place, value) in [
        ("/title", json!("Дом")),
        ("/icon", json!("home")),
        ("/chosen", json!(node_key("s1", "NL-1"))),
        ("/chosen", Value::Null),
        ("/sources/0/subscription/fetchedAt", json!(1799000000)),
        // Of nodes shoes does not get: another link, and off.
        ("/sources/1/nodes/0/item", moved.clone()),
        ("/disabled", json!([node_key("s2", "NL-1"), node_key("s1", "NL grpc")])),
    ] {
        assert_eq!(changed(place, value), Apply::Unchanged, "{place}");
    }
    for (place, value) in [
        ("/pick", json!("fastest")),
        ("/uplink", Value::Null),
        ("/enabled", json!(false)),
        ("/disabled", json!([])),
        ("/sources/0/nodes/0/item", moved),
        ("/sources/0/nodes", json!([])),
    ] {
        assert_eq!(changed(place, value), Apply::Reload, "{place}");
    }
    assert_eq!(apply_kind(&running, &config(proxy(), &[("t-aaaaaa", "nwg1")])), Apply::Reload);
}

// B34: tunnels and proxies in one order, and the tunnels of the state. Mutations:
// proxies after tunnels; uplinks left out: red.
#[test]
fn b34_a_group_holds_both_in_one_order() {
    let members = json!([{"proxy": "p1"}, {"tunnel": "t-bbbbbb"}]);
    let model = model(json!({
        "groups": [{"tag": "auto", "kind": "selector", "members": members}],
        "rules": [{"domains": ["a.example"], "target": {"proxy": "p1"}}]
    }));
    let proxies = [read(proxy())];
    let yaml = render(&build_with(&model, &proxies, &LINKS).expect("builds")).expect("renders");
    let group = "- client_group: \"auto\"\n  type: selector\n  client_chains:\n    - chain: \"px.p1\"\n    - chain: \"via.t-bbbbbb\"\n\n";
    assert!(yaml.contains(group), "{yaml}");
    assert!(yaml.contains("{domain: [\"a.example\"]}\n      client_chain: \"px.p1\"\n"), "{yaml}");
    let data = Data { model, proxies: proxies.to_vec(), ..Data::default() };
    let tunnels: Vec<String> = data.exits().iter().map(Exit::to_string).collect();
    assert_eq!(tunnels, ["t-aaaaaa", "t-bbbbbb"]);
}

// B71: the order the user made, for shoes and for the answer alike, whatever the
// pick. A key without a node stays. Mutations: one of the two not sorted; the
// others not as they came; sorted only when `pick` is `first`: red.
#[test]
fn b71_the_nodes_the_user_put_first_go_first() {
    let mut proxy = pasted(&[("a", "192.0.2.1"), ("b", "192.0.2.2"), ("c", "192.0.2.3")]);
    let key = |name| node_key("s1", name);
    proxy.order = vec![key("c"), key("gone"), key("b")];
    let want = [key("c"), key("b"), key("a")];
    for pick in [PickModel::First, PickModel::Manual] {
        proxy.pick = pick;
        assert_eq!(keys(&group_of(&proxy, &[])), want);
    }
    let shown = view(&Model::default(), &proxy, &Seen::new());
    assert_eq!(shown.nodes.iter().map(|node| node.key.clone()).collect::<Vec<_>>(), want);
    assert_eq!(shown.node_order, proxy.order);
}

// B74: the order is taken whole. Mutations: a key twice or of no node taken; a
// key that is gone kept when the user writes; refused though it was there
// before; an empty order in the file: red.
#[test]
fn b74_an_order_of_the_nodes() {
    let mut proxy = pasted(&[("a", "192.0.2.1"), ("b", "192.0.2.2")]);
    let key = |name| node_key("s1", name);
    assert!(serde_json::to_value(&proxy).expect("serializes").get("order").is_none());
    for (order, at) in [(vec![key("b"), key("b")], "nodeOrder[1]"), (vec![key("z")], "nodeOrder[0]")] {
        assert_eq!(proxy.pin(order).expect_err("refused").field.as_deref(), Some(at));
    }
    assert!(proxy.order.is_empty());
    proxy.order = vec![key("gone")];
    proxy.pin(vec![key("b"), key("gone")]).expect("taken");
    assert_eq!(proxy.order, [key("b")]);
}
