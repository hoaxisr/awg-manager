//! Одно значение в одно правило (B101).

use super::*;

const PATH: &str = "model/rule-match";

/// Правило стенда — `203.0.113.0/24` в туннель.
fn rule(h: &H) -> Value {
    h.data()["model"]["rules"][0].clone()
}

fn ask(h: &H, value: Value) -> Value {
    with(json!({"index": 0, "expected": rule(h)}), value)
}

// B101: a name and a range are added and answered with the model; what the
// rule has is not added again.
#[tokio::test]
async fn b101_a_value_is_added_once() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    assert_eq!(h.put_model(&one_rule()).await.0, 204);
    let body = ask(&h, json!({"domainSuffix": "video.example.com"}));
    let (status, model) = h.post(PATH, body).await;
    assert_eq!(status, 200, "{model}");
    assert_eq!(model, h.data()["model"]);
    let body = ask(&h, json!({"domainSuffix": "Video.Example.com"}));
    assert_eq!(h.post(PATH, body).await.0, 200);
    let body = ask(&h, json!({"ipCidr": "198.51.100.7/32"}));
    assert_eq!(h.post(PATH, body).await.0, 200);
    let body = ask(&h, json!({"ipCidr": "198.51.100.7"}));
    assert_eq!(h.post(PATH, body).await.0, 200);
    assert_eq!(rule(&h)["domainSuffixes"], json!(["video.example.com"]));
    assert_eq!(rule(&h)["ipCidrs"], json!(["203.0.113.0/24", "198.51.100.7/32"]));
    assert_eq!(m.stop().await, exit::OK);
}

// B101, B42: what is refused leaves the file as it was.
#[tokio::test]
async fn b101_what_is_refused_is_not_written() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    assert_eq!(h.put_model(&one_rule()).await.0, 204);
    let kept = h.data()["model"].clone();
    let name = json!({"domainSuffix": "a.example"});
    let stale = with(ask(&h, name.clone()), json!({"expected": {"target": "block"}}));
    let gone = with(ask(&h, name.clone()), json!({"index": 1}));
    let both = ask(&h, json!({"domainSuffix": "a.example", "ipCidr": "198.51.100.7/32"}));
    let neither = ask(&h, json!({}));
    let bad = ask(&h, json!({"domainSuffix": "not a name"}));
    for (body, status, code) in [
        (stale, 409, "shoes.rules_changed"),
        (gone, 409, "shoes.rules_changed"),
        (both, 400, "invalid_body"),
        (neither, 400, "invalid_body"),
        (bad, 400, "shoes.invalid_model"),
    ] {
        let (got, answer) = h.post(PATH, body).await;
        assert_eq!((got, &answer["code"]), (status, &json!(code)), "{answer}");
        assert_eq!(h.data()["model"], kept);
    }
    // Every QUIC flow: one name would leave it that name only.
    let all = model(json!({"rules": [{"quic": true, "target": {"tunnel": "t-aaaaaa"}}]}));
    assert_eq!(h.put_model(&all).await.0, 204);
    let (got, answer) = h.post(PATH, ask(&h, name)).await;
    assert_eq!((got, &answer["code"]), (400, &json!("shoes.rule_takes_all")), "{answer}");
    assert_eq!(h.data()["model"], h.get("model").await.1);
    assert_eq!(rule(&h).get("domainSuffixes"), Some(&json!([])));
    assert_eq!(m.stop().await, exit::OK);
}

// B101: a `PUT` that is being checked goes first; what was asked about the rule
// before it is refused, and the `PUT` is not undone.
#[tokio::test]
async fn b101_a_model_written_meanwhile_is_not_overwritten() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    assert_eq!(h.put_model(&one_rule()).await.0, 204);
    let body = ask(&h, json!({"domainSuffix": "a.example"}));
    let mut next = one_rule();
    next["rules"][0]["ipCidrs"] = json!(["192.0.2.0/24"]);
    std::fs::write(h.path("pause"), "").expect("written");
    let put = h.ask("PUT", "model", &next);
    while !h.path("paused").exists() {
        tokio::task::yield_now().await;
    }
    let mut asked = h.hits("GET", "/tunnels");
    let client = h.ask("POST", PATH, &body);
    // It has read the model and waits for the check.
    asked.recv().await.expect("the tunnels are read");
    assert_eq!(h.get("state").await.0, 200);
    std::fs::remove_file(h.path("paused")).expect("removed");
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(rule(&h)["ipCidrs"], json!(["192.0.2.0/24"]));
    assert_eq!(rule(&h)["domainSuffixes"], json!([]));
    drop((put, client));
}
