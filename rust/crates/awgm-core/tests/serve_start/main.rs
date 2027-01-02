//! Старт `serve`: отказы (негодный `core.json` — до NDMS, файл не тронут, storage B6,
//! ADR-0011; занятый порт — до канала NDMS), HTTP во время старта канала (R001), сокет
//! `core.sock`; вход — от запроса без сессии до перезапуска ядра — и ключ `awgm-core api`.

mod refusals;
mod core_sock;
mod modules;
mod login;
mod api_cli;
mod start;
mod status;
mod stop;
mod restart;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use awgm_devkit::{TmpDir, exit_within, free_port, seed_key, spawn_lines};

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

/// Срок-предохранитель ожиданий: зависание — провал, а не вечный тест.
const WAIT: Duration = Duration::from_secs(60);

/// Каталог теста (`TmpDir` — короткий путь: сокеты под `--sys-root` упираются в 108 байт
/// `sun_path`) с `root/sys/class/net`.
fn tmp(name: &str) -> TmpDir {
    let t = TmpDir::new(name);
    std::fs::create_dir_all(t.join("root/sys/class/net")).unwrap();
    t
}

/// Фейк RCI: на всё `{}`; ответ на список интерфейсов ждёт `release`, пока `held`.
struct Rci {
    addr: String,
    held: Arc<(Mutex<bool>, Condvar)>,
}

impl Rci {
    fn start(held: bool) -> Rci {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let held = Arc::new((Mutex::new(held), Condvar::new()));
        let h = held.clone();
        thread::spawn(move || {
            for c in l.incoming() {
                let (mut c, h) = (c.unwrap(), h.clone());
                thread::spawn(move || {
                    while let Some((head, body)) = read_req(&mut c) {
                        if head.starts_with("GET /rci/show/interface") {
                            let (m, cv) = &*h;
                            let _g = cv.wait_while(m.lock().unwrap(), |held| *held).unwrap();
                        }
                        let n = if body.starts_with(b"[") { serde_json::from_slice::<Vec<serde_json::Value>>(&body).map_or(1, |v| v.len()) } else { 0 };
                        let text = if n > 0 { format!("[{}]", vec!["{}"; n].join(",")) } else { "{}".to_owned() };
                        let r = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{text}", text.len());
                        if c.write_all(r.as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Rci { addr, held }
    }

    fn release(&self) {
        let (m, cv) = &*self.held;
        *m.lock().unwrap() = false;
        cv.notify_all();
    }
}

fn read_req(c: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if c.read(&mut b).ok()? == 0 {
            return None;
        }
        buf.push(b[0]);
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    let len = head
        .lines()
        .find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    c.read_exact(&mut body).ok()?;
    Some((head, body))
}

/// `serve` под `--sys-root <tmp>/root`; строки stderr — в канал, по мере появления.
struct Core {
    child: Option<Child>,
    lines: mpsc::Receiver<String>,
    seen: Vec<String>,
}

impl Core {
    fn start(t: &TmpDir, rci: &Rci) -> Core {
        Core::listen(t, rci, Some("127.0.0.1:0"))
    }

    fn listen(t: &TmpDir, rci: &Rci, listen: Option<&str>) -> Core {
        let (child, lines) = spawn_lines(
            Command::new(env!("CARGO_BIN_EXE_awgm-core"))
                .arg("serve")
                .args(listen.map(|l| ["--listen", l]).into_iter().flatten())
                .args(["--rci", &rci.addr, "--data-dir"])
                .arg(t.join("data"))
                .arg("--sys-root")
                .arg(t.join("root")),
        );
        Core { child: Some(child), lines, seen: Vec::new() }
    }

    /// Ждать строку журнала с префиксом; остаток строки.
    fn wait_line(&mut self, prefix: &str) -> String {
        loop {
            let l = self.lines.recv_timeout(WAIT).unwrap_or_else(|_| panic!("нет строки {prefix:?}: {:#?}", self.seen));
            self.seen.push(l.clone());
            if let Some(rest) = l.strip_prefix(prefix) {
                return rest.to_owned();
            }
        }
    }

    /// Выход процесса (после SIGTERM или отказа): успех и весь журнал.
    fn exit(mut self, term: bool) -> (bool, Vec<String>) {
        let child = self.child.take().unwrap();
        if term {
            assert!(Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap().success());
        }
        let ok = exit_within(child, Duration::from_secs(120)).success();
        // Поток stderr дочитывает до EOF: процесс вышел.
        self.seen.extend(self.lines.iter());
        (ok, std::mem::take(&mut self.seen))
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        if let Some(c) = self.child.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn api(addr: &str, key: &Path, path: &str) -> (String, serde_json::Value) {
    let o = Command::new(env!("CARGO_BIN_EXE_awgm-core")).args(["api", "--listen", addr, "--key-file"]).arg(key).args(["GET", path]).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    let (status, body) = out.split_once('\n').unwrap_or_else(|| panic!("{o:?}"));
    (status.to_owned(), serde_json::from_str(body.trim()).unwrap_or(serde_json::Value::Null))
}

/// `<sys-root>/opt/lib/awgm/modules`.
fn modules_dir(t: &TmpDir) -> PathBuf {
    let d = t.join("root/opt/lib/awgm/modules");
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Модуль-скрипт `<каталог>/<имя>/1/` и `current` на него.
fn put_module(modules: &Path, name: &str) {
    let v = modules.join(name).join("1");
    std::fs::create_dir_all(&v).unwrap();
    let m = serde_json::json!({
        "name": name, "version": awgm_proto::VERSION, "contract": awgm_proto::CONTRACT, "title": {"ru": "П", "en": "H"}, "description": {"ru": "", "en": ""},
        "bin": "run.sh", "executors": [], "requires": {"modules": [], "kmod": false},
        "capabilities": [], "resources": [], "streams": [], "menu": [], "ui": {"routes": []}, "schema": 1
    });
    std::fs::write(v.join("manifest.json"), m.to_string()).unwrap();
    awgm_devkit::executable(&v.join("run.sh"), "#!/bin/sh\nexec sleep 1000\n");
    std::os::unix::fs::symlink("1", modules.join(name).join("current")).unwrap();
}

/// Учётка Entware `root` с паролем `Hello world!` — вектор спецификации SHA-crypt.
const SHADOW: &str = "root:$6$saltstring$svn8UoSVapNtMuq1ukKS4tPQd8iKwSMHWjl/O817G3uBnIFNjnQJuesI68u4OTLiBFdcbYEdFCoEOfaS35inz1:1::::::\n";

/// Готовое ядро с этой учёткой и его адрес.
fn ready(t: &TmpDir, rci: &Rci) -> (Core, String) {
    std::fs::create_dir_all(t.join("root/opt/etc")).unwrap();
    std::fs::write(t.join("root/opt/etc/shadow"), SHADOW).unwrap();
    let mut core = Core::start(t, rci);
    let addr = core.wait_line("I HTTP: ");
    core.wait_line("I ядро готово");
    (core, addr)
}

fn mode(p: &Path) -> u32 {
    std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777
}
