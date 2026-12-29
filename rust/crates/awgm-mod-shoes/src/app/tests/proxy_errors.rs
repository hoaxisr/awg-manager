//! What is said of a configuration that failed, once the proxies it was made of
//! are edited (B45).

use super::reload::tunnels_down;
use super::*;

/// shoes serving a model that sends the rest to the proxy `p1`.
async fn served() -> (H, Running) {
    let mut h = H::holder().await;
    let node = json!({"name": "a", "item": {"link": "trojan://p@a.example:443"}});
    let proxy = json!({"id": "p1", "title": "One", "enabled": true, "pick": "manual", "uplink": null,
        "sources": [{"id": "s1", "subscription": null, "nodes": [node]}], "disabled": [], "chosen": null});
    let data = json!({"schema": SCHEMA, "model": model(json!({"fallback": {"proxy": "p1"}})),
        "owned": {"tun": null, "routes": []}, "proxies": [proxy]});
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
    let m = h.started().await;
    h.served().await;
    (h, m)
}

/// A source that changes the configuration.
fn source(host: &str) -> Value {
    json!({"kind": "links", "text": format!("trojan://p@{host}.example:443#{host}")})
}

const SOURCES: &str = "proxies/p1/sources";

// Mutations: `failed` compared by the model alone; not told of other data that
// gives the same configuration: red.
#[tokio::test]
async fn b45_a_refusal_is_not_said_of_later_proxies() {
    let (mut h, m) = served().await;
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    assert_eq!(h.post(SOURCES, source("b")).await.0, 201);
    let refused = h.read_after_reload().await;
    assert_eq!(refused["lastError"]["code"], "shoes.refused", "{refused}");
    std::fs::remove_file(h.path("reject")).expect("removed");

    // A title is not in the configuration: the same one has still failed.
    h.changed_by("PUT", "proxies/p1", &json!({"title": "Uno"})).await;
    assert_eq!(h.get("state").await.1["lastError"], refused["lastError"]);
    assert_eq!(h.hups(), 1);

    h.heard().await;
    tunnels_down(&h);
    h.changed_by("POST", SOURCES, &source("c")).await;
    assert_eq!(h.get("state").await.1["lastError"]["code"], "shoes.core");
    assert_eq!(h.hups(), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// Mutation: the outcome of a reload compares the model alone: red.
#[tokio::test]
async fn b45_an_older_outcome_does_not_hide_why_proxies_were_not_sent() {
    let (mut h, m) = served().await;
    std::fs::write(h.path("waits"), "").expect("written");
    assert_eq!(h.post(SOURCES, source("b")).await.0, 201);
    h.read_after_reload().await;
    tunnels_down(&h);
    h.changed_by("POST", SOURCES, &source("c")).await;
    std::fs::remove_file(h.path("waits")).expect("removed");
    h.hup_read().await;
    assert_eq!(h.get("state").await.1["lastError"]["code"], "shoes.core");
    assert_eq!(m.stop().await, exit::OK);
}
