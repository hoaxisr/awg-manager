//! Карточка `freevpn` узнаёт о туннеле из цикла событий модуля.

mod common;

use awgm_proto::events::{CoreEvent, HookName};
use common::{H, recv_timeout};
use serde_json::{Value, json};
use tokio::sync::mpsc;

// B80. Мутации: не звать `card::on_event` в цикле событий; карточка на `iface.changed` → красный.
#[tokio::test]
async fn card_invalidated_on_a_tunnel_event() {
    let h = H::new("fv-card-loop").await;
    let mut t: Value =
        serde_json::from_str(include_str!("../../awgm-proto/testdata/tunnel.json")).unwrap();
    t["id"] = json!("t-aaaaaa");
    t["createdBy"] = json!("freevpn");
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
    // Дела модуля идут по очереди: всё о туннеле опубликовано раньше второго `iface.changed`.
    for _ in 0..2 {
        h.fake.emit(CoreEvent::IfaceChanged { id: "PPPoE0".into(), hook: HookName::IfLayerChanged });
    }
    let (mut cards, mut ifaces) = (Vec::new(), 0);
    while ifaces < 2 {
        let r = recv_timeout(&mut events, "инвалидации на события").await;
        let reason = r.body["reason"].as_str().unwrap_or_default().to_owned();
        ifaces += usize::from(reason == "iface_changed" && r.body["resource"] == "freevpn.state");
        if r.body["resource"] == "freevpn.card" {
            cards.push(reason);
        }
    }
    assert_eq!(cards, ["tunnel"]);
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}
