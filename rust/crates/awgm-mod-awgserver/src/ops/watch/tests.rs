//! Выходы «только интернет» по событиям (B23); уборка сирот — `module/tests.rs`.

use awgm_devkit::rig::Running;
use awgm_devkit::soon;
use awgm_proto::events::{CoreEvent, HookName};
use awgm_proto::exit;
use awgm_proto::ndms::IfaceOut;
use serde_json::{Value, json};

use super::Due;
use crate::fixtures::{ours, owned, server};
use crate::testrig::{Keenetic, SERVER, exit_iface, settings};

/// `PPPoE0` поставлен модулем, если режим — «только интернет», иначе человеком.
async fn stand(name: &str, nat: &str) -> Keenetic {
    let mut record = server();
    record["nat"] = json!(nat);
    let mut link = owned("Wireguard2", "nwg3");
    link["staticNat"] = if nat == "internet-only" { json!(["PPPoE0"]) } else { json!([]) };
    let h = Keenetic::new(name, vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1"), exit_iface("PPPoE0")]).await;
    let h = h.with(json!([record]), json!({"s-0a1b2c3d": link}));
    h.stand().egress = json!({"nat": false, "static": ["PPPoE0"]});
    h
}

/// Туннель без `ip global` и связи: ещё не выход.
fn sleeping() -> IfaceOut {
    let mut tunnel = exit_iface("OpkgTun0");
    (tunnel.global, tunnel.link_up) = (false, false);
    tunnel
}

/// Последний интерфейс стал выходом, событие об этом обработано.
async fn wake(h: &Keenetic) {
    {
        let mut stand = h.stand();
        let tunnel = stand.ifaces.last_mut().unwrap();
        (tunnel.global, tunnel.link_up) = (true, true);
    }
    emit(h, "OpkgTun0", HookName::IfLayerChanged).await;
}

/// Старт модуля с `LTE0`, на которое роутер отвечает отказом; дальше роутер отвечает.
async fn refused(name: &str, refusal: (&'static str, u16)) -> (Keenetic, Running) {
    let h = stand(name, "internet-only").await;
    h.stand().ifaces.push(exit_iface("LTE0"));
    h.stand().refuse = vec![refusal];
    let m = h.started().await;
    h.stand().refuse.clear();
    (h, m)
}

/// Событие, обработанное до конца: событие о своём интерфейсе после него модуль подтверждает панели.
async fn emit(h: &Keenetic, id: &str, hook: HookName) {
    let mut told = h.rig.hits_where("POST", "/events", |r| r.body["reason"] == "iface");
    h.rig.fake.emit(CoreEvent::IfaceChanged { id: id.into(), hook });
    h.rig.fake.emit(CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: HookName::IfLayerChanged });
    soon(told.recv()).await.unwrap();
    h.idle().await;
}

fn exit_on(ids: &[&str]) -> String {
    let cmds: Vec<_> = ids.iter().map(|to| json!({"ip": {"static": {"interface": "Wireguard2", "to-interface": to}}})).collect();
    format!("POST /ndms/write {}", Value::from(cmds))
}

fn exit_off(id: &str) -> String {
    format!("POST /ndms/write {}", json!([{"ip": {"static": [{"no": true, "interface": "Wireguard2", "to-interface": id}]}}]))
}

async fn choose(h: &Keenetic, nat: &str) {
    let mut body = settings(&h.file()["servers"][0]);
    body["nat"] = json!(nat);
    assert_eq!(h.rig.call("PUT", SERVER, &body.to_string()).await, (204, Value::Null));
}

fn placed(h: &Keenetic) -> Value {
    h.file()["owned"]["s-0a1b2c3d"]["staticNat"].clone()
}

fn lists(h: &Keenetic) -> usize {
    h.rig.count("GET /ndms/interfaces")
}

// B23: новый выход — ровно один `ip static`, хотя `ip global` ядро ставит позже `ifcreated`; дальше его события
// роутер не читают; пропавший выход — ни команды, ни чтения. Мутации: пересчёт только по `ifcreated`; уже стоящее
// шлётся снова; запись не дополнена; набор новых не чистится; `ifdestroyed` читает роутер: красный.
#[tokio::test]
async fn watch_b23_a_new_exit_gets_one_static() {
    // Туннель создан при модуле и до его старта.
    for created in [true, false] {
        let h = stand("exit", "internet-only").await;
        let tunnel = sleeping();
        if !created {
            h.stand().ifaces.push(tunnel.clone());
        }
        let m = h.started().await;
        if created {
            h.stand().ifaces.push(tunnel);
            emit(&h, "OpkgTun0", HookName::IfCreated).await;
        }
        assert_eq!(h.writes(), [""; 0]);
        wake(&h).await;
        assert_eq!(h.writes(), [exit_on(&["OpkgTun0"])]);
        assert_eq!(placed(&h), json!(["PPPoE0", "OpkgTun0"]));
        let before = lists(&h);
        emit(&h, "OpkgTun0", HookName::IfIpChanged).await;
        h.stand().ifaces.pop();
        emit(&h, "OpkgTun0", HookName::IfDestroyed).await;
        assert_eq!((h.writes().len(), lists(&h)), (1, before));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B23: выход, появившийся без модуля, — на старте; другим режимам события не стоят ни одного чтения. Мутации: на
// старте выходы не сверяются; режим не смотрится: красный.
#[tokio::test]
async fn watch_b23_start_and_other_modes() {
    for (nat, writes, reads) in [("internet-only", vec![exit_on(&["LTE0"])], 1), ("full", vec![], 0), ("none", vec![], 0)] {
        let h = stand("start", nat).await;
        h.stand().ifaces.push(exit_iface("LTE0"));
        let m = h.started().await;
        assert_eq!(h.writes(), writes, "{nat}");
        let before = lists(&h);
        emit(&h, "Bridge5", HookName::IfCreated).await;
        assert_eq!((h.writes(), lists(&h) - before), (writes, reads), "{nat}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B23, B5: 504 — «не совпадает с записью»; следующее событие начинает с чтения и вставшее второй раз не шлёт;
// 503 (не отправлено) — досылает; чужая метка — ни команды. Мутации: команда повторяется вслепую; 503 не
// повторяется; `prove` снят: красный.
#[tokio::test]
async fn watch_b5_an_unanswered_static_is_read_back() {
    for (refusal, state, sent) in [(504, "mismatch", 1), (503, "running", 2)] {
        let (h, m) = refused("late", ("to-interface", refusal)).await;
        assert_eq!((h.writes(), placed(&h)), (vec![exit_on(&["LTE0"])], json!(["PPPoE0", "LTE0"])));
        emit(&h, "Bridge5", HookName::IfLayerChanged).await;
        assert_eq!(h.writes().len(), sent, "{refusal}");
        assert_eq!(h.stand().bound["Wireguard2"]["static"], json!(["PPPoE0", "LTE0"]));
        assert_eq!(h.rig.call("GET", SERVER, "").await.1["state"], state);
        let report = h.rig.call("GET", awgm_proto::DIAGNOSTICS_PATH, "").await.1;
        assert_eq!(report["servers"][0]["lastRefusal"]["step"], "nat");
        assert_eq!(m.stop().await, exit::OK);
    }
    let h = stand("foreign", "internet-only").await;
    h.stand().ifaces[0].description = "VPN".into();
    h.stand().ifaces.push(exit_iface("LTE0"));
    let m = h.started().await;
    assert_eq!((h.writes(), h.rig.count("GET /ndms/interfaces/Wireguard2/egress")), (vec![], 0));
    assert_eq!(m.stop().await, exit::OK);
}

// B23: привязки не прочитаны — сверка ждёт следующего события; новое подключение к ядру повторяет её: события за
// время обрыва пропали. Мутации: отказ чтения — «сверено»; `connected` не поднимает выходы: красный.
#[tokio::test]
async fn watch_b23_waits_for_the_router_and_reconnects() {
    let (h, m) = refused("silent", ("/egress", 503)).await;
    assert_eq!(h.writes(), [""; 0]);
    emit(&h, "Bridge5", HookName::IfLayerChanged).await;
    assert_eq!(h.writes(), [exit_on(&["LTE0"])]);

    h.stand().ifaces.push(exit_iface("OpkgTun0"));
    let mut told = h.rig.hits_where("POST", "/events", |r| r.body["reason"] == "connected");
    let mut sent = h.rig.hits("POST", "/ndms/write");
    h.rig.fake.drop_events();
    soon(told.recv()).await.unwrap();
    soon(sent.recv()).await.unwrap();
    h.idle().await;
    assert_eq!(h.writes()[1..], [exit_on(&["OpkgTun0"])]);
    assert_eq!(m.stop().await, exit::OK);
}

// B23: «только интернет» выбран при работающем модуле, туннель запущен после: он — выход. Мутация: событие
// до первой сверки — не повод → красный.
#[tokio::test]
async fn watch_b23_a_tunnel_started_after_the_switch() {
    let h = stand("switch", "full").await;
    h.stand().ifaces.push(sleeping());
    let m = h.started().await;
    choose(&h, "internet-only").await;
    assert_eq!(h.writes(), [""; 0]);
    wake(&h).await;
    assert_eq!((h.writes(), placed(&h)), (vec![exit_on(&["OpkgTun0"])], json!(["OpkgTun0"])));
    assert_eq!(m.stop().await, exit::OK);
}

// B23: выход пропал, режим сменили, выход вернулся вместе со строкой — она снята, видна она была без него или нет;
// строка человека на месте. Мутации: пропавший уходит из записи; сервер другого режима не сверяется; снимается чужое:
// красный.
#[tokio::test]
async fn watch_b23_a_returned_exit_is_taken_off() {
    for visible in [true, false] {
        let h = stand("returned", "internet-only").await;
        h.stand().ifaces.push(exit_iface("LTE0"));
        let m = h.started().await;
        assert_eq!(placed(&h), json!(["PPPoE0", "LTE0"]));
        h.stand().ifaces.pop();
        let bound = |exits: Value| json!({"nat": false, "static": exits});
        h.stand().bound.insert("Wireguard2".into(), bound(if visible { json!(["PPPoE0", "LTE0"]) } else { json!(["PPPoE0"]) }));
        choose(&h, "none").await;
        assert_eq!((h.writes()[1..].to_vec(), placed(&h)), (vec![exit_off("PPPoE0")], json!(["LTE0"])));
        h.stand().ifaces.push(exit_iface("LTE0"));
        h.stand().bound.insert("Wireguard2".into(), bound(json!(["LTE0", "PPPoE0"])));
        emit(&h, "LTE0", HookName::IfCreated).await;
        assert_eq!((h.writes()[2..].to_vec(), placed(&h)), (vec![exit_off("LTE0")], json!([])));
        assert_eq!(h.stand().bound["Wireguard2"]["static"], json!(["PPPoE0"]));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B23: «только интернет» вернувшийся туннель ещё без `ip global` не снимает. Мутация: `revise` снимает лишнее и в
// этом режиме → красный.
#[tokio::test]
async fn watch_b23_a_returning_tunnel_keeps_its_static() {
    let h = stand("returning", "internet-only").await;
    h.stand().ifaces[1].global = false;
    let m = h.started().await;
    emit(&h, "PPPoE0", HookName::IfCreated).await;
    assert_eq!((h.writes(), placed(&h)), (vec![], json!(["PPPoE0"])));
    assert_eq!(m.stop().await, exit::OK);
}

// B23: список не прочитан — новый выход не забыт: повод — любое следующее событие. Мутация: до чтения выходы
// считаются сверенными → красный.
#[tokio::test]
async fn watch_b23_an_unread_list_is_asked_again() {
    let h = stand("unread", "internet-only").await;
    let m = h.started().await;
    h.stand().ifaces.push(exit_iface("LTE0"));
    h.stand().refuse = vec![("GET /ndms/interfaces", 503)];
    emit(&h, "LTE0", HookName::IfCreated).await;
    assert_eq!(h.writes(), [""; 0]);
    h.stand().refuse.clear();
    emit(&h, "Bridge5", HookName::IfLayerChanged).await;
    assert_eq!(h.writes(), [exit_on(&["LTE0"])]);
    assert_eq!(m.stop().await, exit::OK);
}

// B23: ответа о выходе не было, модуль перезапущен — выход всё равно свой, и смена режима его снимает. Мутация:
// выход пишется после команды → красный.
#[tokio::test]
async fn watch_b23_an_unanswered_static_stays_ours() {
    let (h, m) = refused("unanswered", ("to-interface", 504)).await;
    assert_eq!(m.stop().await, exit::OK);
    let m = h.started().await;
    assert_eq!(h.rig.call("GET", SERVER, "").await.1["state"], "mismatch");
    choose(&h, "none").await;
    assert_eq!((h.stand().bound["Wireguard2"]["static"].clone(), placed(&h)), (json!([]), json!([])));
    assert_eq!(m.stop().await, exit::OK);
}

// B4, B23: модуль останавливают между командой и записью — начатое доведено. Мутация: `tend` без `alone` → красный.
#[tokio::test]
async fn watch_b4_finishes_when_the_module_stops() {
    let h = stand("stopping", "none").await;
    let mut file = h.file();
    file["owned"]["s-0a1b2c3d"]["staticNat"] = json!(["LTE0"]);
    std::fs::write(h.rig.data(), file.to_string()).unwrap();
    let m = h.started().await;
    h.stand().ifaces.push(exit_iface("LTE0"));
    h.stand().bound.insert("Wireguard2".into(), json!({"nat": false, "static": ["LTE0"]}));
    let mut sent = h.rig.hits("POST", "/ndms/write");
    h.rig.fake.emit(CoreEvent::IfaceChanged { id: "LTE0".into(), hook: HookName::IfCreated });
    soon(sent.recv()).await.unwrap();
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!((h.writes(), placed(&h)), (vec![exit_off("LTE0")], json!([])));
}

// B23: событие, пришедшее, пока читается список: о ещё не выходе или о том, чего в списке нет, — повод прочитать
// снова, о прочих — нет. Мутации: услышанное забыто; повод — любое; пропавший — тоже повод: красный.
#[test]
fn watch_b23_events_during_the_reading() {
    let mut young = exit_iface("OpkgTun0");
    (young.global, young.link_up) = (false, false);
    let list = [exit_iface("PPPoE0"), young];
    let up = HookName::IfLayerChanged;
    for (id, hooks, again) in [
        ("OpkgTun0", vec![up], true),
        ("LTE0", vec![HookName::IfCreated], true),
        ("PPPoE0", vec![up], false),
        ("LTE0", vec![HookName::IfCreated, HookName::IfDestroyed], false),
    ] {
        let due = Due::new();
        assert!(due.take_exits(true));
        hooks.into_iter().for_each(|hook| due.iface(id, hook));
        due.seen(&list);
        assert_eq!(due.take_exits(true), again, "{id}");
    }
}
