//! What other modules read of shoes: its connections (B27).

use super::*;

async fn read(h: &H) -> (u16, Value) {
    h.call("GET", "/shared/shoes.connections", "").await
}

fn rules(texts: &[&str]) -> String {
    let rule = |text: &&str| json!({"payload": text, "shoes": {"inbound": "awgm.tun", "scope": "root"}});
    json!({"rules": texts.iter().map(rule).collect::<Vec<_>>()}).to_string()
}

/// A shoes with a connection of each chain, `c0` and on, all by its first rule
/// and between the same ends.
pub(super) fn carries(h: &H, chains: &[&[&str]]) {
    let metadata = json!({"network": "tcp", "sourceIP": "172.18.0.1", "sourcePort": "5", "host": "a.example",
                          "shoesOriginalDestination": "198.18.0.5:443"});
    let one = |(n, chain): (usize, &&[&str])| json!({"id": format!("c{n}"), "metadata": metadata, "chains": chain, "rulePayload": "one"});
    let all: Vec<Value> = chains.iter().enumerate().map(one).collect();
    std::fs::write(h.path("rules"), rules(&["private", "one", "any"])).expect("written");
    std::fs::write(h.path("connections"), json!({ "connections": all }).to_string()).expect("written");
}

// Mutations: a shoes that is off is a refusal, or is asked; the names of a saved model that
// shoes refused; the names kept when shoes stops; a shoes that does not answer
// gives an empty list: red.
#[tokio::test]
async fn b27_neighbours_read_the_connections_of_a_shoes_that_serves() {
    let mut h = H::holder().await;
    h.store(&sending(json!("block")));
    let m = h.started().await;
    h.serving().await;
    h.settled(1).await;
    assert_eq!(read(&h).await.0, 502);

    carries(&h, &[&["DIRECT"]]);
    let rest = json!({"ru": "Всё остальное", "en": "Everything else"});
    let flow = json!({"proto": "tcp", "src": "172.18.0.1:5", "dst": "198.18.0.5:443", "host": "a.example", "rule": 0, "exit": 0});
    let served = json!({"connections": [flow], "rules": ["a.example", rest], "exits": [{"name": {"ru": "Напрямую", "en": "Direct"}}]});
    assert_eq!(read(&h).await, (200, served.clone()));

    // shoes goes on with the model it has.
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    let other = model(json!({"rules": [{"domains": ["b.example"], "target": "block"}]}));
    assert_eq!(h.reloaded(&other).await["lastError"]["code"], "shoes.refused");
    assert_eq!(read(&h).await, (200, served));

    assert_eq!(h.post("disable", Value::Null).await.0, 204);
    while h.controller.try_recv().is_ok() {}
    assert_eq!(read(&h).await, (200, json!({"connections": [], "rules": [], "exits": []})));
    assert!(h.controller.try_recv().is_err(), "shoes was asked");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B27. Mutations: a node called by the name shoes has for it, or a tunnel by its
// id; the group or the proxy lost; the group shoes has around a tunnel told; a
// nameless node called by its address; a group without a title lost; an exit that
// is no more told as it is, or the sites lost with it: red.
#[tokio::test]
async fn b27_a_connection_has_the_names_of_its_way() {
    let mut h = H::holder().await;
    let groups = json!([
        {"tag": "g1", "title": "Кино", "kind": "fallback", "members": [{"proxy": "p1"}, {"tunnel": "t-aaaaaa"}]},
        {"tag": "g2", "kind": "selector", "members": [{"iface": "Wireguard0"}]},
    ]);
    let mut proxy = proxy("p1", "fastest", &["Нидерланды 1"]);
    proxy["title"] = json!("Мой VPN");
    let nameless = json!({"name": "nl.example:443", "item": {"link": "trojan://p@nl.example:443"}});
    proxy["sources"][0]["nodes"].as_array_mut().expect("nodes").push(nameless);
    proxy["sources"][0]["nodes"][0]["item"]["link"] = json!("trojan://p@n.example:443");
    router_ifaces::router(&h, &[router_ifaces::conn("Wireguard0", Some("nwg0"), json!({"description": "Офис"}))]);
    router_ifaces::device(&h, "nwg0", "0x10d1");
    h.store_proxies(&model(json!({"groups": groups})), &[proxy], json!({}));
    let m = h.started().await;
    h.serving().await;

    let node = |name: &str| format!("px.p1.{}", crate::link::node_key("s1", name));
    let (named, nameless) = (node("Нидерланды 1"), node("nl.example:443"));
    carries(&h, &[
        &[&named, "px.p1", "g1"],
        &[&nameless, "px.p1"],
        &["t-aaaaaa", "via.t-aaaaaa"],
        &["t-aaaaaa", "via.t-aaaaaa", "g1"],
        &["iface:Wireguard0", "via.iface:Wireguard0", "g2"],
        &["t-bbbbbb", "via.t-bbbbbb"],
        &["px.p1.none", "px.p1"],
    ]);
    let (status, got) = read(&h).await;
    assert_eq!(status, 200, "{got}");
    assert_eq!(got["exits"], json!([
        {"name": "Нидерланды 1", "groups": ["Мой VPN", "Кино"]},
        {"name": "Мой VPN"},
        {"name": "name of t-aaaaaa"},
        {"name": "name of t-aaaaaa", "groups": ["Кино"]},
        {"name": "Офис", "groups": ["g2"]},
        null,
        null,
    ]));
    assert_eq!(got["connections"].as_array().expect("a list").len(), 7);

    // Without the tunnels the rest is there.
    h.fake.rule("GET", "/tunnels", 500, json!({"code": "internal", "message": "x"}));
    let got = read(&h).await.1;
    assert_eq!(got["exits"][0]["name"], "Нидерланды 1");
    assert_eq!(got["exits"][2], Value::Null);
    assert_eq!(m.stop().await, exit::OK);
}
