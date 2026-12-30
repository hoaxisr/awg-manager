//! Удаление через ручку модуля.

use awgm_devkit::soon;
use awgm_proto::core::{Core, CoreError};
use awgm_proto::exit;
use awgm_proto::log::take_lines;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use super::*;
use crate::api::SERVERS_PATH;
use crate::fixtures::{data, iface, ours, owned, second};
use crate::ops::discard::reached;
use crate::testrig::Keenetic;

const FIRST: &str = "/api/m/awgserver/servers/s-0a1b2c3d";

/// [`Keenetic::two`] с привязками.
async fn two(name: &str) -> Keenetic {
    let h = Keenetic::two(name).await;
    h.stand().egress = json!({"nat": true, "static": ["PPPoE0", "LTE0"], "policy": "Policy0"});
    h
}

fn logged(level: &str, parts: &[&str]) -> bool {
    take_lines().iter().any(|l| l.starts_with(level) && parts.iter().all(|p| l.contains(p)))
}

fn only_second() -> Value {
    json!({"schema": 1, "servers": [second()], "owned": {"s-00000002": owned("Wireguard3", "nwg4")}})
}

/// Снятие всех привязок стенда одним батчем.
const UNBIND: &str = concat!(
    "POST /ndms/write [",
    r#"{"ip":{"static":[{"interface":"Wireguard2","no":true,"to-interface":"PPPoE0"}]}},"#,
    r#"{"ip":{"static":[{"interface":"Wireguard2","no":true,"to-interface":"LTE0"}]}},"#,
    r#"{"ip":{"nat":[{"interface":"Wireguard2","no":true}]}},"#,
    r#"{"ip":{"hotspot":{"policy":{"interface":"Wireguard2","no":true}}}}]"#
);

// B16а, B44: привязки → интерфейс → запись; о втором сервере ни одной команды. Мутации: привязки не
// снимаются или снимаются после интерфейса; `retain` убирает не ту запись; `owned` остаётся; список не свежий;
// нет строки журнала: красный.
#[tokio::test]
async fn delete_b16a_only_the_named_server() {
    let h = two("delete").await;
    let m = h.started().await;
    take_lines();
    assert_eq!(h.rig.call("DELETE", FIRST, "").await, (204, Value::Null));
    assert!(logged("I ", &["Дом", "s-0a1b2c3d", "удалён"]));
    assert_eq!(h.writes(), [UNBIND, "DELETE /ndms/interfaces/Wireguard2"]);
    assert!(h.lists_are_fresh());
    assert_eq!(h.file(), only_second());
    assert_eq!(h.rig.events(), [json!({"resource": "awgserver.servers", "reason": "deleted"})]);
    let (status, answer) = h.rig.call("DELETE", FIRST, "").await;
    assert_eq!((status, answer["code"].as_str()), (404, Some("not_found")));
    assert_eq!(m.stop().await, exit::OK);
}

