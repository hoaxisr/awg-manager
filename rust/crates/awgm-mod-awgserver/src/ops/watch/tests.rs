//! Выходы «только интернет» по событиям (B23); уборка сирот — `module/tests.rs`.

use awgm_devkit::soon;
use awgm_proto::events::{CoreEvent, HookName};
use awgm_proto::exit;
use serde_json::{Value, json};

use crate::fixtures::{ours, owned, server};
use crate::testrig::{Keenetic, SERVER, exit_iface};

/// «Только интернет» через `PPPoE0`, поставленный модулем.
async fn stand(name: &str, nat: &str) -> Keenetic {
    let mut record = server();
    record["nat"] = json!(nat);
    let mut link = owned("Wireguard2", "nwg3");
    link["staticNat"] = json!(["PPPoE0"]);
    let h = Keenetic::new(name, vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1"), exit_iface("PPPoE0")]).await;
    let h = h.with(json!([record]), json!({"s-0a1b2c3d": link}));
    h.stand().egress = json!({"nat": false, "static": ["PPPoE0"]});
    h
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
        let mut tunnel = exit_iface("OpkgTun0");
        (tunnel.global, tunnel.link_up) = (false, false);
        if !created {
            h.stand().ifaces.push(tunnel.clone());
        }
        let m = h.started().await;
        if created {
            h.stand().ifaces.push(tunnel);
            emit(&h, "OpkgTun0", HookName::IfCreated).await;
        }
        assert_eq!(h.writes(), [""; 0]);
        {
            let mut stand = h.stand();
            let tunnel = stand.ifaces.last_mut().unwrap();
            (tunnel.global, tunnel.link_up) = (true, true);
        }
        emit(&h, "OpkgTun0", HookName::IfLayerChanged).await;
        assert_eq!(h.writes(), [exit_on(&["OpkgTun0"])]);
        assert_eq!(placed(&h), json!(["OpkgTun0", "PPPoE0"]));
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
        let h = stand("late", "internet-only").await;
        h.stand().ifaces.push(exit_iface("LTE0"));
        h.stand().refuse = vec![("to-interface", refusal)];
        let m = h.started().await;
        assert_eq!((h.writes(), placed(&h)), (vec![exit_on(&["LTE0"])], json!(["PPPoE0"])));
        h.stand().refuse.clear();
        emit(&h, "Bridge5", HookName::IfLayerChanged).await;
        assert_eq!(h.writes().len(), sent, "{refusal}");
        assert_eq!(h.stand().bound["Wireguard2"]["static"], json!(["PPPoE0", "LTE0"]));
        assert_eq!(h.rig.call("GET", SERVER, "").await.1["state"], state);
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
    let h = stand("silent", "internet-only").await;
    h.stand().ifaces.push(exit_iface("LTE0"));
    h.stand().refuse = vec![("/egress", 503)];
    let m = h.started().await;
    assert_eq!(h.writes(), [""; 0]);
    h.stand().refuse.clear();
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
