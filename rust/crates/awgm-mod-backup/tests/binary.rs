//! Настоящий бинарь: остановка и хук удаления (MODULES.md §4).

use awgm_devkit::rig::Rig;
use awgm_devkit::wired::{sigterm, uninstall_is_idle};

const BIN: &str = env!("CARGO_BIN_EXE_awgm-mod-backup");

#[tokio::test]
async fn backup_sigterm_real_binary() {
    sigterm(&Rig::new("sigterm", "backup").await, BIN).await;
}

#[tokio::test]
async fn backup_uninstall_removes_nothing() {
    uninstall_is_idle(&Rig::new("uninst", "backup").await, BIN).await;
}
