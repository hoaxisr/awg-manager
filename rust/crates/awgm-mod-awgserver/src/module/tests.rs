//! Каркас, старт и события.

use super::*;
use crate::fixtures::{ours, owned, second, server};
use crate::ops::discard::unanswered;
use crate::testrig::{Keenetic, SERVER, bare, settings};
use awgm_devkit::rig::Rig;
use awgm_devkit::soon;
use awgm_proto::core::CoreError;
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
    wired(async || rig("wired").await, bare, api::SERVERS_PATH).await;
}

// Мутация: `api::router` без `routes::same_version` → красный.
#[tokio::test]
async fn awgserver_refuses_a_foreign_core() {
    let h = Keenetic::new("version", vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1")]).await;
    let h = h.with(json!([server()]), first());
    let new = json!({"name": "Дача", "mode": "2.0", "address": "10.10.0.1", "prefix": 24, "port": 51821}).to_string();
    let mut edit = settings(&server());
    edit["mtu"] = json!(1400);
    let edit = edit.to_string();
    let writes = [
        ("POST", api::SERVERS_PATH, new.as_str()),
        ("DELETE", "/api/m/awgserver/servers/s-0a1b2c3d", ""),
        ("PUT", SERVER, edit.as_str()),
        ("POST", "/api/m/awgserver/servers/s-0a1b2c3d/start", ""),
        ("POST", "/api/m/awgserver/servers/s-0a1b2c3d/apply", ""),
        ("POST", "/api/m/awgserver/servers/s-0a1b2c3d/stop", ""),
        ("POST", "/api/m/awgserver/servers/s-0a1b2c3d/peers", r#"{"name":"Дача"}"#),
        ("PUT", "/api/m/awgserver/servers/s-0a1b2c3d/peers/p-1", r#"{"enabled":false}"#),
        ("DELETE", "/api/m/awgserver/servers/s-0a1b2c3d/peers/p-1", ""),
        ("POST", "/api/m/awgserver/servers/s-0a1b2c3d/peers/p-1/traffic/reset", ""),
    ];
    foreign_core(&h.rig, h.started().await, api::SERVERS_PATH, &writes).await;
}

fn first() -> Value {
    json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")})
}

fn orphan() -> awgm_proto::ndms::IfaceOut {
    ours("Wireguard3", "Старый", "s-00000009", "10.7.0.1")
}

const ORPHAN_GONE: &str = "DELETE /ndms/interfaces/Wireguard3";

// B27, L1: сирота снята вместе с привязками; сервер с записью и чужой интерфейс не тронуты; роутер читается
// после `ready`. Мутации: уборка до `ready`; сиротой считается любой наш интерфейс; привязки сироты не снимаются:
// красный.
#[tokio::test]
async fn awgserver_b27_removes_orphans_after_ready() {
    let foreign = crate::fixtures::iface("Wireguard4", "Wireguard", "VPN", "10.6.0.1", "255.255.255.0");
    let h = Keenetic::new("orphan", vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1"), orphan(), foreign]).await;
    let h = h.with(json!([server()]), first());
    let m = h.started().await;
    let writes = h.writes();
    assert!(writes.len() == 2 && writes[0].contains("Wireguard3") && writes[1] == ORPHAN_GONE, "{writes:?}");
    assert!(h.lists_are_fresh());
    let requests = h.rig.requests();
    let at = |r: &str| requests.iter().position(|q| q == r).unwrap();
    assert!(at("POST /ready") < at("GET /ndms/interfaces"), "{requests:?}");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B27: список не прочитан — уборка повторяется по событию ядра, и панель узнаёт, что роутер ожил; прочитан —
// событие об интерфейсе её не повторяет, а новое подключение повторяет. Мутации: неудача не запомнена; будит
// только свой интерфейс; панели не сказано; уборка на каждое событие; `connected` не ставит уборку: красный.
#[tokio::test]
async fn awgserver_b27_orphans_wait_for_the_router() {
    let h = Keenetic::new("later", vec![orphan()]).await.with(json!([server()]), first());
    h.stand().refuse = vec![("GET /ndms/interfaces", 503)];
    let m = h.started().await;
    assert_eq!(h.writes(), Vec::<String>::new());

    h.stand().refuse.clear();
    let mut told = h.rig.hits("POST", "/events");
    let changed = |id: &str| CoreEvent::IfaceChanged { id: id.into(), hook: awgm_proto::events::HookName::IfLayerChanged };
    h.rig.fake.emit(changed("PPPoE0"));
    assert_eq!(soon(told.recv()).await.unwrap().body["reason"], "router");
    assert_eq!(h.writes().last().unwrap(), ORPHAN_GONE);

    h.stand().ifaces.push(orphan());
    let (before, lists) = (h.writes().len(), h.rig.count("GET /ndms/interfaces"));
    h.rig.fake.emit(changed("Wireguard2"));
    assert_eq!(soon(told.recv()).await.unwrap().body["reason"], "iface");
    h.idle().await;
    assert_eq!((h.writes().len(), h.rig.count("GET /ndms/interfaces")), (before, lists));

    let mut gone = h.rig.hits("DELETE", "/ndms/interfaces/Wireguard3");
    h.rig.fake.drop_events();
    soon(gone.recv()).await.unwrap();
    assert_eq!(soon(told.recv()).await.unwrap().body["reason"], "connected");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B27: снятие не дошло до молчащего роутера (список ядро отдало старый) — повтор по следующему событию; отказ
// самого роутера не повторяется. Мутации: `sweep` отвечает только за список; повтор при 502; обрыв — отказ
// роутера: красный.
#[tokio::test]
async fn awgserver_b27_an_undelivered_removal_is_repeated() {
    for (status, repeated) in [(503, true), (504, true), (502, false)] {
        let h = Keenetic::new("silent", vec![orphan()]).await.with(json!([server()]), first());
        h.stand().refuse = vec![("DELETE", status), ("/ndms/write", status)];
        let m = h.started().await;
        h.stand().refuse.clear();
        let mut told = h.rig.hits("POST", "/events");
        h.rig.fake.emit(CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: awgm_proto::events::HookName::IfLayerChanged });
        soon(told.recv()).await.unwrap();
        h.idle().await;
        assert_eq!(h.stand().ifaces.is_empty(), repeated, "{status}: {:?}", h.writes());
        assert_eq!(m.stop().await, awgm_proto::exit::OK);
    }
    assert!(unanswered(&CoreError::Transport("обрыв".into())));
}

// B2, B27: список ядра устарел, а по свежему интерфейс чужой или его нет — ни одной команды: `ip nat` ядро по
// владельцу не сверяет. Мутации: `not_owned` или `not_found` — «NAT стоит»: красный.
#[tokio::test]
async fn awgserver_b27_an_old_label_is_not_an_orphan() {
    for now in [vec![], vec![crate::fixtures::iface("Wireguard3", "Wireguard", "VPN", "10.7.0.1", "255.255.255.0")]] {
        let h = Keenetic::new("old", now).await.with(json!([server()]), first());
        h.stand().stale = Some(vec![orphan()]);
        h.wakes_after_the_list();
        let m = h.started().await;
        assert_eq!(h.rig.count("GET /ndms/interfaces/Wireguard3/egress"), 1);
        assert_eq!(h.writes(), Vec::<String>::new());
        assert_eq!(m.stop().await, awgm_proto::exit::OK);
    }
}

// B4, B27: подключение к ядру восстановилось посреди создания — уборка ждёт его конца и новый сервер не снимает.
// Мутация: `sweep` без замка → красный.
#[tokio::test]
async fn awgserver_b4_sweep_waits_for_the_creation() {
    let h = Keenetic::new("race", vec![]).await;
    let m = h.started().await;
    let fake = h.rig.fake.clone();
    h.rig.fake.on("POST", "/ndms/interfaces", move |_| fake.drop_events());
    let mut told = h.rig.hits_where("POST", "/events", |r| r.body["reason"] == "connected");
    let new = json!({"name": "Дача", "mode": "2.0", "address": "10.10.0.1", "prefix": 24, "port": 51821}).to_string();
    let (status, answer) = h.rig.call("POST", api::SERVERS_PATH, &new).await;
    assert_eq!(status, 201, "{answer}");
    soon(told.recv()).await.unwrap();
    h.idle().await;
    assert_eq!(h.stand().ifaces.len(), 1, "{:?}", h.writes());
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B3, L7: сервера из файла на роутере нет — старт его не создаёт; отказ снять сироту старту не мешает.
// Мутация: сервер создаётся → красный.
#[tokio::test]
async fn awgserver_b3_start_creates_nothing() {
    let h = Keenetic::new("absent", vec![orphan()]).await.with(json!([server()]), first());
    h.stand().refuse = vec![("DELETE", 502)];
    let m = h.started().await;
    assert!(h.writes().iter().all(|w| w.contains("Wireguard3")), "{:?}", h.writes());
    let (_, rows) = h.rig.call("GET", api::SERVERS_PATH, "").await;
    assert_eq!(rows[0]["state"], "missing");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B25: событие о своём интерфейсе и новое подключение к ядру — подсказка панели; о чужом — нет.
// Мутации: любой `iface.changed`; `connected` пропущен: красный.
#[tokio::test]
async fn awgserver_b25_tells_the_panel_about_its_interfaces() {
    let h = Keenetic::new("events", vec![]).await.with(json!([server()]), first());
    let m = h.started().await;
    let mut told = h.rig.hits("POST", "/events");
    for id in ["Wireguard9", "Wireguard2"] {
        h.rig.fake.emit(CoreEvent::IfaceChanged { id: id.into(), hook: awgm_proto::events::HookName::IfLayerChanged });
    }
    assert_eq!(soon(told.recv()).await.unwrap().body, json!({"resource": "awgserver.servers", "reason": "iface"}));
    h.rig.fake.drop_events();
    assert_eq!(soon(told.recv()).await.unwrap().body["reason"], "connected");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// Нет файла — список пуст. B44, B7, B25: строка без пиров и ключей, состояние у каждого своё.
// Мутации: отдавать `Server` вместо `ServerRow`; `peers` считать от нуля; состояние одно на всех — красный.
#[tokio::test]
async fn awgserver_b44_lists_servers_without_secrets() {
    let h = Keenetic::new("list", vec![]).await;
    let m = h.started().await;
    assert_eq!(h.rig.call("GET", api::SERVERS_PATH, "").await, (200, json!([])));
    assert_eq!(m.stop().await, awgm_proto::exit::OK);

    h.stand().ifaces.push(ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1"));
    let h = h.with(json!([server(), second()]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3"), "s-00000002": owned("Wireguard3", "nwg4")}));
    let m = h.started().await;
    let rows = json!([
        {"id": "s-0a1b2c3d", "name": "Дом", "port": 51820, "address": "10.8.0.1", "prefix": 24, "peers": 1, "online": 0, "state": "running", "mode": "2.0"},
        {"id": "s-00000002", "name": "Офис", "port": 51821, "address": "10.9.0.1", "prefix": 24, "peers": 1, "online": 0, "state": "missing", "mode": "2.0"},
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
    refuses_bad_data(&rig("bad").await, bare, &cases).await;
}

// Мутации: другой ключ в манифесте, лишнее право, другая схема — красный.
#[test]
fn awgserver_manifest_is_valid_and_matches_code() {
    let src = include_bytes!("../../manifest.json");
    let m = manifest(src, NAME, env!("CARGO_PKG_NAME"));
    assert_eq!(m.capabilities, [Capability::NdmsRead, Capability::NdmsWrite]);
    assert_eq!(m.resources, ["awgserver.servers", "awgserver.card"]);
    assert_eq!(m.shares, ["awgserver.clients"]);
    assert!(m.streams.is_empty(), "поток клиентов — ручка модуля, не событие ядра");
    assert_eq!(m.schema, data::SCHEMA);
}
