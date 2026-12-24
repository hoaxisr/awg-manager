//! Старт `serve`: отказы (негодный `core.json` — до NDMS, файл не тронут, storage B6,
//! ADR-0011; занятый порт — до канала NDMS), HTTP во время старта канала (R001), сокет
//! `core.sock`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use awgm_devkit::{TmpDir, exit_within};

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
    let (d, t) = (DataDir::new(name), tmp(name));
    let core = d.0.join("core.json");
    std::fs::write(&core, body).unwrap();
    let rci = TcpListener::bind("127.0.0.1:0").unwrap();
    rci.set_nonblocking(true).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_awgm-core"))
        .args(["serve", "--listen", "127.0.0.1:0", "--data-dir"])
        .arg(&d.0)
        .arg("--sys-root")
        .arg(t.join("root"))
        .args(["--rci", &rci.local_addr().unwrap().to_string()])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = child.stderr.take().unwrap();
    assert!(!exit_within(child, Duration::from_secs(5)).success());
    let mut err = String::new();
    stderr.read_to_string(&mut err).unwrap();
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
    let t = tmp("port");
    let mut child = Command::new(env!("CARGO_BIN_EXE_awgm-core"))
        .args(["serve", "--listen", &addr, "--data-dir"])
        .arg(data)
        .arg("--sys-root")
        .arg(t.join("root"))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Зависание тоже провал, а не вечный тест.
    let mut stderr = child.stderr.take().unwrap();
    assert!(!exit_within(child, Duration::from_secs(5)).success());
    let mut err = String::new();
    stderr.read_to_string(&mut err).unwrap();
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

// Выпуск флага `--module` не знает: usage, а не отказ старта. Мутация: флаг без cfg →
// красный (до usage дело не дойдёт).
#[cfg(not(feature = "dev"))]
#[test]
fn serve_module_flag_unknown_without_dev() {
    let o = Command::new(env!("CARGO_BIN_EXE_awgm-core")).args(["serve", "--listen", "127.0.0.1:0", "--module", "hello=/x"]).output().unwrap();
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.starts_with("usage: ") && !err.contains("--module"), "{err}");
    assert!(!err.lines().any(|l| l.starts_with("E ")), "{err}");
}

// Dev-сборка флаг знает: в usage он есть, негодный `--module` — отказ старта строкой `E `,
// а не usage. Мутации: dev-USAGE без `--module`; `"--module" => return None` → красный.
#[cfg(feature = "dev")]
#[test]
fn serve_module_flag_known_with_dev() {
    let o = Command::new(env!("CARGO_BIN_EXE_awgm-core")).args(["serve"]).output().unwrap();
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.starts_with("usage: ") && err.contains("[--module <имя>=<каталог>]..."), "{err}");
    let t = tmp("flag");
    let o = Command::new(env!("CARGO_BIN_EXE_awgm-core")).args(["serve", "--listen", "127.0.0.1:0", "--module", "hello=/x", "--sys-root"]).arg(t.join("root")).output().unwrap();
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.starts_with("E --module hello=/x: ") && !err.contains("usage"), "{err}");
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
        let mut child = Command::new(env!("CARGO_BIN_EXE_awgm-core"))
            .args(["serve", "--listen", "127.0.0.1:0", "--rci", &rci.addr, "--data-dir"])
            .arg(t.join("data"))
            .arg("--sys-root")
            .arg(t.join("root"))
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, lines) = mpsc::channel();
        let err = child.stderr.take().unwrap();
        thread::spawn(move || {
            for l in BufReader::new(err).lines() {
                let Ok(l) = l else { return };
                let _ = tx.send(l);
            }
        });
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

fn api(addr: &str, path: &str) -> (String, serde_json::Value) {
    let o = Command::new(env!("CARGO_BIN_EXE_awgm-core")).args(["api", "--listen", addr, "GET", path]).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    let (status, body) = out.split_once('\n').unwrap_or_else(|| panic!("{o:?}"));
    (status.to_owned(), serde_json::from_str(body.trim()).unwrap_or(serde_json::Value::Null))
}

