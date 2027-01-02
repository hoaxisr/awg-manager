//! Разрыв соединения, которое несёт shoes (B103).

use super::shared::carries;
use super::*;

const CLOSE: &str = "connections/close";

fn ends(proto: &str, src: &str) -> Value {
    json!({"proto": proto, "src": src, "dst": "198.18.0.5:443"})
}

/// The ids shoes was told to end since the last look.
fn ended(h: &H) -> Vec<String> {
    let asked = h.controller.try_iter().filter_map(|(r, _)| r.strip_prefix("DELETE /connections/").map(str::to_owned));
    asked.collect()
}

// B103. Mutations: the protocol, the source or the destination not compared; only
// the first connection ended; a shoes that is off is a refusal; a shoes that does not
// answer is a success: red.
#[tokio::test]
async fn b103_a_connection_is_ended_in_shoes() {
    let mut h = H::holder().await;
    h.store(&sending(json!("block")));
    let m = h.started().await;
    h.serving().await;
    h.settled(1).await;
    let of_client = ends("tcp", "172.18.0.1:5");
    let (status, answer) = h.post(CLOSE, of_client.clone()).await;
    assert_eq!((status, &answer["code"]), (502, &json!("shoes.engine_error")));

    carries(&h, &[&["DIRECT"], &["DIRECT"]]);
    let mut elsewhere = of_client.clone();
    elsewhere["dst"] = json!("198.18.0.5:80");
    for other in [ends("udp", "172.18.0.1:5"), ends("tcp", "172.18.0.1:6"), ends("tcp", "172.18.0.2:5"), elsewhere] {
        assert_eq!(h.post(CLOSE, other.clone()).await.0, 204);
        assert_eq!(ended(&h), Vec::<String>::new(), "{other}");
    }
    assert_eq!(h.post(CLOSE, of_client.clone()).await.0, 204);
    assert_eq!(ended(&h), ["c0", "c1"]);

    for bad in [ends("icmp", "172.18.0.1:5"), ends("tcp", "172.18.0.1"), json!({})] {
        let (status, answer) = h.post(CLOSE, bad).await;
        assert_eq!((status, &answer["code"]), (400, &json!("invalid_body")));
    }

    assert_eq!(h.post("disable", Value::Null).await.0, 204);
    assert_eq!(h.post(CLOSE, of_client).await.0, 204);
    assert_eq!(ended(&h), Vec::<String>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B103: the client opens the connection anew at once, so the rules that were
// saved before go first. Mutation: the reload not waited for: red.
#[tokio::test]
async fn b103_a_connection_is_ended_after_the_reload_on_its_way() {
    let mut h = H::holder().await;
    h.store(&sending(json!("block")));
    let m = h.started().await;
    h.served().await;
    carries(&h, &[&["DIRECT"]]);
    std::fs::write(h.path("waits"), "").expect("written");
    h.reloaded(&model(json!({"rules": [{"domains": ["b.example"], "target": "block"}]}))).await;
    let client = h.ask("POST", CLOSE, &ends("tcp", "172.18.0.1:5"));
    h.heard().await;
    let early: Vec<_> = h.controller.try_iter().filter(|(r, _)| r == "GET /connections").collect();
    assert_eq!(early, []);

    std::fs::remove_file(h.path("waits")).expect("removed");
    h.signal(libc::SIGHUP);
    h.asked("DELETE /connections/c0").await;
    drop(client);
    assert_eq!(m.stop().await, exit::OK);
}
