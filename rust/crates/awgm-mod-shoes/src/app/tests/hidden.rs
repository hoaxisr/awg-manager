use serde_json::json;

use super::*;

// B87, P43, P45. Mutations: the manager not given the servers before shoes is
// asked; a failure said with them; the report with a name or a server of a
// proxy, a node or a subscription: red.
#[tokio::test]
async fn b87_neither_the_state_nor_the_report_names_a_server() {
    let mut h = H::holder().await;
    let nodes = json!([
        {"name": "Секретный узел", "item": {"link": "trojan://s3cretpass@hidden-node.example:443"}},
        {"name": "Второй", "item": {"link": "grpc://nothing"}},
    ]);
    let subscription = json!({"url": "https://sub-host.example/s?token=s3cret", "profile": "clash", "headers": [],
        "hwid": null, "keep": [], "drop": [], "refreshHours": 0, "fetchedAt": null});
    let source = json!({"id": "s1", "subscription": subscription, "nodes": nodes});
    let proxy = json!({"id": "p1", "title": "Моя подписка", "enabled": true, "pick": "manual", "uplink": null,
        "disabled": [], "sources": [source], "chosen": null});
    h.store_proxies(&model(json!({})), &[proxy], json!({}));
    std::fs::write(h.path("refuse"), "cannot reach hidden-node.example:443 (203.0.113.9:443) with s3cretpass\n")
        .expect("written");
    let m = h.started().await;
    let failed = h.state_where(|s| !s["lastError"].is_null()).await;
    let message = failed["lastError"]["message"].as_str().expect("a message");
    assert!(message.contains("cannot reach px.p1."), "{message}");

    let (status, report) = h.call("GET", awgm_proto::DIAGNOSTICS_PATH, "").await;
    assert_eq!(status, 200);
    assert_eq!(report["proxyCounts"], json!({"proxies": 1, "sources": 1, "nodes": {"trojan": 1, "other": 1},
        "unsupported": {"bad_link": 1}, "errors": {}}));
    let shown = report.to_string();
    for private in ["hidden-node", "sub-host", "s3cret", "203.0.113.9", "Секретный", "Второй", "Моя подписка"] {
        assert!(!shown.contains(private), "{private}: {shown}");
    }
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}
