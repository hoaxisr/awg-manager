use awgm_proto::testkit::assert_card;
use serde_json::{Value, json};

use super::*;
use crate::api::{GroupNode, NodeNow, ProxyNodes, TunnelNode};
use crate::data::{GroupKindModel, ProxyModel};
use crate::manager::LastError;

fn serving() -> Snapshot {
    Snapshot { running: true, ready: true, ..Snapshot::default() }
}

fn failed(code: &'static str) -> Snapshot {
    let error = LastError { code, message: String::new(), rule_list: None };
    Snapshot { running: true, last_error: Some(error), ..Snapshot::default() }
}

/// A model of the groups, each with the tag as its title.
fn model(tags: &[&str]) -> Model {
    let group = |tag: &&str| json!({"tag": tag, "title": tag, "kind": "selector", "members": []});
    let groups = Value::Array(tags.iter().map(group).collect());
    Model { groups: serde_json::from_value(groups).expect("groups"), ..Model::default() }
}

fn found(tags: &[&str], now: Option<&str>, name: &str) -> NodesOut {
    let id = "t-aaaaaa".parse().expect("an id");
    NodesOut {
        tunnels: vec![TunnelNode { id, name: Some(name.to_owned()), delay_ms: Some(41) }],
        groups: tags
            .iter()
            .map(|tag| GroupNode {
                tag: (*tag).to_owned(),
                kind: GroupKindModel::Selector,
                now: now.map(str::to_owned),
                members: Vec::new(),
            })
            .collect(),
        proxies: Vec::new(),
    }
}

fn json_of(rows: Vec<Row>) -> Value {
    serde_json::to_value(Card { rows }).expect("serializes")
}

// B70. Mutations: a starting shoes said as working or broken; the lock of
// another service not looked at: red.
#[test]
fn card_words_of_the_state() {
    let word = |locked, s: &Snapshot| {
        let card = json_of(rows(true, locked, s, &Model::default(), &[], None));
        card["rows"][0]["value"]["ru"].clone()
    };
    let starting = Snapshot { starting: true, ..Snapshot::default() };
    assert_eq!(word(false, &serving()), "Работает");
    assert_eq!(word(false, &starting), "Запускается");
    assert_eq!(word(false, &failed("shoes.exited")), "Запускается");
    assert_eq!(word(false, &failed("shoes.config_rejected")), "Не работает");
    assert_eq!(word(false, &Snapshot::default()), "Не работает");
    assert_eq!(word(true, &serving()), "Не работает");
}

// B70. Mutations: a group without a server dropped; the delay of a tunnel
// without a connection shown; no row for the groups that do not fit: red.
#[test]
fn card_rows_of_the_groups() {
    let row = |model: &Model, nodes, s: &Snapshot| json_of(rows(true, false, s, model, &[], Some(nodes)));
    let one = model(&["a"]);
    let card = row(&one, found(&["a"], None, "x"), &serving());
    assert_eq!(card["rows"][2]["value"], "—");

    let mut lost = serving();
    lost.unavailable_tunnels = vec!["t-aaaaaa".parse().expect("an id")];
    let card = row(&one, found(&["a"], Some("t-aaaaaa"), "Германия"), &lost);
    assert_eq!(card["rows"][2]["value"], "Германия");

    let tags = ["a", "b", "c", "d", "e", "f", "g", "h"];
    let card = row(&model(&tags), found(&tags, Some("t-aaaaaa"), "x"), &serving());
    assert_eq!(card["rows"].as_array().map(Vec::len), Some(ROWS_MAX));
    assert_eq!(card["rows"][7], json!({"label": {"ru": "Ещё", "en": "More"}, "value": "3"}));

    // shoes did not tell its groups: the rows of the state stay.
    let card = json_of(rows(true, false, &serving(), &one, &[], None));
    assert_eq!(card["rows"].as_array().map(Vec::len), Some(2));
}

// B70. Mutation: the name or the title not cut before the delay is put after
// it: red.
#[test]
fn card_keeps_the_delay_after_a_long_name() {
    let long = "я".repeat(256);
    let model = model(&[long.as_str()]);
    let nodes = found(&[long.as_str()], Some("t-aaaaaa"), &long);
    let card = json_of(rows(true, false, &serving(), &model, &[], Some(nodes)));
    assert_card(&card, &[]);
    let value = card["rows"][2]["value"]["ru"].as_str().expect("text");
    assert!(value.ends_with("…, 41 мс"), "{value}");
}

