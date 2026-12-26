//! Карточка `freevpn` узнаёт о туннеле из цикла событий модуля.

mod common;

use awgm_proto::events::CoreEvent;
use common::{H, recv_timeout};
use tokio::sync::mpsc;
use serde_json::{Value, json};

// Мутация: не звать `card::on_event` в цикле событий → красный.
#[tokio::test]
async fn card_invalidated_on_a_tunnel_event() {
    let h = H::new("fv-card-loop").await;
    let mut t: Value =
        serde_json::from_str(include_str!("../../awgm-proto/testdata/tunnel.json")).unwrap();
    t["id"] = json!("t-aaaaaa");
    h.fake.rule("GET", "/tunnels", 200, json!([t]));
    let data = json!({"schema": 1, "owned": ["t-aaaaaa"]});
    std::fs::write(h.data(), serde_json::to_vec(&data).unwrap()).unwrap();
    let m = h.started().await;
    // Мимо `hits`: он карточку не отдаёт.
    let (tx, mut events) = mpsc::unbounded_channel();
    h.fake.on("POST", "/events", move |r| {
        let _ = tx.send(r.clone());
    });
    h.fake.emit(CoreEvent::TunnelChanged { id: "t-aaaaaa".parse().unwrap() });
    loop {
        let r = recv_timeout(&mut events, "карточка на событие туннеля").await;
        if r.body["resource"] == "freevpn.card" && r.body["reason"] == "tunnel" {
            break;
        }
    }
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}
