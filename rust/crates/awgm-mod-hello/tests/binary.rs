//! Настоящий бинарь: B7 — остановка, B12 — хук удаления.

use std::process::Stdio;

use awgm_devkit::rig::{Rig, exited};
use awgm_devkit::wired::{sigterm, uninstall_is_idle};
use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_awgm-mod-hello");

#[tokio::test]
async fn hello_b7_sigterm_real_binary() {
    sigterm(&Rig::new("b7bin", "hello").await, BIN).await;
}

// Негодный файл удалению не мешает: интерфейс снимет ядро по метке.
#[tokio::test]
async fn hello_b12_uninstall_exits_zero_without_socket() {
    uninstall_is_idle(&Rig::new("uninst", "hello").await, BIN).await;
}

// Мутации: интерфейс не снимается; отказ — код 0; файл меняется → красный.
#[tokio::test]
async fn hello_b12_uninstall_removes_the_interface() {
    let h = Rig::new("uninst-if", "hello").await;
    let data = json!({"schema": 1, "note": "", "demo": "Wireguard3"}).to_string();
    std::fs::write(h.data(), &data).unwrap();
    for (status, body, code) in [(502, json!({"code": "ndms_rejected", "message": "нет"}), 1), (204, Value::Null, 0)] {
        h.fake.rule("DELETE", "/ndms/interfaces/", status, body);
        let done = exited(h.command(BIN).arg("uninstall").stderr(Stdio::inherit()).spawn().unwrap()).await;
        assert_eq!(done.code(), Some(code), "{done:?}");
    }
    assert_eq!(h.requests(), ["DELETE /ndms/interfaces/Wireguard3"; 2]);
    assert_eq!(std::fs::read_to_string(h.data()).unwrap(), data);
}
