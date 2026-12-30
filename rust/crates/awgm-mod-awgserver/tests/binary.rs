//! Настоящий бинарь: остановка и хук удаления (MODULES.md §4).

use std::process::Stdio;

use awgm_devkit::rig::{Rig, exited};
use awgm_devkit::wired::sigterm;

const BIN: &str = env!("CARGO_BIN_EXE_awgm-mod-awgserver");

#[tokio::test]
async fn awgserver_sigterm_real_binary() {
    sigterm(&Rig::new("sigterm", "awgserver").await, BIN).await;
}

// L5: `uninstall` настоящему бинарю — хук, а не старт: серверов нет, код 0, ни сокета, ни запросов. Мутация:
// `main` не зовёт хук по аргументу → старт с оборванными событиями, не 0.
#[tokio::test]
async fn awgserver_uninstall_hook_with_no_servers() {
    let h = Rig::new("uninst", "awgserver").await;
    h.fake.refuse_events(true);
    let status = exited(h.command(BIN).arg("uninstall").stderr(Stdio::inherit()).spawn().unwrap()).await;
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert!(!h.sock().exists());
    assert_eq!(h.requests(), Vec::<String>::new());
}
