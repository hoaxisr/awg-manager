//! `firc.groups` и `firc.policies` на сокете модуля: путь подключён и закрыт тем же гейтом пакета, что `/v1/*`.

use super::*;
use awgm_proto::testkit::FakeCore;

// Мутации: без гейта; маршрут не подключён.
#[tokio::test]
async fn shared_keys_need_a_ready_package() {
    let h = H::new("shared").await;
    let fircd = FakeCore::start(&h.fircd_sock()).await;
    fircd.rule("GET", "/api/v1/groups", 200, json!({"groups": []}));
    let keys = [("firc.groups", "groups"), ("firc.policies", "policies")].map(|(key, field)| (format!("{}/{key}", awgm_proto::SHARED_PATH), field));
    let m = h.started().await;
    for (path, _) in &keys {
        let (st, v) = h.call_at("GET", path, Some(VERSION), "").await;
        assert_eq!((st, v["code"].as_str()), (409, Some("firc.not_ready")), "{v}");
    }
    assert_eq!(fircd.requests().len(), 0, "пакета нет — fircd не спрашивают");
    // Владелец — пользователь: чтение открыто, как странице панели.
    ready_root(&h.root);
    for (path, field) in &keys {
        assert_eq!(h.call_at("GET", path, Some(VERSION), "").await, (200, json!({*field: []})));
    }
    assert_eq!(m.stop().await, exit::OK);
}
