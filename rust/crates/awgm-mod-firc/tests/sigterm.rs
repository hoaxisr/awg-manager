//! B7/B39 через настоящий бинарь: SIGTERM после `POST /ready` → код 0; файл сокета остаётся ядру.

use std::process::{Command, Stdio};
use std::time::Duration;

use awgm_devkit::{TmpDir, exit_within};
use awgm_proto::env as ev;
use awgm_proto::testkit::FakeCore;
use awgm_proto::VERSION;

// Мутации: `stop` не ждёт `term.recv()` → выход до ready; обработчик не SIGTERM → смерть по
// сигналу, не 0; `eprintln!` в `awgm_proto::log` → паника на первой строке — красный.
#[tokio::test]
async fn firc_b39_sigterm_real_binary() {
    let d = TmpDir::new("fircb39");
    std::fs::create_dir_all(d.join("data")).unwrap();
    let fake = FakeCore::start(&d.join("c.sock")).await;
    let (tx, mut ready) = tokio::sync::mpsc::unbounded_channel();
    fake.on("POST", "/ready", move |_| {
        let _ = tx.send(());
    });
    let sock = d.join("m.sock");
    // Читателя stderr нет, как после смерти ядра.
    let (r, stderr) = std::io::pipe().unwrap();
    drop(r);
    let child = Command::new(env!("CARGO_BIN_EXE_awgm-mod-firc"))
        .env_clear()
        .env(ev::CORE_SOCK, d.join("c.sock"))
        .env(ev::MODULE_SOCK, &sock)
        .env(ev::MODULE_DIR, d.join("mod"))
        .env(ev::DATA_FILE, d.join("data/firc.json"))
        .env(ev::RUN_DIR, d.join("run"))
        .env(ev::CORE_VERSION, VERSION)
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .unwrap();
    let pid = child.id().to_string();
    // Граница на весь прогон: старт (READY_BOUND 60 с у ядра) и остановку.
    let mut exited = tokio::task::spawn_blocking(move || exit_within(child, Duration::from_secs(60)));
    tokio::select! {
        _ = ready.recv() => {}
        s = &mut exited => panic!("модуль вышел до ready: {s:?}"),
    }
    assert!(sock.exists());
    assert!(Command::new("kill").args(["-TERM", &pid]).status().unwrap().success());
    let status = exited.await.unwrap();
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert!(sock.exists());
    assert!(!d.join("data/firc.json").exists());
}
