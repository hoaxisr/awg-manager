//! `awgm-devkit up` целиком: ядро dev-сборки и модуль hello против фейков devkit. Бинари
//! собираются заранее (`cargo build --manifest-path rust/Cargo.toml -p awgm-core -p
//! awgm-mod-hello --features awgm-core/dev`): `cargo test` их в нужном виде не обещает.
#![cfg(feature = "e2e")]

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use awgm_devkit::TmpDir;
use serde_json::{Value, json};

/// Граница каждого ожидания (READY_BOUND ядра).
const WAIT: Duration = Duration::from_secs(60);
const BUILD: &str = "cargo build --manifest-path rust/Cargo.toml -p awgm-core -p awgm-mod-hello --features awgm-core/dev";

fn bins() -> PathBuf {
    Path::new(env!("CARGO_BIN_EXE_awgm-devkit")).parent().unwrap().to_owned()
}

fn mtime(p: &Path) -> SystemTime {
    std::fs::metadata(p).and_then(|m| m.modified()).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Бинари — соседи devkit, и это те, что возьмёт `up` (`rust/target/debug`); hello не
/// старше своих исходников. Иначе — провал с командой сборки.
fn check_bins() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap();
    assert_eq!(bins().canonicalize().unwrap(), repo.join("rust/target/debug"), "up берёт бинари из rust/target/debug");
    for b in ["awgm-core", "awgm-mod-hello"] {
        assert!(bins().join(b).is_file(), "нет {b}: соберите — {BUILD}");
    }
    let built = mtime(&bins().join("awgm-mod-hello"));
    let src = repo.join("rust/crates/awgm-mod-hello/src");
    for f in std::fs::read_dir(&src).unwrap() {
        let f = f.unwrap().path();
        assert!(mtime(&f) <= built, "awgm-mod-hello старше {}: соберите — {BUILD}", f.display());
    }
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

fn hello_state(addr: &str) -> Value {
    let (st, b) = call(addr, "GET", "/api/modules", None);
    assert_eq!(st, 200, "{b}");
    let list: Vec<Value> = serde_json::from_str(&b).unwrap();
    list.into_iter().find(|m| m["name"] == "hello").unwrap_or_else(|| panic!("hello нет: {b}"))["state"].clone()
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
        if let Some(a) = l.strip_prefix("панель: http://") {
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
    for f in ["core.sock", "mod-hello.sock"] {
        assert!(!run.join(f).exists(), "{f} остался");
    }
}
