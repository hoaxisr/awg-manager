use awgm_proto::testkit::assert_card;
use serde_json::{Value, json};

use super::{H, Running, model, one_rule};

fn row(ru: &str, en: &str, value: Value) -> Value {
    json!({"label": {"ru": ru, "en": en}, "value": value})
}

fn state(ru: &str, en: &str, tone: &str) -> Value {
    let mut row = row("Состояние", "Status", json!({"ru": ru, "en": en}));
    row["tone"] = json!(tone);
    row
}

/// Routing that works, with a rule and a group under a name.
async fn working() -> (H, Running) {
    let mut h = H::holder().await;
    let mut set = one_rule();
    set["groups"] = json!([{"tag": "auto", "title": "Быстрые", "kind": "selector", "members": ["t-aaaaaa", "t-bbbbbb"]}]);
    h.store(&set);
    let m = h.started().await;
    h.serving().await;
    (h, m)
}

async fn card(h: &H) -> Value {
    let (status, card) = h.get("card").await;
    assert_eq!(status, 200, "{card}");
    card
}

// Mutations: the title of a group not shown; the delay lost; no row of rules: red.
#[tokio::test]
async fn card_shape() {
    let (h, m) = working().await;
    let want = json!({"rows": [
        state("Работает", "Working", "ok"),
        row("Правил", "Rules", json!("1")),
        {"label": {"ru": "Группа «Быстрые»", "en": "Group “Быстрые”"}, "value": {"ru": "name of t-aaaaaa, 41 мс", "en": "name of t-aaaaaa, 41 ms"}},
    ]});
    assert_eq!(card(&h).await, want);
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// Mutation: the rows of an engine that is off are asked for all the same: red.
#[tokio::test]
async fn card_engine_off_is_one_row() {
    let h = H::new().await;
    h.store(&model(json!({"groups": [{"tag": "auto", "kind": "selector", "members": ["t-aaaaaa"]}]})));
    let m = h.started().await;
    assert_eq!(card(&h).await, json!({"rows": [state("Выключена", "Off", "off")]}));
    assert!(h.controller.try_recv().is_err(), "shoes was asked");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// Mutation: a field of the tunnel or the secret of the controller in a row: red.
#[tokio::test]
async fn card_carries_no_secrets() {
    let (h, m) = working().await;
    let tunnel: Value = serde_json::from_str(include_str!("../../awgm-proto/testdata/tunnel.json")).expect("json");
    let text = |v: &Value| v.as_str().expect("text").to_owned();
    let yaml = h.yaml();
    let secret = yaml.split("secret: ").nth(1).and_then(|s| s.lines().next()).expect("a secret");
    let secrets = [
        secret.trim_matches('"').to_owned(),
        text(&tunnel["peer"]["publicKey"]),
        text(&tunnel["peer"]["endpoint"]),
        text(&tunnel["interface"]["addresses"][0]),
        "203.0.113.0".to_owned(),
    ];
    assert_card(&card(&h).await, &secrets.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// Mutations: the manager publishes the state only; a saved model and a change of
// a tunnel do not publish the card: red.
#[tokio::test]
async fn card_invalidated_on_change() {
    let (h, m) = working().await;
    let mut posted = h.hits("POST", "/events");
    let mut published = async |what: &str| {
        let wait = async { while posted.recv().await.expect("runs").body["resource"] != "shoes.card" {} };
        tokio::time::timeout(std::time::Duration::from_secs(30), wait)
            .await
            .unwrap_or_else(|_| panic!("no card after {what}"));
        while posted.try_recv().is_ok() {}
    };
    // A choice sends the manager no command: only the API says it.
    assert_eq!(h.post("select", json!({"group": "auto", "tunnel": "t-bbbbbb"})).await.0, 204);
    published("a choice").await;
    // A title alone changes nothing for shoes: only the saved model says it.
    let mut titled = h.get("model").await.1;
    titled["groups"][0]["title"] = json!("Другая");
    assert_eq!(h.put_model(&titled).await.0, 204);
    published("a saved model").await;
    h.fake.emit(awgm_proto::events::CoreEvent::TunnelChanged { id: "t-aaaaaa".parse().expect("an id") });
    published("a change of a tunnel").await;
    assert_eq!(h.call("POST", "disable", Some(awgm_proto::VERSION), "").await.0, 204);
    published("a command").await;
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}
