//! MODULES.md §4 через настоящий бинарь `awgm-mod-telegram`:
//! SIGTERM после `POST /ready` → код 0; файл сокета остаётся ядру.

use std::process::{Command, Stdio};
use std::time::Duration;

use awgm_devkit::{TmpDir, exit_within};
use awgm_proto::VERSION;
use awgm_proto::env as ev;
use awgm_proto::testkit::FakeCore;

#[tokio::test]
async fn telegram_sigterm_real_binary() {
    let d = TmpDir::new("tg-sigterm");
    let fake = FakeCore::start(&d.join("c.sock")).await;
    let (tx, mut ready) = tokio::sync::mpsc::unbounded_channel();
    fake.on("POST", "/ready", move |_| {
        let _ = tx.send(());
    });
    let sock = d.join("m.sock");
    let (r, stderr) = std::io::pipe().unwrap();
    drop(r);
    let child = Command::new(env!("CARGO_BIN_EXE_awgm-mod-telegram"))
        .env_clear()
        .env(ev::CORE_SOCK, d.join("c.sock"))
        .env(ev::MODULE_SOCK, &sock)
        .env(ev::MODULE_DIR, d.join("mod"))
        .env(ev::DATA_FILE, d.join("telegram.json"))
        .env(ev::RUN_DIR, d.join("run"))
        .env(ev::CORE_VERSION, VERSION)
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .unwrap();
    let pid = child.id().to_string();
    let mut exited =
        tokio::task::spawn_blocking(move || exit_within(child, Duration::from_secs(60)));
    tokio::select! {
        _ = ready.recv() => {}
        status = &mut exited => panic!("модуль вышел до ready: {status:?}"),
    }
    assert!(sock.exists());
    assert!(
        Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .unwrap()
            .success()
    );
    let status = exited.await.unwrap();
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert!(sock.exists());
}