// R001: HTTP отвечает, пока старт канала ждёт первый список. Мутация: HTTP после
// `facade::start` → строки `I HTTP:` до отпускания списка нет, `wait_line` — провал.
#[test]
fn serve_health_answers_while_first_list_pending() {
    let (t, rci) = (tmp("health"), Rci::start(true));
    let mut core = Core::start(&t, &rci);
    let addr = core.wait_line("I HTTP: ");
    let (s, v) = api(&addr, "/api/health");
    assert_eq!((s.as_str(), &v["ready"]), ("200", &serde_json::json!(false)), "{v}");
    let (s, v) = api(&addr, "/api/tunnels");
    assert_eq!((s.as_str(), v["code"].as_str()), ("503", Some("unavailable")), "{v}");
    rci.release();
    core.wait_line("I ядро готово");
    let (s, v) = api(&addr, "/api/health");
    assert_eq!((s.as_str(), &v["ready"]), ("200", &serde_json::json!(true)), "{v}");
    assert_eq!(api(&addr, "/api/tunnels").0, "200");
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
}

fn mode(p: &Path) -> u32 {
    std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777
}

// MODULES.md §8. Мутация: не удалять файл `core.sock` при остановке → файл остался, красный.
#[test]
fn serve_core_sock_modes_and_removed_on_stop() {
    let (t, rci) = (tmp("csock"), Rci::start(false));
    let run = t.join("root/var/run/awgm-core");
    let sock = run.join("core.sock");
    for _ in 0..2 {
        let mut core = Core::start(&t, &rci);
        core.wait_line("I ядро готово");
        assert_eq!(mode(&run), 0o700);
        assert!(std::fs::symlink_metadata(&sock).unwrap().file_type().is_socket());
        assert_eq!(mode(&sock), 0o600);
        let (ok, lines) = core.exit(true);
        assert!(ok, "{lines:#?}");
        assert!(!sock.exists(), "core.sock остался");
    }
}

// Замок — первое действие: второе ядро отказывает на нём, а не на `core.json`, который первое
// может переписывать в эту минуту, и сокет работающего не трогает. Мутация: замок после
// `load_core` → отказ разбора вместо «занят», красный.
#[test]
fn serve_second_core_keeps_first_core_sock() {
    let (t, rci) = (tmp("twice"), Rci::start(false));
    let sock = t.join("root/var/run/awgm-core/core.sock");
    let mut first = Core::start(&t, &rci);
    first.wait_line("I ядро готово");
    let ino = std::fs::symlink_metadata(&sock).unwrap().ino();
    std::fs::create_dir_all(t.join("data")).unwrap();
    std::fs::write(t.join("data/core.json"), "{").unwrap();
    let (ok, lines) = Core::start(&t, &rci).exit(false);
    assert!(!ok, "{lines:#?}");
    assert!(lines.iter().any(|l| l.starts_with("E ") && l.contains("занят другим процессом")), "{lines:#?}");
    assert_eq!(std::fs::symlink_metadata(&sock).unwrap().ino(), ino, "сокет первого ядра заменён");
    std::os::unix::net::UnixStream::connect(&sock).expect("сокет первого ядра не принимает");
    let (ok, lines) = first.exit(true);
    assert!(ok, "{lines:#?}");
}

