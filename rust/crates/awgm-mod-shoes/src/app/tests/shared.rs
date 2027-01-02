//! What other modules read of shoes: its connections (B27).

use super::*;

async fn read(h: &H) -> (u16, Value) {
    h.call("GET", "/shared/shoes.connections", "").await
}

fn rules(texts: &[&str]) -> String {
    let rule = |text: &&str| json!({"payload": text, "shoes": {"inbound": "awgm.tun", "scope": "root"}});
    json!({"rules": texts.iter().map(rule).collect::<Vec<_>>()}).to_string()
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

    let metadata = json!({"network": "tcp", "sourceIP": "172.18.0.1", "sourcePort": "5", "host": "a.example",
                          "shoesOriginalDestination": "198.18.0.5:443"});
    let one = json!({"metadata": metadata, "rulePayload": "one"});
    std::fs::write(h.path("rules"), rules(&["private", "one", "any"])).expect("written");
    std::fs::write(h.path("connections"), json!({"connections": [one]}).to_string()).expect("written");
    let rest = json!({"ru": "Всё остальное", "en": "Everything else"});
    let flow = json!({"proto": "tcp", "src": "172.18.0.1:5", "dst": "198.18.0.5:443", "host": "a.example", "rule": 0});
    let served = json!({"connections": [flow], "rules": ["a.example", rest]});
    assert_eq!(read(&h).await, (200, served.clone()));

    // shoes goes on with the model it has.
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    let other = model(json!({"rules": [{"domains": ["b.example"], "target": "block"}]}));
    assert_eq!(h.reloaded(&other).await["lastError"]["code"], "shoes.refused");
    assert_eq!(read(&h).await, (200, served));

    assert_eq!(h.post("disable", Value::Null).await.0, 204);
    while h.controller.try_recv().is_ok() {}
    assert_eq!(read(&h).await, (200, json!({"connections": [], "rules": []})));
    assert!(h.controller.try_recv().is_err(), "shoes was asked");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}