// B16а: снимается ровно то, что стоит; не стоит ничего — и команды нет (пустую ядро отвергнет). Мутации:
// `no ip nat` или политика снимаются всегда; пустой набор посылается: красный.
#[tokio::test]
async fn delete_b16a_only_what_is_bound() {
    let nat = r#"POST /ndms/write [{"ip":{"nat":[{"interface":"Wireguard2","no":true}]}}]"#;
    let exit = r#"POST /ndms/write [{"ip":{"static":[{"interface":"Wireguard2","no":true,"to-interface":"LTE0"}]}}]"#;
    let policy = r#"POST /ndms/write [{"ip":{"hotspot":{"policy":{"interface":"Wireguard2","no":true}}}}]"#;
    let cases = [
        (json!({"nat": true, "static": []}), Some(nat)),
        (json!({"nat": false, "static": ["LTE0"]}), Some(exit)),
        (json!({"nat": false, "static": [], "policy": "Policy0"}), Some(policy)),
        (json!({"nat": false, "static": []}), None),
    ];
    for (egress, unbind) in cases {
        let h = two("bound").await;
        h.stand().egress = egress;
        let m = h.started().await;
        assert_eq!(h.rig.call("DELETE", FIRST, "").await.0, 204);
        let want: Vec<_> = unbind.into_iter().chain(["DELETE /ndms/interfaces/Wireguard2"]).collect();
        assert_eq!(h.writes(), want);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B16а: выхода из `ip static` на роутере больше нет — сервер всё равно удаляется. Мутация: без `tolerate` →
// 502 навсегда, красный.
#[tokio::test]
async fn delete_b16a_the_exit_is_gone() {
    let h = two("exit").await;
    h.stand().gone = Some("LTE0");
    let m = h.started().await;
    assert_eq!(h.rig.call("DELETE", FIRST, "").await, (204, Value::Null));
    assert_eq!(h.file(), only_second());
    assert_eq!(m.stop().await, exit::OK);
}

// B2, L7: интерфейс ищется по метке, а не по номеру из записи, и снимается каждый с меткой сервера. Мутации:
// `prove` вместо `labeled`; только первый: красный.
#[tokio::test]
async fn delete_b2_finds_its_interfaces_by_the_label() {
    let mine = |id: &str| ours(id, "Дом", "s-0a1b2c3d", "10.8.0.1");
    for ids in [vec!["Wireguard7"], vec!["Wireguard2", "Wireguard7"]] {
        let h = two("label").await;
        h.stand().ifaces = ids.iter().map(|id| mine(id)).collect();
        let m = h.started().await;
        assert_eq!(h.rig.call("DELETE", FIRST, "").await.0, 204);
        let removed: Vec<_> = h.writes().into_iter().filter(|w| w.starts_with("DELETE")).collect();
        assert_eq!(removed, ids.iter().map(|id| format!("DELETE /ndms/interfaces/{id}")).collect::<Vec<_>>());
        assert_eq!(h.file(), only_second());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B2, B16а: интерфейса нет, метка стёрта или номер у другого нашего сервера — роутеру ни одной команды, запись
// убрана; про стёртую метку — строка `W`. Мутации: поиск без метки → команды чужому; нет `W`; номер другого
// сервера не узнан → 503: красный.
#[tokio::test]
async fn delete_b2_foreign_interface_is_left_alone() {
    let at_two = |description: &str| vec![iface("Wireguard2", "Wireguard", description, "10.8.0.1", "255.255.255.0")];
    let cases = [
        (vec![], false),
        (at_two("Дом [awgm:x-ingress/s-0a1b2c3d]"), true),
        (at_two("Дом"), true),
        (at_two("Офис [awgm:awgserver/s-00000002]"), false),
    ];
    for (list, warned) in cases {
        let h = two("foreign").await;
        h.stand().ifaces = list;
        let m = h.started().await;
        take_lines();
        assert_eq!(h.rig.call("DELETE", FIRST, "").await.0, 204);
        assert_eq!(h.writes(), Vec::<String>::new());
        assert_eq!(h.file(), only_second());
        assert_eq!(logged("W ", &["Wireguard2", "s-0a1b2c3d", "Keenetic"]), warned);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B2: роутер молчит, а известный ядру список сервера не знает — это не «интерфейса нет», запись остаётся.
// То же, если роутер ожил сразу после списка. Мутации: любой отказ `egress` или ответ — «нет»: красный.
#[tokio::test]
async fn delete_b2_an_old_list_proves_nothing() {
    for silent in [true, false] {
        let h = two("stale").await;
        h.stand().stale = Some(vec![]);
        let m = h.started().await;
        let before = h.file();
        if !silent {
            h.wakes_after_the_list();
        }
        let (status, answer) = h.rig.call("DELETE", FIRST, "").await;
        assert_eq!((status, answer["details"]["step"].as_str()), (503, Some("egress")), "{answer}");
        assert_eq!((h.file(), h.writes()), (before, vec![]));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B5, B16а, B25: отказ — файл прежний, шаг назван, подробности ядра целы; роутер мог измениться — «не совпадает
// с записью», у второго сервера состояние своё. Повтор удаляет. Мутации: запись убирается при отказе; `details`
// теряются; отметка не ставится, ставится при неотправленном (400, 403, 503) или без снятых привязок: красный.
#[tokio::test]
async fn delete_b5_refusal_keeps_the_record() {
    const UNBIND: &str = r#""no":true"#;
    let cases = [
        ("/egress", 502, "egress", true, "running"),
        (UNBIND, 502, "unbind", true, "mismatch"),
        (UNBIND, 504, "unbind", true, "mismatch"),
        (UNBIND, 500, "unbind", true, "mismatch"),
        (UNBIND, 400, "unbind", true, "running"),
        (UNBIND, 403, "unbind", true, "running"),
        (UNBIND, 503, "unbind", true, "running"),
        ("DELETE", 502, "interface", true, "mismatch"),
        ("DELETE", 503, "interface", true, "mismatch"),
        ("DELETE", 502, "interface", false, "running"),
    ];
    for (part, refused, step, bound, state) in cases {
        let h = two("refuse").await;
        if !bound {
            h.stand().egress = json!({"nat": false, "static": []});
        }
        let m = h.started().await;
        let before = h.file();
        h.stand().refuse = vec![(part, refused)];
        let (status, answer) = h.rig.call("DELETE", FIRST, "").await;
        assert_eq!((status, answer["details"]["step"].as_str()), (refused, Some(step)), "{answer}");
        assert!(answer["details"]["cmds"].as_str().unwrap().contains(part), "{answer}");
        assert_eq!(h.file(), before);
        h.stand().refuse.clear();
        let (_, rows) = h.rig.call("GET", SERVERS_PATH, "").await;
        assert_eq!(json!([rows[0]["state"], rows[1]["state"]]), json!([state, "running"]), "{step} {refused}");
        assert_eq!(h.rig.events().len(), usize::from(state == "mismatch"));

        assert_eq!(h.rig.call("DELETE", FIRST, "").await.0, 204);
        assert_eq!(h.file(), only_second());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B4: клиент ушёл посреди удаления, модуль останавливают — начатое доведено до записи. Мутации: правка без
// `whole`; `run` не ждёт замка: красный.
#[tokio::test]
async fn delete_b4_finishes_without_its_client() {
    let h = two("gone").await;
    let m = h.started().await;
    let mut unbinding = h.rig.hits("POST", "/ndms/write");
    let mut client = tokio::net::UnixStream::connect(h.rig.sock()).await.unwrap();
    let head = format!("DELETE {FIRST} HTTP/1.1\r\nhost: localhost\r\n{}: {}\r\n\r\n", awgm_proto::HEADER_CORE_VERSION, awgm_proto::VERSION);
    client.write_all(head.as_bytes()).await.unwrap();
    soon(unbinding.recv()).await.unwrap();
    drop(client);
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(h.file(), only_second());
}

// B5: обрыв связи с ядром — команда могла дойти. Мутация: `Transport` — «не отправлено» → красный.
#[test]
fn delete_b5_a_broken_connection_may_have_reached_the_router() {
    assert!(reached(&CoreError::Transport("обрыв".into())));
}

// B25: отметка — и в файле — уходит вместе с сервером. Мутация: без любого из `remove` → красный.
#[tokio::test]
async fn delete_b25_forgets_the_mark() {
    let h = Keenetic::new("mark", vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1")]).await;
    let core = Core::new(h.rig.env[awgm_proto::env::CORE_SOCK].clone().into(), "awgserver".parse().unwrap());
    let live = crate::live::Live::new(std::sync::Arc::new(awgm_net::wgnl::FakeWg::default()));
    let st = St::new(core, awgm_store::in_memory(data()), Default::default(), live, tokio::sync::watch::channel(()).1);
    let id: OwnId = "s-0a1b2c3d".parse().unwrap();
    h.stand().refuse = vec![("DELETE", 502)];
    assert!(delete(st.clone(), id.clone()).await.is_err());
    assert!(st.is_mismatched(&id) && st.store.get().mismatched.contains_key(&id));
    h.stand().refuse.clear();
    assert!(delete(st.clone(), id.clone()).await.is_ok());
    assert!(!st.is_mismatched(&id) && st.store.get().mismatched.is_empty());
}

// B41: маршруты сетей за клиентами снимаются раньше привязок и интерфейса; не сняты — сервер остаётся. Маршрут
// человека отдельно не снимается. Мутации: `unroute` не зовётся; отказ не держит; снятые маршруты не в счёт: красный.
#[tokio::test]
async fn delete_b41_takes_the_routes_first() {
    let h = two("routes").await;
    let route = |net: &str, comment: &str| json!({"network": net, "mask": "255.255.255.0", "interface": "Wireguard2", "comment": comment});
    h.stand().routes().extend([route("192.168.77.0", "awgm-peer:PEER-PUB"), route("192.168.78.0", "вручную")]);
    let m = h.started().await;
    let file = h.file();
    let unroute = r#"POST /ndms/write [{"ip":{"route":{"interface":"Wireguard2","mask":"255.255.255.0","network":"192.168.77.0","no":true}}}]"#;
    h.stand().refuse = vec![(r#""route""#, 503)];
    let (status, answer) = h.rig.call("DELETE", FIRST, "").await;
    assert_eq!((status, answer["details"]["step"].as_str()), (503, Some("routes")));
    h.stand().refuse = vec![(UNBIND, 503)];
    assert_eq!(h.rig.call("DELETE", FIRST, "").await.0, 503);
    assert_eq!(h.file(), file);
    assert_eq!(h.rig.call("GET", SERVERS_PATH, "").await.1[0]["state"], "mismatch");
    h.stand().refuse.clear();
    assert_eq!(h.rig.call("DELETE", FIRST, "").await.0, 204);
    assert_eq!(h.writes(), [unroute, unroute, UNBIND, UNBIND, "DELETE /ndms/interfaces/Wireguard2"]);
    assert_eq!(h.file(), only_second());
    assert_eq!(m.stop().await, exit::OK);
}