// B70. Mutations: a proxy said by its id or with the names of shoes; the delay
// of another node: red.
#[test]
fn card_names_a_proxy_and_its_node() {
    let mut nodes = found(&["a", "b"], Some("p1"), "x");
    let node = |key: &str, name: &str, delay_ms| NodeNow { key: key.to_owned(), name: name.to_owned(), delay_ms, failed: false, udp: true };
    nodes.proxies = vec![ProxyNodes {
        id: "p1".to_owned(),
        name: "Подписка".to_owned(),
        now: Some("k2".to_owned()),
        udp_now: None,
        nodes: vec![node("k1", "DE", Some(10)), node("k2", "NL", Some(73))],
    }];
    nodes.groups[1].now = Some("p2".to_owned());
    nodes.proxies.push(ProxyNodes { id: "p2".to_owned(), name: "Пустая".to_owned(), now: None, udp_now: None, nodes: Vec::new() });
    let card = json_of(rows(true, false, &serving(), &model(&["a", "b"]), &[], Some(nodes)));
    assert_eq!(card["rows"][2]["value"], json!({"ru": "Подписка: NL, 73 мс", "en": "Подписка: NL, 73 ms"}));
    assert_eq!(card["rows"][3]["value"], "Пустая");
}

/// A proxy of one source with a node per name.
fn proxy(id: &str, title: &str, enabled: bool, names: &[&str]) -> ProxyModel {
    let node = |name: &&str| json!({"name": name, "item": {"link": "trojan://p@n.example:443"}});
    let nodes: Vec<Value> = names.iter().map(node).collect();
    serde_json::from_value(json!({"id": id, "title": title, "enabled": enabled, "pick": "manual", "uplink": null,
        "disabled": [], "sources": [{"id": "s1", "subscription": null, "nodes": nodes}], "chosen": null}))
    .expect("a proxy")
}

// B70, R105. Mutations: a proxy that is off or has no node said as working; the
// node of another proxy; the proxies after the groups; more than eight rows: red.
#[test]
fn card_rows_of_the_proxies() {
    let key = crate::link::node_key("s1", "NL");
    let proxies = [
        proxy("p1", "Подписка", true, &["NL"]),
        proxy("p2", "Выключенный", false, &["NL"]),
        proxy("p3", "Пустой", true, &[]),
        proxy("p4", "Молчит", true, &["NL"]),
    ];
    let mut nodes = found(&["a"], Some("t-aaaaaa"), "x");
    nodes.proxies = vec![ProxyNodes {
        id: "p1".to_owned(),
        name: "Подписка".to_owned(),
        now: Some(key.clone()),
        udp_now: None,
        nodes: vec![NodeNow { key, name: "NL".to_owned(), delay_ms: Some(73), failed: false, udp: true }],
    }];
    let card = json_of(rows(true, false, &serving(), &model(&["a"]), &proxies, Some(nodes)));
    assert_card(&card, &["n.example"]);
    let row = |n: usize| (card["rows"][n]["label"]["ru"].clone(), card["rows"][n]["value"].clone(), card["rows"][n]["tone"].clone());
    assert_eq!(row(2), (json!("Прокси «Подписка»"), json!({"ru": "NL, 73 мс", "en": "NL, 73 ms"}), Value::Null));
    assert_eq!(row(3), (json!("Прокси «Выключенный»"), json!({"ru": "Выключен", "en": "Off"}), json!("off")));
    assert_eq!(row(4), (json!("Прокси «Пустой»"), json!({"ru": "Нет узлов", "en": "No nodes"}), json!("warn")));
    assert_eq!(row(5), (json!("Прокси «Молчит»"), json!("—"), Value::Null));
    assert_eq!(row(6).0, "Группа «a»");

    let many: Vec<ProxyModel> = (0..9).map(|n| proxy(&format!("p{n}"), "x", true, &[])).collect();
    let card = json_of(rows(true, false, &serving(), &model(&["a"]), &many, Some(found(&["a"], None, "x"))));
    assert_eq!(card["rows"].as_array().map(Vec::len), Some(ROWS_MAX));
    assert_eq!(card["rows"][7]["value"], "5");
}
