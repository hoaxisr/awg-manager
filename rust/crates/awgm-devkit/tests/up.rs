//! `awgm-devkit up` целиком: ядро dev-сборки и модули hello/firc против фейков devkit. Бинари
//! собираются заранее (`cargo build --manifest-path rust/Cargo.toml -p awgm-core -p
//! awgm-mod-hello -p awgm-mod-firc --features awgm-core/dev`): `cargo test` их в нужном виде не обещает.
#![cfg(feature = "e2e")]

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use awgm_devkit::TmpDir;
use serde_json::{Value, json};

/// Граница каждого ожидания (READY_BOUND ядра).
const WAIT: Duration = Duration::from_secs(60);
const BUILD: &str = "cargo build --manifest-path rust/Cargo.toml -p awgm-core -p awgm-mod-hello -p awgm-mod-firc --features awgm-core/dev";

fn bins() -> PathBuf {
    Path::new(env!("CARGO_BIN_EXE_awgm-devkit")).parent().unwrap().to_owned()
}

fn mtime(p: &Path) -> SystemTime {
    std::fs::metadata(p).and_then(|m| m.modified()).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Исходник новее бинаря `bin`. Список — из dep-файла cargo рядом с бинарём: ровно то, из чего
/// он собран, вместе с общими библиотеками и без файлов одних тестов — их правка бинарь не
/// пересобирает.
fn newer_source(bin: &Path) -> Option<PathBuf> {
    let deps = bin.with_extension("d");
    let text = std::fs::read_to_string(&deps).unwrap_or_else(|e| panic!("{}: {e}", deps.display()));
    let (_, list) = text.lines().next().unwrap().split_once(": ").unwrap();
    let built = mtime(bin);
    // Удалённый исходник — бинарь тоже устарел.
    let newer = |p: &PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).map_or(true, |t| t > built);
    // Пробел в пути cargo пишет как `\ `.
    list.replace("\\ ", "\0").split(' ').map(|p| PathBuf::from(p.replace('\0', " "))).find(newer)
}

/// Бинари — соседи devkit, и это те, что возьмёт `up` (`rust/target/debug`); ни один не
/// старше своих исходников. Иначе — провал с командой сборки.
fn check_bins() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap();
    assert_eq!(bins().canonicalize().unwrap(), repo.join("rust/target/debug"), "up берёт бинари из rust/target/debug");
    for b in ["awgm-core", "awgm-mod-hello", "awgm-mod-firc"] {
        let bin = bins().join(b);
        assert!(bin.is_file(), "нет {b}: соберите — {BUILD}");
        if let Some(f) = newer_source(&bin) {
            panic!("{b} старше {}: соберите — {BUILD}", f.display());
        }
    }
}

// Мутация: смотреть только первый исходник списка → красный.
#[test]
fn newer_source_checks_every_dep() {
    let d = TmpDir::new("deps");
    let t = SystemTime::now();
    let file = |name: &str, at: SystemTime| {
        let f = std::fs::File::create(d.join(name)).unwrap();
        f.set_modified(at).unwrap();
        d.join(name)
    };
    let (bin, a) = (file("bin", t), file("a.rs", t - Duration::from_secs(1)));
    let b = file("b c.rs", t);
    let escaped = b.display().to_string().replace(' ', "\\ ");
    std::fs::write(d.join("bin.d"), format!("{}: {} {escaped}\n", bin.display(), a.display())).unwrap();
    assert_eq!(newer_source(&bin), None);
    file("b c.rs", t + Duration::from_secs(1));
    assert_eq!(newer_source(&bin), Some(b.clone()));
    std::fs::remove_file(&b).unwrap();
    assert_eq!(newer_source(&bin), Some(b));
}

/// Дети `pid` по `/proc/<n>/stat`: pid и `comm`.
fn children(pid: u32) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    for e in std::fs::read_dir("/proc").unwrap().flatten() {
        let Some(n) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else { continue };
        // `pid (comm) state ppid …`; comm может содержать пробелы и скобки — до последней `)`.
        let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else { continue };
        let ppid = stat[close + 2..].split_whitespace().nth(1).and_then(|v| v.parse::<u32>().ok());
        if ppid == Some(pid) {
            out.push((n, stat[open + 1..close].to_owned()));
        }
    }
    out
}

