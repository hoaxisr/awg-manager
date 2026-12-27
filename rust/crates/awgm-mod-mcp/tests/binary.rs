//! Настоящий бинарь: B45 — остановка, B42 — хук удаления.

use awgm_devkit::rig::Rig;
use awgm_devkit::wired::{sigterm, uninstall_is_idle};

const BIN: &str = env!("CARGO_BIN_EXE_awgm-mod-mcp");

#[tokio::test]
async fn b45_sigterm_real_binary() {
    sigterm(&Rig::new("sigterm", "mcp").await, BIN).await;
}

#[tokio::test]
async fn b42_uninstall_exits_zero_without_socket() {
    uninstall_is_idle(&Rig::new("uninst", "mcp").await, BIN).await;
}
