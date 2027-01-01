//! Настоящий бинарь: остановка и хук удаления (MODULES.md §4).

use awgm_devkit::rig::Rig;
use awgm_devkit::wired::{sigterm, uninstall_is_idle};

const BIN: &str = env!("CARGO_BIN_EXE_awgm-mod-policies");

#[tokio::test]
async fn policies_sigterm_real_binary() {
    sigterm(&Rig::new("sigterm", "policies").await, BIN).await;
}

// Политики и привязки остаются на роутере. Мутация: хук спрашивает ядро → красный.
#[tokio::test]
async fn policies_uninstall_leaves_the_router_alone() {
    uninstall_is_idle(&Rig::new("uninst", "policies").await, BIN).await;
}
