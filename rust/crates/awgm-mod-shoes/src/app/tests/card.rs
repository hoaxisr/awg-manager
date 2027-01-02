use awgm_proto::testkit::assert_card;
use serde_json::{Value, json};

use super::{H, Running, members, model, one_rule};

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
    set["groups"] = json!([{"tag": "auto", "title": "Быстрые", "kind": "selector", "members": members(&["t-aaaaaa", "t-bbbbbb"])}]);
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

// B70. Mutations: the rows of an engine that is off are asked for all the same; a
// tunnel publishes the card while shoes does not serve: red.
#[tokio::test]
async fn card_engine_off_is_one_row() {
    let h = H::new().await;
    h.store(&model(json!({"groups": [{"tag": "auto", "kind": "selector", "members": members(&["t-aaaaaa"])}]})));
    let m = h.started().await;
    assert_eq!(card(&h).await, json!({"rows": [state("Выключена", "Off", "off")]}));
    assert!(h.controller.try_recv().is_err(), "shoes was asked");

    // Nor does a tunnel of the model change what is shown.
    let mut posted = h.rig.hits("POST", "/events");
    quiet(&mut posted).await;
    h.fake.emit(changed("t-aaaaaa"));
    assert_eq!(cards(&quiet(&mut posted).await), 0);
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// Mutation: a field of the tunnel or the secret of the controller in a row: red.
#[tokio::test]
async fn card_carries_no_secrets() {
    let (h, m) = working().await;
    let tunnel: Value = serde_json::from_str(include_str!("../../../../awgm-proto/testdata/tunnel.json")).expect("json");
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

/// What is published until nothing is for half a second: the resources.
pub(super) async fn quiet(posted: &mut tokio::sync::mpsc::UnboundedReceiver<awgm_proto::testkit::Recorded>) -> Vec<Value> {
    let mut told = Vec::new();
    let silence = std::time::Duration::from_millis(500);
    while let Ok(Some(event)) = tokio::time::timeout(silence, posted.recv()).await {
        told.push(event.body["resource"].clone());
    }
    told
}

pub(super) fn cards(told: &[Value]) -> usize {
    told.iter().filter(|r| *r == "shoes.card").count()
}

pub(super) fn changed(id: &str) -> awgm_proto::events::CoreEvent {
    awgm_proto::events::CoreEvent::TunnelChanged { id: id.parse().expect("an id") }
}

// B70. Mutations: a saved model, a choice, a tunnel or a command does not
// publish the card; a tunnel of no model publishes it: the count is wrong.
#[tokio::test]
async fn card_invalidated_on_change() {
    let (h, m) = working().await;
    let mut posted = h.rig.hits("POST", "/events");
    // The start still tells of itself.
    quiet(&mut posted).await;

    // A choice sends the manager no command: only the API says it.
    assert_eq!(h.post("select", json!({"group": "auto", "tunnel": "t-bbbbbb"})).await.0, 204);
    assert_eq!(cards(&quiet(&mut posted).await), 1, "a choice");
    // A title alone changes nothing for shoes: only the saved model says it.
    let mut titled = h.get("model").await.1;
    titled["groups"][0]["title"] = json!("Другая");
    assert_eq!(h.put_model(&titled).await.0, 204);
    assert_eq!(cards(&quiet(&mut posted).await), 1, "a saved model");
    h.fake.emit(changed("t-ffffff"));
    assert_eq!(cards(&quiet(&mut posted).await), 0, "a tunnel of no model");
    h.fake.emit(changed("t-aaaaaa"));
    assert_eq!(cards(&quiet(&mut posted).await), 1, "a tunnel of the model");
    assert_eq!(h.call("POST", "/api/m/shoes/disable", "").await.0, 204);
    assert_eq!(cards(&quiet(&mut posted).await), 1, "a command");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B70. Mutations: the card waits for shoes as long as the other requests do;
// it fails with shoes: red.
#[tokio::test]
async fn card_without_the_groups_of_a_silent_or_broken_shoes() {
    let (h, m) = working().await;
    let socket = h.path("run/clash.sock");
    for silent in [true, false] {
        std::fs::remove_file(&socket).expect("removed");
        let listener = std::os::unix::net::UnixListener::bind(&socket).expect("bound");
        // Takes the connections; keeps them without a word, or drops them.
        std::thread::spawn(move || {
            let mut kept = Vec::new();
            for stream in listener.incoming() {
                if silent {
                    kept.push(stream);
                }
            }
        });
        let asked = std::time::Instant::now();
        let card = card(&h).await;
        assert!(asked.elapsed() < std::time::Duration::from_secs(4), "{:?}", asked.elapsed());
        assert_eq!(card["rows"].as_array().map(Vec::len), Some(2), "{card}");
    }
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}
