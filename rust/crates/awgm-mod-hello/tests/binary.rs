//! Настоящий бинарь: B7 — остановка, B12 — хук удаления.

use awgm_devkit::rig::Rig;
use awgm_devkit::wired::{sigterm, uninstall_is_idle};

const BIN: &str = env!("CARGO_BIN_EXE_awgm-mod-hello");

#[tokio::test]
async fn hello_b7_sigterm_real_binary() {
    sigterm(&Rig::new("b7bin", "hello").await, BIN).await;
}

#[tokio::test]
async fn hello_b12_uninstall_exits_zero_without_socket() {
    uninstall_is_idle(&Rig::new("uninst", "hello").await, BIN).await;
}