fn child_named(pid: u32, comm: &str) -> u32 {
    let found: Vec<u32> = children(pid).into_iter().filter(|(_, c)| c == comm).map(|(p, _)| p).collect();
    assert_eq!(found.len(), 1, "{comm} у {pid}: {found:?}");
    found[0]
}

fn kill(sig: &str, pid: u32) {
    let _ = Command::new("kill").args([sig, &pid.to_string()]).status();
}

/// Процесс `up`: `wait` — в своём потоке с самого запуска. Провал теста (и выход за границу
/// ожидания) снимает его вместе с ядром и модулем, пока они ещё его потомки: снятый первым
/// `up` отдал бы их init, и найти их по родителю было бы уже нельзя.
struct Up {
    pid: u32,
    exited: Receiver<ExitStatus>,
    status: Option<ExitStatus>,
}

impl Up {
    fn new(mut c: Child) -> Up {
        let (tx, exited) = mpsc::channel();
        let pid = c.id();
        thread::spawn(move || {
            let _ = tx.send(c.wait().unwrap());
        });
        Up { pid, exited, status: None }
    }

    fn wait(&mut self) -> ExitStatus {
        let st = self.exited.recv_timeout(WAIT).unwrap_or_else(|_| panic!("up {} не вышел за {WAIT:?}", self.pid));
        self.status = Some(st);
        st
    }
}

impl Drop for Up {
    fn drop(&mut self) {
        if self.status.is_some() || self.exited.try_recv().is_ok() {
            return;
        }
        // Снизу вверх: модуль (дети ядра; у него своя группа), ядро (дети up), затем up.
        for (core, _) in children(self.pid) {
            for (m, _) in children(core) {
                kill("-KILL", m);
            }
            kill("-KILL", core);
        }
        kill("-KILL", self.pid);
        // SIGKILL не перехватывается: поток ожидания подберёт `up` и ответит.
        let _ = self.exited.recv();
    }
}

/// Строки stdout и stderr `up` одним каналом.
fn lines(c: &mut Child) -> Receiver<String> {
    let (tx, rx) = mpsc::channel();
    let out: Box<dyn Read + Send> = Box::new(c.stdout.take().unwrap());
    let err: Box<dyn Read + Send> = Box::new(c.stderr.take().unwrap());
    for r in [out, err] {
        let tx = tx.clone();
        thread::spawn(move || {
            for l in BufReader::new(r).lines() {
                let Ok(l) = l else { return };
                if tx.send(l).is_err() {
                    return;
                }
            }
        });
    }
    rx
}

/// До строки, для которой `f` даёт значение; прочитанное — в `seen` для сообщения провала.
fn until_line<T>(rx: &Receiver<String>, seen: &mut Vec<String>, f: impl Fn(&str) -> Option<T>) -> T {
    let end = Instant::now() + WAIT;
    loop {
        let l = rx.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap_or_else(|e| panic!("{e}; вывод up: {seen:#?}"));
        let r = f(&l);
        seen.push(l);
        if let Some(v) = r {
            return v;
        }
    }
}

/// Исполняемый скрипт: пишет `install`, не этот процесс — копия нашего дескриптора записи в
/// чужом `fork` параллельного теста дала бы ETXTBSY при запуске.
fn script(path: &Path, body: &str) {
    let src = path.with_extension("src");
    std::fs::write(&src, format!("#!/bin/sh\n{body}\n")).unwrap();
    assert!(Command::new("install").arg("-m755").arg(&src).arg(path).status().unwrap().success());
}