/// `<sys-root>/opt/lib/awg-manager/modules`.
fn modules_dir(t: &TmpDir) -> PathBuf {
    let d = t.join("root/opt/lib/awg-manager/modules");
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Модуль-скрипт `<каталог>/<имя>/1/` и `current` на него.
fn put_module(modules: &Path, name: &str) {
    let v = modules.join(name).join("1");
    std::fs::create_dir_all(&v).unwrap();
    let m = serde_json::json!({
        "name": name, "version": awgm_proto::VERSION, "title": {"ru": "П", "en": "H"}, "description": {"ru": "", "en": ""},
        "bin": "run.sh", "executors": [], "requires": {"modules": [], "kmod": false},
        "capabilities": [], "resources": [], "streams": [], "menu": [], "ui": {"routes": []}, "schema": 1
    });
    std::fs::write(v.join("manifest.json"), m.to_string()).unwrap();
    std::fs::write(v.join("run.src"), "#!/bin/sh\nexec sleep 1000\n").unwrap();
    // Исполняемый файл пишет `install`: дескриптор записи этого процесса попал бы в чужой
    // `fork` параллельного теста и дал бы ETXTBSY при запуске.
    assert!(Command::new("install").arg("-m755").arg(v.join("run.src")).arg(v.join("run.sh")).status().unwrap().success());
    std::os::unix::fs::symlink("1", modules.join(name).join("current")).unwrap();
}

/// `core.json` до старта: право группы `routing` у `aa`.
fn seed_right(t: &TmpDir) -> PathBuf {
    std::fs::create_dir_all(t.join("data")).unwrap();
    let f = t.join("data/core.json");
    std::fs::write(&f, r#"{"schema":1,"exclusive":{"routing":"aa"}}"#).unwrap();
    f
}

fn right(core_json: &Path) -> serde_json::Value {
    serde_json::from_slice::<serde_json::Value>(&std::fs::read(core_json).unwrap()).unwrap()["exclusive"]["routing"].clone()
}

// B14. Мутации: `find` не вызван; отказ старта на повреждённом; причина не в журнале → красный.
#[test]
fn serve_starts_with_broken_module_b14() {
    let (t, rci) = (tmp("broken"), Rci::start(false));
    let d = modules_dir(&t);
    put_module(&d, "good");
    std::fs::create_dir(d.join("bad")).unwrap();
    std::os::unix::fs::symlink("2.0", d.join("bad/current")).unwrap();
    let mut core = Core::start(&t, &rci);
    let addr = core.wait_line("I HTTP: ");
    core.wait_line("I ядро готово");
    let (s, v) = api(&addr, "/api/modules");
    assert_eq!((s.as_str(), v.as_array().map(Vec::len)), ("200", Some(2)), "{v}");
    let (bad, good) = (&v[0], &v[1]);
    assert_eq!((bad["name"].as_str(), bad["state"].as_str()), (Some("bad"), Some("failed")), "{v}");
    assert!(bad["reason"].as_str().unwrap().starts_with("файлы модуля повреждены: "), "{v}");
    assert_eq!((good["name"].as_str(), good["source"].as_str(), good["state"].as_str()), (Some("good"), Some("catalog"), Some("starting")), "{v}");
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
    let logged: Vec<_> = lines.iter().filter(|l| l.starts_with("E модуль bad: ")).collect();
    assert_eq!(logged, [&format!("E модуль bad: {}", bad["reason"].as_str().unwrap())], "{lines:#?}");
}

// П5. Каталог модулей не прочитан — ядро работает, а право держателя, которого не видно, цело;
// каталога нет — держателя и правда нет, право снято. Мутации: `Err` как пустой список → право
// стёрто; без `forget_absent` в `serve` → не стёрто во втором случае; `sweep` вне `modules_read`
// → строка `уборка` в журнале — красный.
#[test]
fn serve_unreadable_modules_dir_keeps_rights() {
    let (t, rci) = (tmp("unread"), Rci::start(false));
    let core_json = seed_right(&t);
    let d = modules_dir(&t);
    std::fs::remove_dir(&d).unwrap();
    std::fs::write(&d, "x").unwrap();
    let mut core = Core::start(&t, &rci);
    core.wait_line("I ядро готово");
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
    assert!(lines.iter().any(|l| l.starts_with("E каталог модулей ") && l.contains(&d.display().to_string())), "{lines:#?}");
    // Не прочитан — не убираем: `sweep` вне условия `modules_read` оставил бы здесь строку.
    assert!(!lines.iter().any(|l| l.contains("уборка")), "{lines:#?}");
    assert_eq!(right(&core_json), "aa");
    assert_eq!(std::fs::read(&d).unwrap(), b"x");

    std::fs::remove_file(&d).unwrap();
    let mut core = Core::start(&t, &rci);
    core.wait_line("I ядро готово");
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
    assert!(lines.iter().any(|l| l.starts_with("W модуль aa не установлен")), "{lines:#?}");
    assert_eq!(right(&core_json), serde_json::Value::Null);
}

// Второй процесс без замка права не трогает. Мутация: `flock` не берётся → право стёрто, красный.
#[test]
fn serve_second_core_keeps_rights() {
    let (t, rci) = (tmp("twicer"), Rci::start(false));
    let mut first = Core::start(&t, &rci);
    first.wait_line("I ядро готово");
    let core_json = seed_right(&t);
    let (ok, lines) = Core::start(&t, &rci).exit(false);
    assert!(!ok && lines.iter().any(|l| l.contains("занят другим процессом")), "{lines:#?}");
    assert_eq!(right(&core_json), "aa");
    let (ok, lines) = first.exit(true);
    assert!(ok, "{lines:#?}");
}

// П12: один модуль и флагом, и на диске — отказ старта: у двух был бы один сокет. Мутация:
// `Registry::new` молча берёт последний → ядро стартует, красный (по сроку).
#[cfg(feature = "dev")]
#[test]
fn serve_module_flag_and_disk_same_name_refused() {
    let t = tmp("both");
    let d = modules_dir(&t);
    put_module(&d, "aa");
    let mut child = Command::new(env!("CARGO_BIN_EXE_awgm-core"))
        .args(["serve", "--listen", "127.0.0.1:0", "--data-dir"])
        .arg(t.join("data"))
        .arg("--sys-root")
        .arg(t.join("root"))
        .arg("--module")
        .arg(format!("aa={}", d.join("aa/1").display()))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = child.stderr.take().unwrap();
    assert!(!exit_within(child, WAIT).success());
    let mut err = String::new();
    stderr.read_to_string(&mut err).unwrap();
    assert!(err.starts_with("E модуль aa задан дважды"), "{err}");
}

// Dev-сборка говорит о себе при старте — до готовности ядра. Мутация: без строки
// `сборка dev` в `serve` → красный.
#[cfg(feature = "dev")]
#[test]
fn serve_dev_build_warns_on_start() {
    let (t, rci) = (tmp("devwarn"), Rci::start(false));
    let mut core = Core::start(&t, &rci);
    core.wait_line("I ядро готово");
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
    let w = "W сборка dev (AWGM-DEV-UNSIGNED-MODULES): неподписанные модули разрешены";
    let at = lines.iter().position(|l| l == w).unwrap_or_else(|| panic!("{lines:#?}"));
    assert!(at < lines.iter().position(|l| l == "I ядро готово").unwrap(), "{lines:#?}");
}

/// Мусор в каталоге модулей: недокачанная установка `aa/.new/x` и `.staging`.
fn plant_garbage(d: &Path) -> [PathBuf; 2] {
    let g = [d.join("aa/.new/x"), d.join(".staging/y")];
    for f in &g {
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, "x").unwrap();
    }
    g
}

// B16. Уборка — после замка и первого списка NDMS: пока фейк молчит, мусор цел, и модуль уже
// прочитан; после готовности — убран, а установленный модуль на месте. Мутация: `sweep` рядом
// с `find` → мусор убран до сигнала, красный.
#[test]
fn serve_sweeps_after_spool_lock() {
    let (t, rci) = (tmp("sweep"), Rci::start(true));
    let d = modules_dir(&t);
    put_module(&d, "good");
    let garbage = plant_garbage(&d);
    let mut core = Core::start(&t, &rci);
    let addr = core.wait_line("I HTTP: ");
    for g in &garbage {
        assert!(g.exists(), "убрано до замка spool: {}", g.display());
    }
    rci.release();
    core.wait_line("I ядро готово");
    for g in &garbage {
        assert!(!g.exists(), "не убрано: {}", g.display());
    }
    assert!(!d.join("aa").exists() && !d.join(".staging").exists());
    let (_, v) = api(&addr, "/api/modules");
    assert_eq!((v[0]["name"].as_str(), v[0]["state"].as_str()), (Some("good"), Some("starting")), "{v}");
    assert_eq!(std::fs::read_link(d.join("good/current")).unwrap(), Path::new("1"));
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
}

// Второе ядро замок не берёт — чужую установку не убирает. Мутация: `flock` не берётся → мусор
// убран вторым ядром, красный.
#[test]
fn serve_second_core_keeps_garbage() {
    let (t, rci) = (tmp("sweep2"), Rci::start(false));
    let mut first = Core::start(&t, &rci);
    first.wait_line("I ядро готово");
    let garbage = plant_garbage(&modules_dir(&t));
    let (ok, lines) = Core::start(&t, &rci).exit(false);
    assert!(!ok && lines.iter().any(|l| l.contains("занят другим процессом")), "{lines:#?}");
    for g in &garbage {
        assert!(g.exists(), "{lines:#?}");
    }
    let (ok, lines) = first.exit(true);
    assert!(ok, "{lines:#?}");
}

/// Каталог выпуска под `--sys-root` с записью `aa`.
fn put_catalog(t: &TmpDir, version: &str) -> PathBuf {
    let f = t.join("root/opt/lib/awg-manager/catalog.json");
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    let h = "0".repeat(64);
    let c = serde_json::json!({"version": version, "modules": [{
        "name": "aa", "title": {"ru": "Альфа", "en": "Alpha"}, "description": {"ru": "", "en": ""}, "group": "system", "requires": [],
        "archives": {"mipsel": {"url": "https://h/a.tar.zst", "size": 1, "unpackedSize": 1, "sha256": h}}
    }]});
    std::fs::write(&f, c.to_string()).unwrap();
    f
}

// П10, B14: `catalog.json` ядро читает под `--sys-root`: повреждённый модуль показан названием
// из каталога; битый файл — `E` и ядро работает. Мутации: каталог не читается (пустой) → название
// — имя; строка `E` не пишется → красный.
#[test]
fn serve_reads_catalog_and_survives_broken_one() {
    let (t, rci) = (tmp("catalog"), Rci::start(false));
    let d = modules_dir(&t);
    std::fs::create_dir_all(d.join("aa")).unwrap();
    std::os::unix::fs::symlink("2.0", d.join("aa/current")).unwrap();
    let file = put_catalog(&t, awgm_proto::VERSION);
    let mut core = Core::start(&t, &rci);
    let addr = core.wait_line("I HTTP: ");
    core.wait_line("I ядро готово");
    let (_, v) = api(&addr, "/api/modules");
    assert_eq!((v[0]["name"].as_str(), &v[0]["title"], v[0]["state"].as_str()), (Some("aa"), &serde_json::json!({"ru": "Альфа", "en": "Alpha"}), Some("failed")), "{v}");
    let (ok, lines) = core.exit(true);
    assert!(ok && !lines.iter().any(|l| l.contains("каталог выпуска")), "{lines:#?}");

    std::fs::write(&file, "{").unwrap();
    let mut core = Core::start(&t, &rci);
    let addr = core.wait_line("I HTTP: ");
    core.wait_line("I ядро готово");
    let (_, v) = api(&addr, "/api/modules");
    assert_eq!(&v[0]["title"], &serde_json::json!({"ru": "aa", "en": "aa"}), "{v}");
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
    assert!(lines.iter().any(|l| l.starts_with("E каталог выпуска ") && l.contains("catalog.json")), "{lines:#?}");
}
