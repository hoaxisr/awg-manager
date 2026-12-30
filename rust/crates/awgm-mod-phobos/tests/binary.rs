//! Настоящий бинарь: остановка и хук удаления (MODULES.md §4).

use awgm_devkit::rig::Rig;
use awgm_devkit::wired::{sigterm, uninstall_is_idle};

const BIN: &str = env!("CARGO_BIN_EXE_awgm-mod-phobos");

#[tokio::test]
async fn phobos_sigterm_real_binary() {
    sigterm(&Rig::new("sigterm", "phobos").await, BIN).await;
}

// На машине тестов каталога движка нет: хуку нечего снимать.
#[tokio::test]
async fn phobos_uninstall_hook_exits_zero() {
    uninstall_is_idle(&Rig::new("uninst", "phobos").await, BIN).await;
}
