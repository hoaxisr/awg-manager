//! Настоящий бинарь: остановка и хук удаления (MODULES.md §4).

use awgm_devkit::rig::Rig;
use awgm_devkit::wired::{sigterm, uninstall_is_idle};

const BIN: &str = env!("CARGO_BIN_EXE_awgm-mod-freevpn");

#[tokio::test]
async fn freevpn_sigterm_real_binary() {
    sigterm(&Rig::new("sigterm", "freevpn").await, BIN).await;
}

#[tokio::test]
async fn freevpn_uninstall_hook_exits_zero() {
    uninstall_is_idle(&Rig::new("uninst", "freevpn").await, BIN).await;
}
