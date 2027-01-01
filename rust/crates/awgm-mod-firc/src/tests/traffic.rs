//! `GET /traffic` на сокете модуля (B44): путь подключён, закрыт гейтом пакета и открыт только своему FIRC.

use super::*;
use awgm_proto::TRAFFIC_PATH;
use awgm_proto::testkit::FakeCore;

// Мутации: без гейта пакета; без проверки владельца; маршрут не подключён.
#[tokio::test]
async fn traffic_needs_own_firc() {
    let h = H::new("traffic").await;
    let fircd = FakeCore::start(&h.fircd_sock()).await;
    fircd.rule("GET", "/api/v1/tunnels", 200, json!({"tunnels": []}));
    let ask = || h.call_at("GET", TRAFFIC_PATH, Some(VERSION), "");
    let m = h.started().await;
    let (st, v) = ask().await;
    assert_eq!((st, v["code"].as_str()), (409, Some("firc.not_ready")), "{v}");
    ready_root(&h.root);
    let (st, v) = ask().await;
    assert_eq!((st, v["code"].as_str()), (409, Some("firc.owner_user")), "{v}");
    assert_eq!(fircd.requests().len(), 0, "fircd не спрашивают");
    assert_eq!(m.stop().await, exit::OK);

    h.owned_by_awgm();
    let m = h.started().await;
    assert_eq!(ask().await, (200, json!({"href": "/engine/firc/proxy", "lines": []})));
    assert_eq!(m.stop().await, exit::OK);
}
