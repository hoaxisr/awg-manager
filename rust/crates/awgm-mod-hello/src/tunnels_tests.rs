use super::RESOURCE;
use crate::api::St;
use crate::{NAME, data, run};
use awgm_devkit::within;
use awgm_devkit::rig::{Rig, Running, has_error, mtime};
use awgm_devkit::wired::manifest;
use awgm_proto::core::Core;
use awgm_proto::testkit::assert_tunnels;
use awgm_proto::{exit, log::take_lines};
use axum::extract::{Path, State};
use serde_json::{Value, json};
use tokio::sync::mpsc;

const IFACES: &str = "/ndms/interfaces";
const TOGGLE: &str = "/tunnels/demo/enabled";

/// Фейк роутера: создание даёт `Wireguard3`, снятие удаётся.
async fn rig(name: &str) -> Rig {
    let h = Rig::new(name, NAME).await;
    h.fake.rule("POST", IFACES, 201, json!({"id": "Wireguard3", "kernel": "nwg3"}));
    h.fake.rule("DELETE", IFACES, 204, Value::Null);
    h
}

/// Модуль, у которого туннель был включён на `iface`.
fn enabled_on(h: &Rig, iface: &str) {
    std::fs::write(h.data(), json!({"schema": data::HELLO_SCHEMA, "note": "", "demo": iface}).to_string()).unwrap();
}

fn stored(data: &std::path::Path) -> Value {
    std::fs::read(data).map_or(Value::Null, |b| serde_json::from_slice::<Value>(&b).unwrap()["demo"].clone())
}

async fn toggle(h: &Rig, on: bool) -> (u16, Value) {
    h.call("POST", TOGGLE, &json!({"enabled": on}).to_string()).await
}

/// Единственный туннель ответа; ответ ядро примет.
async fn demo(h: &Rig) -> Value {
    let (s, v) = h.call("GET", "/tunnels", "").await;
    assert_eq!(s, 200, "{v}");
    assert_tunnels(&v, &manifest(include_bytes!("../manifest.json"), NAME, env!("CARGO_PKG_NAME")), &[]);
    assert_eq!(v["tunnels"].as_array().unwrap().len(), 1, "{v}");
    v["tunnels"][0].clone()
}

async fn next<T>(rx: &mut mpsc::UnboundedReceiver<T>) -> T {
    within("запрос к ядру", rx.recv()).await.unwrap()
}

async fn stopped(m: Running) {
    assert_eq!(m.stop().await, exit::OK);
}

// B14, B15. Мутации: `enabled` всегда `true`; событие до записи; без события; повтор пишет или шлёт событие;
// выключение не снимает интерфейс → красный.
#[tokio::test]
async fn hello_b15_toggle_makes_and_removes_the_interface() {
    let h = rig("b15").await;
    let m = h.started(run).await;
    let off = json!({"id": "demo", "name": "Образец", "kind": "DEMO", "enabled": false, "state": "stopped", "interface": null});
    let on = json!({"id": "demo", "name": "Образец", "kind": "DEMO", "enabled": true, "state": "running", "interface": "Wireguard3"});
    assert_eq!(demo(&h).await, off);
    // При приёме события — что уже в файле.
    let (tx, mut published) = mpsc::unbounded_channel();
    let data = h.data();
    h.fake.on("POST", "/events", move |r| {
        let _ = tx.send((r.body.clone(), stored(&data)));
    });
    let event = json!({"resource": RESOURCE, "reason": "toggled"});

    assert_eq!(toggle(&h, true).await, (204, Value::Null));
    let sent = h.fake.requests().into_iter().find(|r| r.path == IFACES).unwrap();
    assert_eq!(sent.body, json!({"class": "Wireguard", "ownId": "demo", "description": "Образец"}));
    assert_eq!(next(&mut published).await, (event.clone(), json!("Wireguard3")));
    assert_eq!(demo(&h).await, on);

    let (seen, file) = (h.requests(), mtime(&h.data()));
    assert_eq!(toggle(&h, true).await, (204, Value::Null));
    assert_eq!((h.requests(), mtime(&h.data())), (seen, file));

    assert_eq!(toggle(&h, false).await, (204, Value::Null));
    assert_eq!(h.count("DELETE /ndms/interfaces/Wireguard3"), 1);
    assert_eq!(next(&mut published).await, (event, Value::Null));
    assert_eq!(demo(&h).await, off);
    let seen = h.requests();
    assert_eq!(toggle(&h, false).await, (204, Value::Null));
    assert_eq!(h.requests(), seen);
    stopped(m).await;
}

