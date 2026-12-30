//! Удаление через ручку модуля.

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use crate::api::SERVERS_PATH;
use crate::fixtures::{iface, ours, owned, second, server};
use crate::module::run;
use crate::testrig::Keenetic;

const FIRST: &str = "/api/m/awgserver/servers/s-0a1b2c3d";

/// Два сервера: `Wireguard2` и `Wireguard3`.
async fn two(name: &str) -> Keenetic {
    let ifaces = vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1"), ours("Wireguard3", "Офис", "s-00000002", "10.9.0.1")];
    let links = json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3"), "s-00000002": owned("Wireguard3", "nwg4")});
    Keenetic::new(name, ifaces).await.with(json!([server(), second()]), links)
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
// снимаются или снимаются после интерфейса; `retain` убирает не ту запись; `owned` остаётся; список не свежий: красный.
#[tokio::test]
async fn delete_b16a_only_the_named_server() {
    let h = two("delete").await;
    let m = h.rig.started(run).await;
    assert_eq!(h.rig.call("DELETE", FIRST, "").await, (204, Value::Null));
    assert_eq!(h.writes(), [UNBIND, "DELETE /ndms/interfaces/Wireguard2"]);
    assert!(h.lists_are_fresh());
    assert_eq!(h.file(), only_second());
    assert_eq!(h.rig.events(), [json!({"resource": "awgserver.servers", "reason": "deleted"})]);
    let (status, answer) = h.rig.call("DELETE", FIRST, "").await;
    assert_eq!((status, answer["code"].as_str()), (404, Some("not_found")));
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B2, B16а: интерфейса нет или метка чужая — роутеру ни одной команды, запись убрана. Мутация: `prove` без
// метки → команды чужому, красный.
#[tokio::test]
async fn delete_b2_foreign_interface_is_left_alone() {
    let foreign = iface("Wireguard2", "Wireguard", "Дом [awgm:x-ingress/s-0a1b2c3d]", "10.8.0.1", "255.255.255.0");
    for list in [vec![], vec![foreign]] {
        let h = two("foreign").await;
        h.stand().ifaces = list;
        let m = h.rig.started(run).await;
        assert_eq!(h.rig.call("DELETE", FIRST, "").await.0, 204);
        assert_eq!(h.writes(), Vec::<String>::new());
        assert_eq!(h.file(), only_second());
        assert_eq!(m.stop().await, awgm_proto::exit::OK);
    }
}

// B5, B16а, B25: отказ — файл прежний, шаг назван; привязки уже могли сняться — «не совпадает с записью»,
// у второго сервера состояние своё. Повтор удаляет. Мутации: запись убирается при отказе; отметка не
// ставится или ставится, когда ничего не посылали: красный.
#[tokio::test]
async fn delete_b5_refusal_keeps_the_record() {
    for (part, step, state) in [("/egress", "egress", "running"), (r#""no":true"#, "unbind", "mismatch"), ("DELETE", "interface", "mismatch")] {
        let h = two("refuse").await;
        let m = h.rig.started(run).await;
        let before = std::fs::read(h.rig.data()).unwrap();
        h.stand().refuse = Some((part, 502));
        let (status, answer) = h.rig.call("DELETE", FIRST, "").await;
        assert_eq!((status, answer["details"]["step"].as_str()), (502, Some(step)), "{answer}");
        assert_eq!(std::fs::read(h.rig.data()).unwrap(), before);
        h.stand().refuse = None;
        let (_, rows) = h.rig.call("GET", SERVERS_PATH, "").await;
        assert_eq!(json!([rows[0]["state"], rows[1]["state"]]), json!([state, "running"]), "{step}");
        assert_eq!(h.rig.events().len(), usize::from(state == "mismatch"));

        assert_eq!(h.rig.call("DELETE", FIRST, "").await.0, 204);
        assert_eq!(h.file(), only_second());
        assert_eq!(m.stop().await, awgm_proto::exit::OK);
    }
}

// B4: клиент ушёл посреди удаления, модуль останавливают — начатое доведено до записи. Мутации: правка без
// `whole`; `run` не ждёт замка: красный.
#[tokio::test]
async fn delete_b4_finishes_without_its_client() {
    let h = two("gone").await;
    let m = h.rig.started(run).await;
    let mut unbinding = h.rig.hits("POST", "/ndms/write");
    let mut client = tokio::net::UnixStream::connect(h.rig.sock()).await.unwrap();
    let head = format!("DELETE {FIRST} HTTP/1.1\r\nhost: localhost\r\n{}: {}\r\n\r\n", awgm_proto::HEADER_CORE_VERSION, awgm_proto::VERSION);
    client.write_all(head.as_bytes()).await.unwrap();
    unbinding.recv().await.unwrap();
    drop(client);
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
    assert_eq!(h.file(), only_second());
}
