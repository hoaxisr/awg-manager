//! Настоящий бинарь: остановка и хук удаления.

use awgm_devkit::rig::Rig;
use awgm_devkit::wired::{sigterm, uninstall_is_idle};

const BIN: &str = env!("CARGO_BIN_EXE_awgm-mod-autolist");

#[tokio::test]
async fn autolist_b19_stops_by_sigterm() {
    sigterm(&Rig::new("autolist-term", "autolist").await, BIN).await;
}

#[tokio::test]
async fn autolist_b19_leaves_nothing_to_uninstall() {
    uninstall_is_idle(&Rig::new("autolist-gone", "autolist").await, BIN).await;
}