// B15: отказ ядра виден человеку, а положение прежнее. Мутации: запись до ответа роутера; чужой id принят → красный.
#[tokio::test]
async fn hello_b15_refusals_change_nothing() {
    let h = rig("b15no").await;
    let m = h.started(run).await;
    let refusal = json!({"code": "ndms_rejected", "message": "роутер отказал"});
    h.fake.rule("POST", IFACES, 502, refusal.clone());
    assert_eq!(toggle(&h, true).await, (502, refusal.clone()));
    assert_eq!((demo(&h).await["state"].clone(), stored(&h.data())), (json!("stopped"), Value::Null));
    let (s, v) = h.call("POST", "/tunnels/other/enabled", r#"{"enabled":true}"#).await;
    assert_eq!((s, v["code"].as_str()), (404, Some("not_found")), "{v}");
    let (s, v) = h.call("POST", TOGGLE, r#"{"enabled":true,"colour":1}"#).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("invalid_body")), "{v}");
    assert_eq!((h.count("POST /ndms/interfaces"), h.events()), (1, vec![]));

    // Уже стоящий — после обрыва прошлого включения — берётся.
    h.fake.rule("POST", IFACES, 409, json!({"code": "conflict", "message": "есть", "details": {"id": "Wireguard5"}}));
    assert_eq!(toggle(&h, true).await.0, 204);
    assert_eq!(demo(&h).await["interface"], "Wireguard5");
    h.fake.rule("DELETE", IFACES, 502, refusal.clone());
    assert_eq!(toggle(&h, false).await, (502, refusal));
    assert_eq!(demo(&h).await["state"], "running");
    stopped(m).await;
}

// B15: ядро ждать ответа перестало, а смена доведена. Мутация: `switch` без `whole` → красный.
#[tokio::test]
async fn hello_b15_toggle_outlives_the_client() {
    let h = rig("b15gone").await;
    let store = awgm_store::load(h.data(), data::HELLO_SCHEMA, |_| {}).unwrap();
    let st = St::new(Core::new(h.d.join("c.sock"), NAME.parse().unwrap()), store);
    let (mut asked, mut published) = (h.hits("POST", IFACES), h.hits("POST", "/events"));
    let request = super::toggle(State(st), Path("demo".into()), Ok(r#"{"enabled":true}"#.into()));
    tokio::select! {
        biased;
        _ = asked.recv() => {}
        r = request => panic!("ответ раньше роутера: {r:?}"),
    }
    next(&mut published).await;
    assert_eq!(stored(&h.data()), "Wireguard3");
}

// B16. Мутации: без `restore`; `restore` после `ready`; новый id не записан; отказ старта — выход или молча `running`;
// повторное включение не чинит → красный.
#[tokio::test]
async fn hello_b16_start_restores_the_interface() {
    let h = rig("b16").await;
    enabled_on(&h, "Wireguard1");
    let m = h.started(run).await;
    assert_eq!(h.requests(), ["GET /events", "GET /tunnels", "POST /ndms/interfaces", "POST /ready"]);
    assert_eq!((demo(&h).await["interface"].clone(), stored(&h.data())), (json!("Wireguard3"), json!("Wireguard3")));
    stopped(m).await;

    let h = rig("b16no").await;
    enabled_on(&h, "Wireguard1");
    h.fake.rule("POST", IFACES, 504, json!({"code": "ndms_timeout", "message": "роутер молчит"}));
    take_lines();
    let m = h.started(run).await;
    let lines = take_lines();
    assert!(has_error(&lines, &["роутер молчит"]), "{lines:?}");
    let t = demo(&h).await;
    assert_eq!((&t["enabled"], &t["state"], &t["interface"]), (&json!(true), &json!("error"), &Value::Null));
    assert_eq!(stored(&h.data()), "Wireguard1");
    h.fake.rule("POST", IFACES, 201, json!({"id": "Wireguard3", "kernel": "nwg3"}));
    assert_eq!(toggle(&h, true).await.0, 204);
    assert_eq!((demo(&h).await["state"].clone(), stored(&h.data())), (json!("running"), json!("Wireguard3")));
    stopped(m).await;
}
