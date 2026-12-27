//! Настоящий бинарь: B7/B39 — остановка, B39 — хук удаления.

use awgm_devkit::rig::Rig;
use awgm_devkit::wired::{sigterm, uninstall_is_idle};

const BIN: &str = env!("CARGO_BIN_EXE_awgm-mod-firc");

#[tokio::test]
async fn firc_b39_sigterm_real_binary() {
    sigterm(&Rig::new("sigterm", "firc").await, BIN).await;
}

#[tokio::test]
async fn firc_b39_uninstall_exits_zero_without_socket() {
    uninstall_is_idle(&Rig::new("uninst", "firc").await, BIN).await;
}
