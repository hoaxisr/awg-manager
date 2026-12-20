//! Отказы старта `serve`: негодный `core.json` — до NDMS, файл не тронут (storage B6,
//! ADR-0011); занятый порт — до канала NDMS.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Каталог данных теста в target/ (не /tmp — там RAM), снимается и при панике.
struct DataDir(PathBuf);

impl DataDir {
    fn new(name: &str) -> Self {
        let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("serve-start-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        DataDir(d)
    }
}

impl Drop for DataDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Запуск `serve` с `core.json` = `body`; RCI — слушающий сокет, на который не должно
/// прийти ни одного соединения. Возвращает stderr; код выхода обязан быть ≠ 0.
fn refused(name: &str, body: &[u8]) -> (String, PathBuf) {
    let d = DataDir::new(name);
    let core = d.0.join("core.json");
    std::fs::write(&core, body).unwrap();
    let rci = TcpListener::bind("127.0.0.1:0").unwrap();
    rci.set_nonblocking(true).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_awgm-core"))
        .args(["serve", "--listen", "127.0.0.1:0", "--data-dir"])
        .arg(&d.0)
        .args(["--rci", &rci.local_addr().unwrap().to_string()])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if Instant::now() > deadline {
            child.kill().unwrap();
            panic!("serve с негодным core.json не вышел");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(!status.success());
    let mut err = String::new();
    std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut err).unwrap();
    assert_eq!(std::fs::read(&core).unwrap(), body, "файл изменён");
    let names: Vec<_> = std::fs::read_dir(&d.0).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names, ["core.json"], "рядом что-то создано");
    match rci.accept() {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("до RCI дошло соединение: {other:?}"),
    }
    (err, core)
}

#[test]
fn serve_refuses_corrupt_core_json() {
    let (err, core) = refused("corrupt", b"{\n  oops\n}");
    assert!(err.contains(&core.display().to_string()), "{err}");
    assert!(err.contains("line 2"), "{err}");
    assert!(err.contains("column"), "{err}");
}

#[test]
fn serve_refuses_foreign_schema() {
    let (err, core) = refused("schema", br#"{"schema": 99}"#);
    assert!(err.contains(&core.display().to_string()), "{err}");
    assert!(err.contains("schema 99, ожидалась schema 1"), "{err}");
    // Отказ serve — строка журнала с уровнем, как остальные строки ядра.
    assert!(err.starts_with("E "), "{err}");
}

#[test]
fn serve_fails_on_busy_port() {
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = busy.local_addr().unwrap().to_string();
    // Каталог данных по умолчанию (/opt/etc/awg-manager) на машине сборки не создать:
    // отказ случился бы раньше порта. core.json там нет — каталог не трогается.
    let data = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let mut child = Command::new(env!("CARGO_BIN_EXE_awgm-core"))
        .args(["serve", "--listen", &addr, "--data-dir"])
        .arg(data)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Зависание тоже провал, а не вечный тест.
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if Instant::now() > deadline {
            child.kill().unwrap();
            panic!("serve on busy port did not exit");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(!status.success());
    let mut err = String::new();
    std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut err).unwrap();
    assert!(err.contains(&addr), "{err}");
    assert!(err.starts_with("E "), "{err}");
}

// Текст usage — не строка журнала: без уровня.
#[test]
fn serve_bad_args_prints_bare_usage() {
    let o = Command::new(env!("CARGO_BIN_EXE_awgm-core")).args(["serve"]).output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).starts_with("usage: "), "{o:?}");
}