/// `up` в репозитории-заготовке `repo` со скриптом `core` вместо `awgm-core`; `<repo>/bin`
/// впереди в PATH. Возврат — после строки `I HTTP:` ядра.
fn up_with_core(repo: &Path, core: &str) -> (Up, Receiver<String>, Vec<String>) {
    for p in ["rust/crates/awgm-mod-hello", "rust/target/debug", "bin"] {
        std::fs::create_dir_all(repo.join(p)).unwrap();
    }
    for (f, text) in [("rust/Cargo.toml", ""), ("rust/crates/awgm-mod-hello/manifest.json", "{}"), ("rust/target/debug/awgm-mod-hello", "")] {
        std::fs::write(repo.join(f), text).unwrap();
    }
    script(&repo.join("rust/target/debug/awgm-core"), core);
    let mut c = Command::new(env!("CARGO_BIN_EXE_awgm-devkit"))
        .args(["up", "--module", "hello", "--dir", "dev"])
        .current_dir(repo)
        .env("PATH", format!("{}:{}", repo.join("bin").display(), std::env::var("PATH").unwrap()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let rx = lines(&mut c);
    let up = Up::new(c);
    let mut seen = Vec::new();
    until_line(&rx, &mut seen, |l| l.starts_with("API: ").then_some(()));
    (up, rx, seen)
}

/// Ядро-заглушка: «слушает» и живёт до сигнала; один процесс.
const IDLE_CORE: &str = "echo 'I HTTP: 127.0.0.1:1' >&2\nexec tail -f /dev/null";

// `tail` умирает от SIGTERM, то есть ядро остановилось не чисто. Мутация: после сигнала код
// ядра не смотреть → `up` вышел с 0, красный.
#[test]
fn up_reports_unclean_core_exit_after_signal() {
    let repo = TmpDir::new("unclean");
    let (mut up, rx, mut seen) = up_with_core(&repo, IDLE_CORE);
    kill("-TERM", up.pid);
    let st = up.wait();
    assert_eq!(st.code(), Some(1), "{seen:#?}");
    until_line(&rx, &mut seen, |l| l.starts_with("ядро вышло: ").then_some(()));
}

// Первый `kill` отказывает, второй шлёт сигнал. Мутация: `term_core` всегда true → второй
// сигнал не принят, `up` не вышел, красный.
#[test]
fn up_retries_term_after_failed_kill() {
    let repo = TmpDir::new("retry");
    let (mut up, rx, mut seen) = up_with_core(&repo, IDLE_CORE);
    script(&repo.join("bin/kill"), "if [ -e \"$0.failed\" ]; then kill \"$@\"; else : >\"$0.failed\"; exit 1; fi");
    kill("-TERM", up.pid);
    until_line(&rx, &mut seen, |l| l.starts_with("kill -TERM ").then_some(()));
    kill("-TERM", up.pid);
    up.wait();
}

/// HTTP/1.0: ответ без chunked, тело — до закрытия.
fn call(addr: &str, method: &str, path: &str, body: Option<Value>) -> (u16, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    let body = body.map_or(String::new(), |b| b.to_string());
    let req = format!("{method} {path} HTTP/1.0\r\nhost: {addr}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len());
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let (h, b) = out.split_once("\r\n\r\n").unwrap();
    (h.split_whitespace().nth(1).unwrap().parse().unwrap(), b.to_owned())
}

/// Поток `/api/events` (HTTP/1.0 — без chunked): кадры `(event, data)` каналом.
fn events(addr: &str) -> Receiver<(String, Value)> {
    let mut s = TcpStream::connect(addr).unwrap();
    s.write_all(format!("GET /api/events HTTP/1.0\r\nhost: {addr}\r\n\r\n").as_bytes()).unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut head = true;
        loop {
            let sep: &[u8] = if head { b"\r\n\r\n" } else { b"\n\n" };
            if let Some(i) = buf.windows(sep.len()).position(|w| w == sep) {
                let frame = String::from_utf8_lossy(&buf[..i]).into_owned();
                buf.drain(..i + sep.len());
                if std::mem::take(&mut head) {
                    continue;
                }
                let field = |k: &str| frame.lines().find_map(|l| l.strip_prefix(k)).unwrap_or_default().trim().to_owned();
                let data = serde_json::from_str(&field("data:")).unwrap_or(Value::Null);
                if tx.send((field("event:"), data)).is_err() {
                    return;
                }
                continue;
            }
            match s.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
    });
    rx
}

/// До кадра `resource:invalidated` с этим телом; пропущенные — в сообщение провала.
fn until_event(rx: &Receiver<(String, Value)>, want: Value) {
    let end = Instant::now() + WAIT;
    let mut seen = VecDeque::new();
    loop {
        let e = rx.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap_or_else(|e| panic!("{e}: ждали {want}, были {seen:?}"));
        if e.0 == "resource:invalidated" && e.1 == want {
            return;
        }
        seen.push_back(e);
    }
}

fn invalidated(resource: &str, reason: &str) -> Value {
    json!({"resource": resource, "reason": reason})
}

fn module_state(addr: &str, name: &str) -> Value {
    let (st, b) = call(addr, "GET", "/api/modules", None);
    assert_eq!(st, 200, "{b}");
    let list: Vec<Value> = serde_json::from_str(&b).unwrap();
    list.into_iter().find(|m| m["name"] == name).unwrap_or_else(|| panic!("{name} нет: {b}"))["state"].clone()
}

fn hello_state(addr: &str) -> Value {
    module_state(addr, "hello")
}

/// Команда devkit до её выхода.
fn devkit(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_awgm-devkit")).args(args).current_dir(env!("CARGO_MANIFEST_DIR")).stdin(Stdio::null()).output().unwrap()
}

#[test]
fn up_hello_end_to_end() {
    check_bins();
    let d = TmpDir::new("up");
    let mut c = Command::new(env!("CARGO_BIN_EXE_awgm-devkit"))
        .args(["up", "--module", "hello", "--listen", "127.0.0.1:0", "--dir"])
        .arg(&*d)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let rx = lines(&mut c);
    let mut up = Up::new(c);
    let mut seen = Vec::new();
    // 1. Адрес — из строки `up`; готовность — строка ядра (порядок двух потоков не задан).
    let mut addr = None;
    let mut ready = false;
    while addr.is_none() || !ready {
        let l = until_line(&rx, &mut seen, |l| Some(l.to_owned()));
        if let Some(a) = l.strip_prefix("API: http://") {
            addr = Some(a.trim_end_matches('/').to_owned());
        }
        ready |= l == "I ядро готово";
    }
    let addr = addr.unwrap();
    let ev = events(&addr);
    let first = ev.recv_timeout(WAIT).unwrap();
    assert_eq!(first.0, "connected", "{first:?}");
    // 2. Поток открыт до чтения: переход в `running` после чтения придёт событием.
    if hello_state(&addr) != "running" {
        until_event(&ev, invalidated("modules", "running"));
    }
    assert_eq!(hello_state(&addr), "running");
    // 3–4.
    let (st, b) = call(&addr, "PUT", "/api/m/hello/note", Some(json!({"note": "e2e"})));
    assert_eq!(st, 204, "{b}");
    let note = || {
        let (st, b) = call(&addr, "GET", "/api/m/hello/note", None);
        assert_eq!(st, 200, "{b}");
        serde_json::from_str::<Value>(&b).unwrap()
    };
    assert_eq!(note(), json!({"note": "e2e", "tunnelsRunning": 0}));
    let file = std::fs::read_to_string(d.join("data/modules/hello.json")).unwrap();
    assert!(file.contains("e2e"), "{file}");
    until_event(&ev, invalidated("hello.note", "saved"));
    // Второй `up` с тем же каталогом — отказ, работающий не задет.
    let up_file = std::fs::read(d.join(".up.json")).unwrap();
    let second = devkit(&["up", "--module", "hello", "--listen", "127.0.0.1:0", "--dir", d.to_str().unwrap()]);
    assert!(!second.status.success());
    let text = String::from_utf8(second.stderr).unwrap();
    assert!(text.contains(d.to_str().unwrap()) && text.contains("занят"), "{text}");
    assert_eq!(std::fs::read(d.join(".up.json")).unwrap(), up_file);
    // `ndms`: запись, принятая фейком, — отдельной строкой.
    let rci: Value = serde_json::from_slice(&up_file).unwrap();
    let post = json!({"interface": {"E2e0": {"description": "ndms"}}});
    let want = post.to_string();
    let mut s = TcpStream::connect(rci["rci"].as_str().unwrap()).unwrap();
    s.write_all(format!("POST /rci/ HTTP/1.1\r\ncontent-length: {}\r\n\r\n{want}", want.len()).as_bytes()).unwrap();
    // Фейк закрывает соединение по концу запросов клиента.
    s.shutdown(Shutdown::Write).unwrap();
    let mut reply = String::new();
    s.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("HTTP/1.1 200 "), "{reply}");
    let out = devkit(&["ndms", "--dir", d.to_str().unwrap()]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success() && text.lines().any(|l| l == want), "{text}");
    // 5. Падение модуля после готовности — один перезапуск.
    let core = child_named(up.pid, "awgm-core");
    let module = child_named(core, "awgm-mod-hello");
    kill("-KILL", module);
    until_event(&ev, invalidated("modules", "starting"));
    until_event(&ev, invalidated("modules", "running"));
    assert_eq!(note()["note"], "e2e");
    let module = child_named(core, "awgm-mod-hello");
    // 6. SIGTERM `up`: ядро и модуль вышли, следов в каталоге нет.
    kill("-TERM", up.pid);
    let st = up.wait();
    assert!(st.success(), "{st}; вывод up: {seen:#?}");
    for p in [core, module] {
        assert!(!Path::new(&format!("/proc/{p}")).exists(), "процесс {p} жив");
    }
    assert!(!d.join(".up.json").exists());
    let run = d.join("root/var/run/awgm-core");
    for f in ["core.sock", "mod-hello.sock", "mod-hello"] {
        assert!(!run.join(f).exists(), "{f} остался");
    }
}

#[test]
fn up_firc_status_end_to_end() {
    check_bins();
    let d = TmpDir::new("up-firc");
    let mut c = Command::new(env!("CARGO_BIN_EXE_awgm-devkit"))
        .args(["up", "--module", "firc", "--listen", "127.0.0.1:0", "--dir"])
        .arg(&*d)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let rx = lines(&mut c);
    let mut up = Up::new(c);
    let mut seen = Vec::new();
    let mut addr = None;
    let mut ready = false;
    while addr.is_none() || !ready {
        let l = until_line(&rx, &mut seen, |l| Some(l.to_owned()));
        if let Some(a) = l.strip_prefix("API: http://") {
            addr = Some(a.trim_end_matches('/').to_owned());
        }
        ready |= l == "I ядро готово";
    }
    let addr = addr.unwrap();
    let ev = events(&addr);
    assert_eq!(ev.recv_timeout(WAIT).unwrap().0, "connected");
    if module_state(&addr, "firc") != "running" {
        until_event(&ev, invalidated("modules", "running"));
    }
    assert_eq!(module_state(&addr, "firc"), "running");
    let (st, b) = call(&addr, "GET", "/api/m/firc/status", None);
    assert_eq!(st, 200, "{b}");
    let v: Value = serde_json::from_str(&b).unwrap();
    assert_eq!(v["minVersion"], "0.9.1", "{v}");
    assert_eq!(v["running"], false, "{v}");
    assert!(matches!(v["state"].as_str(), Some("absent" | "ready" | "unsupported")), "{v}");
    assert!(!d.join("data/modules/firc.json").exists(), "файл данных не создан при старте");
    let sock = d.join("root/var/run/awgm-core/mod-firc.sock");
    let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&sock).unwrap().permissions()) & 0o777;
    assert_eq!(mode, 0o600, "права сокета модуля");
    let core = child_named(up.pid, "awgm-core");
    let module = child_named(core, "awgm-mod-firc");
    kill("-TERM", up.pid);
    let st = up.wait();
    assert!(st.success(), "{st}; вывод up: {seen:#?}");
    for p in [core, module] {
        assert!(!Path::new(&format!("/proc/{p}")).exists(), "процесс {p} жив");
    }
    assert!(!d.join(".up.json").exists());
    let run = d.join("root/var/run/awgm-core");
    for f in ["core.sock", "mod-firc.sock", "mod-firc"] {
        assert!(!run.join(f).exists(), "{f} остался");
    }
}
