//! Каркас, старт и события.

use super::*;
use crate::fixtures::{ours, owned, second, server};
use crate::testrig::Keenetic;
use awgm_devkit::rig::Rig;
use awgm_devkit::wired::{foreign_core, manifest, refuses_bad_data, wired};
use awgm_proto::manifest::Capability;
use serde_json::{Value, json};

async fn rig(name: &str) -> Rig {
    Rig::new(name, NAME).await
}

fn file(server: Value) -> String {
    json!({"schema": 1, "servers": [server], "owned": {"s-0a1b2c3d": owned("Wireguard2", "nwg3")}}).to_string()
}

// Каркас подключён. Мутация: `life` заменить на `std::future::pending` → нет `ready`.
#[tokio::test]
async fn awgserver_is_wired() {
    wired(async || rig("wired").await, run, api::SERVERS_PATH).await;
}

// Мутация: `api::router` без `routes::same_version` → красный.
#[tokio::test]
async fn awgserver_refuses_a_foreign_core() {
    let h = Keenetic::new("version", vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1")]).await;
    let h = h.with(json!([server()]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
    let new = json!({"name": "Дача", "mode": "2.0", "address": "10.10.0.1", "prefix": 24, "port": 51821}).to_string();
    let writes = [
        ("POST", api::SERVERS_PATH, new.as_str()),
        ("DELETE", "/api/m/awgserver/servers/s-0a1b2c3d", ""),
        ("POST", "/api/m/awgserver/servers/s-0a1b2c3d/start", ""),
        ("POST", "/api/m/awgserver/servers/s-0a1b2c3d/stop", ""),
    ];
    foreign_core(&h.rig, h.rig.started(run).await, api::SERVERS_PATH, &writes).await;
}

// B27, L1: сирота снята вместе с привязками до `ready`; сервер с записью и чужой интерфейс не тронуты.
// Мутации: `sweep` после `ready`; сиротой считается любой наш интерфейс; привязки сироты не снимаются: красный.
#[tokio::test]
async fn awgserver_b27_removes_orphans_before_ready() {
    let ifaces = vec![
        ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1"),
        ours("Wireguard3", "Старый", "s-00000009", "10.7.0.1"),
        crate::fixtures::iface("Wireguard4", "Wireguard", "VPN", "10.6.0.1", "255.255.255.0"),
    ];
    let h = Keenetic::new("orphan", ifaces).await.with(json!([server()]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
    let m = h.rig.started(run).await;
    let writes = h.writes();
    assert!(writes.len() == 2 && writes[0].contains("Wireguard3") && writes[1] == "DELETE /ndms/interfaces/Wireguard3", "{writes:?}");
    let requests = h.rig.requests();
    let at = |r: &str| requests.iter().position(|q| q == r).unwrap();
    assert!(at("DELETE /ndms/interfaces/Wireguard3") < at("POST /ready"), "{requests:?}");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B3, L7: сервера из файла на роутере нет — старт его не создаёт. Отказ снять сироту или прочитать список
// старту не мешает. Мутации: сервер создаётся; отказ чтения — выход модуля: красный.
#[tokio::test]
async fn awgserver_b3_start_creates_nothing() {
    let h = Keenetic::new("absent", vec![ours("Wireguard3", "Старый", "s-00000009", "10.7.0.1")]).await;
    let h = h.with(json!([server()]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
    h.stand().refuse = Some(("DELETE", 502));
    let m = h.rig.started(run).await;
    assert!(h.writes().iter().all(|w| w.contains("Wireguard3")), "{:?}", h.writes());
    let (_, rows) = h.rig.call("GET", api::SERVERS_PATH, "").await;
    assert_eq!(rows[0]["state"], "missing");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);

    h.stand().refuse = Some(("GET /ndms/interfaces", 503));
    let m = h.rig.started(run).await;
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B25: событие о своём интерфейсе и новое подключение к ядру — подсказка панели; о чужом — нет.
// Мутации: любой `iface.changed`; `connected` пропущен: красный.
#[tokio::test]
async fn awgserver_b25_tells_the_panel_about_its_interfaces() {
    let h = Keenetic::new("events", vec![]).await.with(json!([server()]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
    let m = h.rig.started(run).await;
    let mut told = h.rig.hits("POST", "/events");
    for id in ["Wireguard9", "Wireguard2"] {
        h.rig.fake.emit(CoreEvent::IfaceChanged { id: id.into(), hook: awgm_proto::events::HookName::IfLayerChanged });
    }
    assert_eq!(told.recv().await.unwrap().body, json!({"resource": "awgserver.servers", "reason": "iface"}));
    h.rig.fake.drop_events();
    assert_eq!(told.recv().await.unwrap().body["reason"], "connected");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// Нет файла — список пуст. B44, B7, B25: строка без пиров и ключей, состояние у каждого своё.
// Мутации: отдавать `Server` вместо `ServerRow`; `peers` считать от нуля; состояние одно на всех — красный.
#[tokio::test]
async fn awgserver_b44_lists_servers_without_secrets() {
    let h = Keenetic::new("list", vec![]).await;
    let m = h.rig.started(run).await;
    assert_eq!(h.rig.call("GET", api::SERVERS_PATH, "").await, (200, json!([])));
    assert_eq!(m.stop().await, awgm_proto::exit::OK);

    h.stand().ifaces.push(ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1"));
    let h = h.with(json!([server(), second()]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3"), "s-00000002": owned("Wireguard3", "nwg4")}));
    let m = h.rig.started(run).await;
    let rows = json!([
        {"id": "s-0a1b2c3d", "name": "Дом", "port": 51820, "address": "10.8.0.1", "prefix": 24, "peers": 1, "state": "running"},
        {"id": "s-00000002", "name": "Офис", "port": 51821, "address": "10.9.0.1", "prefix": 24, "peers": 1, "state": "missing"},
    ]);
    assert_eq!(h.rig.call("GET", api::SERVERS_PATH, "").await, (200, rows));
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B1: неизвестное поле на любой глубине и чужая схема — код 78, файл не тронут.
// Мутации: снять `deny_unknown_fields` у `Data`, `Server` или `Peer` → старт, красный.
#[tokio::test]
async fn awgserver_b1_refuses_bad_data() {
    let mut server_extra = server();
    server_extra["colour"] = json!(1);
    let mut peer_extra = server();
    peer_extra["peers"][0]["flavour"] = json!(1);
    let (server_extra, peer_extra) = (file(server_extra), file(peer_extra));
    let cases = [
        (r#"{"schema":1,"servers":[],"owned":{},"extra":1}"#, "extra"),
        (server_extra.as_str(), "colour"),
        (peer_extra.as_str(), "flavour"),
        (r#"{"schema":2,"servers":[],"owned":{}}"#, "schema 2"),
    ];
    refuses_bad_data(&rig("bad").await, run, &cases).await;
}

// Мутации: другой ключ в манифесте, лишнее право, другая схема — красный.
#[test]
fn awgserver_manifest_is_valid_and_matches_code() {
    let src = include_bytes!("../../manifest.json");
    let m = manifest(src, NAME, env!("CARGO_PKG_NAME"));
    assert_eq!(m.capabilities, [Capability::NdmsRead, Capability::NdmsWrite]);
    assert_eq!(m.resources, ["awgserver.servers", "awgserver.card"]);
    assert_eq!(m.streams, ["awgserver.peers"]);
    assert_eq!(m.schema, data::SCHEMA);
}
