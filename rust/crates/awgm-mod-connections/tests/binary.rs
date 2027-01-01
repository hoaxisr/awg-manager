//! Настоящий бинарь: остановка и хук удаления (MODULES.md §4).

use awgm_devkit::rig::Rig;
use awgm_devkit::wired::{sigterm, uninstall_is_idle};

const BIN: &str = env!("CARGO_BIN_EXE_awgm-mod-connections");

#[tokio::test]
async fn connections_sigterm_real_binary() {
    sigterm(&Rig::new("sigterm", "connections").await, BIN).await;
}

#[tokio::test]
async fn connections_uninstall_exits_zero() {
    uninstall_is_idle(&Rig::new("uninst", "connections").await, BIN).await;
}
