//! Хук удаления настоящему бинарю: `awgm-mod-terminal uninstall` (MODULES.md §4).

use std::process::{Command, Stdio};
use std::time::Duration;

use awgm_devkit::{TmpDir, exit_within};
use awgm_proto::VERSION;
use awgm_proto::env as ev;
use awgm_proto::testkit::FakeCore;

// Мутация: аргумент игнорируется → обычный старт, фейк отказывает в событиях, код 75 — красный.
#[tokio::test]
async fn terminal_uninstall_exits_zero() {
    let d = TmpDir::new("termun");
    let fake = FakeCore::start(&d.join("c.sock")).await;
    fake.refuse_events(true);
    let sock = d.join("m.sock");
    let child = Command::new(env!("CARGO_BIN_EXE_awgm-mod-terminal"))
        .arg("uninstall")
        .env_clear()
        .env(ev::CORE_SOCK, d.join("c.sock"))
        .env(ev::MODULE_SOCK, &sock)
        .env(ev::MODULE_DIR, d.join("mod"))
        .env(ev::DATA_FILE, d.join("terminal.json"))
        .env(ev::RUN_DIR, d.join("run"))
        .env(ev::CORE_VERSION, VERSION)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    // Граница — срок хука у ядра (HOOK_BOUND).
    let status = tokio::task::spawn_blocking(move || exit_within(child, Duration::from_secs(60))).await.unwrap();
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert!(!sock.exists());
    assert_eq!(fake.requests(), []);
}
