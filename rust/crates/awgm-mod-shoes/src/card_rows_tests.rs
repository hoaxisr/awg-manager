use awgm_proto::testkit::assert_card;
use serde_json::{Value, json};

use super::*;
use crate::api::{GroupNode, TunnelNode};
use crate::data::GroupKindModel;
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
        let card = json_of(rows(true, locked, s, &Model::default(), None));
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
    let row = |model: &Model, nodes, s: &Snapshot| json_of(rows(true, false, s, model, Some(nodes)));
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
    let card = json_of(rows(true, false, &serving(), &one, None));
    assert_eq!(card["rows"].as_array().map(Vec::len), Some(2));
}

// B70. Mutation: the name or the title not cut before the delay is put after
// it: red.
#[test]
fn card_keeps_the_delay_after_a_long_name() {
    let long = "я".repeat(256);
    let model = model(&[long.as_str()]);
    let nodes = found(&[long.as_str()], Some("t-aaaaaa"), &long);
    let card = json_of(rows(true, false, &serving(), &model, Some(nodes)));
    assert_card(&card, &[]);
    let value = card["rows"][2]["value"]["ru"].as_str().expect("text");
    assert!(value.ends_with("…, 41 мс"), "{value}");
}
