//! `awgm-devkit up` целиком: ядро dev-сборки и модули hello, firc, terminal и mcp против фейков devkit — из
//! исходников и установкой из архива. Бинари собираются заранее (`BUILD`): `cargo test` их в нужном виде не
//! обещает.
#![cfg(feature = "e2e")]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use awgm_devkit::{FakeNdms, KN1810, TmpDir, exit_within, ndm_bus};
use awgm_proto::VERSION;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{Message, WebSocket, client};

/// Граница каждого ожидания (READY_BOUND ядра).
const WAIT: Duration = Duration::from_secs(60);
const BUILD: &str = "cargo build --manifest-path rust/Cargo.toml -p awgm-core -p awgm-fetch -p awgm-mod-hello -p awgm-mod-firc -p awgm-mod-terminal -p awgm-mod-mcp -p awgm-devkit --features awgm-core/dev";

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
    for b in ["awgm-core", "awgm-fetch", "awgm-mod-hello", "awgm-mod-firc", "awgm-mod-terminal", "awgm-mod-mcp", "awgm-devkit"] {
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

/// Панель: адрес ядра и `Cookie` вошедшего.
struct Panel {
    addr: String,
    cookie: String,
}

/// Вход тем, что напечатал `up`.
fn login(addr: String, login: &str, password: &str) -> Panel {
    let p = Panel { addr, cookie: String::new() };
    let (st, head, b) = send(&p, "POST", "/api/auth/login", Some(json!({"login": login, "password": password, "method": "router"})));
    assert_eq!(st, 200, "{b}");
    let set = head.lines().find_map(|l| l.strip_prefix("set-cookie: ")).unwrap();
    Panel { cookie: set.split(';').next().unwrap().to_owned(), ..p }
}

fn call(p: &Panel, method: &str, path: &str, body: Option<Value>) -> (u16, String) {
    let (st, _, b) = send(p, method, path, body);
    (st, b)
}

/// HTTP/1.0: ответ без chunked, тело — до закрытия. `Origin` — как у браузера, на меняющих.
fn send(p: &Panel, method: &str, path: &str, body: Option<Value>) -> (u16, String, String) {
    let Panel { addr, cookie } = p;
    let mut s = TcpStream::connect(addr).unwrap();
    // Ядро, замолчавшее посреди ответа, — провал, а не вечный тест.
    s.set_read_timeout(Some(WAIT)).unwrap();
    let body = body.map_or(String::new(), |b| b.to_string());
    let origin = if method == "GET" { String::new() } else { format!("origin: http://{addr}\r\n") };
    let req = format!("{method} {path} HTTP/1.0\r\nhost: {addr}\r\ncookie: {cookie}\r\n{origin}content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len());
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let (h, b) = out.split_once("\r\n\r\n").unwrap();
    (h.split_whitespace().nth(1).unwrap().parse().unwrap(), h.to_owned(), b.to_owned())
}

/// Поток `/api/events` (HTTP/1.0 — без chunked): кадры `(event, data)` каналом.
fn events(Panel { addr, cookie }: &Panel) -> Receiver<(String, Value)> {
    let mut s = TcpStream::connect(addr).unwrap();
    s.write_all(format!("GET /api/events HTTP/1.0\r\nhost: {addr}\r\ncookie: {cookie}\r\n\r\n").as_bytes()).unwrap();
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
                // `retry` и пинг — не события.
                if field("event:").is_empty() {
                    continue;
                }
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

/// До кадра `resource:invalidated` с этим телом; пропущенные — в сообщение провала и вызвавшему.
/// Ядро умерло — поток кончился, и ожидание тоже.
fn until_event(rx: &Receiver<(String, Value)>, want: Value) -> Vec<(String, Value)> {
    let end = Instant::now() + WAIT;
    let mut seen = Vec::new();
    loop {
        let e = rx.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap_or_else(|e| panic!("{e}: ждали {want}, были {seen:?}"));
        if e.0 == "resource:invalidated" && e.1 == want {
            return seen;
        }
        seen.push(e);
    }
}

fn invalidated(resource: &str, reason: &str) -> Value {
    json!({"resource": resource, "reason": reason})
}

fn modules(addr: &Panel) -> Vec<Value> {
    let (st, b) = call(addr, "GET", "/api/modules", None);
    assert_eq!(st, 200, "{b}");
    serde_json::from_str(&b).unwrap()
}

fn module_state(addr: &Panel, name: &str) -> Value {
    let list = modules(addr);
    list.iter().find(|m| m["name"] == name).unwrap_or_else(|| panic!("{name} нет: {list:?}"))["state"].clone()
}

/// Поток открыт до чтения: переход в `running` после чтения придёт событием.
fn until_running(addr: &Panel, ev: &Receiver<(String, Value)>, name: &str) {
    if module_state(addr, name) != "running" {
        until_event(ev, invalidated("modules", "running"));
    }
    assert_eq!(module_state(addr, name), "running");
}

fn note(addr: &Panel) -> Value {
    let (st, b) = call(addr, "GET", "/api/m/hello/note", None);
    assert_eq!(st, 200, "{b}");
    serde_json::from_str(&b).unwrap()
}

/// `up` с `args` в каталоге `d` до готовности ядра: процесс, его вывод, адрес API и поток
/// событий, открытый до возврата.
struct Dev {
    up: Up,
    seen: Vec<String>,
    addr: Panel,
    ev: Receiver<(String, Value)>,
    rx: Receiver<String>,
}

fn start_up(args: &[&str], d: &Path) -> Dev {
    let mut c = Command::new(env!("CARGO_BIN_EXE_awgm-devkit"))
        .arg("up")
        .args(args)
        .args(["--listen", "127.0.0.1:0", "--dir"])
        .arg(d)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        // Каталог теста — в окружении всех потомков: по нему их ищет `alive`.
        .env("AWGM_TEST_DIR", d)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let rx = lines(&mut c);
    let up = Up::new(c);
    let mut seen = Vec::new();
    // Адрес и учётка — из строк `up`; готовность — строка ядра (порядок двух потоков не задан).
    let (mut addr, mut account) = (None, None);
    let mut ready = false;
    while addr.is_none() || account.is_none() || !ready {
        let l = until_line(&rx, &mut seen, |l| Some(l.to_owned()));
        if let Some(a) = l.strip_prefix("API: http://") {
            addr = Some(a.trim_end_matches('/').to_owned());
        }
        if let Some((l, p)) = l.strip_prefix("вход: логин ").and_then(|l| l.split_once(", пароль ")) {
            account = Some((l.to_owned(), p.to_owned()));
        }
        ready |= l == "I ядро готово";
    }
    let (l, p) = account.unwrap();
    let addr = login(addr.unwrap(), &l, &p);
    let ev = events(&addr);
    let first = ev.recv_timeout(WAIT).unwrap();
    assert_eq!(first.0, "connected", "{first:?}");
    Dev { up, seen, addr, ev, rx }
}

/// Ядро остановилось само, а не убито: его файлов и файлов модуля в каталоге сокетов нет.
fn stopped_clean(d: &Path, name: &str) {
    for f in ["core.sock".to_owned(), format!("mod-{name}.sock"), format!("mod-{name}")] {
        assert!(!d.join("root/var/run/awgm-core").join(&f).exists(), "{f} остался");
    }
}

/// Имена живых процессов, у которых в окружении есть каталог `d`: `up`, ядро и `awgm-fetch` —
/// по `AWGM_TEST_DIR`, модуль — по путям, которые дало ему ядро. У умершего окружение пусто.
fn alive(d: &Path) -> Vec<String> {
    let dir = d.as_os_str().as_encoded_bytes();
    let mut out: Vec<String> = std::fs::read_dir("/proc").unwrap().flatten().filter_map(|e| {
        let env = std::fs::read(e.path().join("environ")).ok()?;
        env.windows(dir.len()).any(|w| w == dir).then_some(())?;
        Some(std::fs::read_to_string(e.path().join("comm")).ok()?.trim_end().to_owned())
    }).collect();
    out.sort();
    out
}

/// `AWGM_FETCH` процесса `pid`: абсолютный путь к `awgm-fetch` рядом с ядром, и он запускается.
fn check_fetch(pid: u32) {
    let env = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
    let var = env.split(|b| *b == 0).find_map(|v| v.strip_prefix(b"AWGM_FETCH=")).expect("AWGM_FETCH нет");
    let bin = Path::new(std::str::from_utf8(var).unwrap());
    assert!(bin.is_absolute() && bin.canonicalize().unwrap() == bins().canonicalize().unwrap().join("awgm-fetch"), "{}", bin.display());
    let out = Command::new(bin).arg("file").stdin(Stdio::null()).output().unwrap();
    assert_eq!(out.status.code(), Some(i32::from(awgm_proto::fetch::exit::USAGE)), "{out:?}");
}

/// Команда devkit до её выхода.
fn devkit(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_awgm-devkit")).args(args).current_dir(env!("CARGO_MANIFEST_DIR")).stdin(Stdio::null()).output().unwrap()
}

// `AWGM_FETCH` — и у модуля из `--module`. Мутации: не ставить её; прокси к модулю мимо допуска → красный.
#[test]
fn up_hello_end_to_end() {
    check_bins();
    let d = TmpDir::new("up");
    // 1–2.
    let Dev { mut up, seen, addr, ev, rx: _rx } = start_up(&["--module", "hello"], &d);
    until_running(&addr, &ev, "hello");
    let stranger = Panel { addr: addr.addr.clone(), cookie: String::new() };
    let (st, b) = call(&stranger, "GET", "/api/m/hello/state", None);
    assert!(st == 401 && b.contains("auth_required"), "{st} {b}");
    // 3–4.
    let (st, b) = call(&addr, "PUT", "/api/m/hello/note", Some(json!({"note": "e2e"})));
    assert_eq!(st, 204, "{b}");
    assert_eq!(note(&addr), json!({"note": "e2e", "tunnelsRunning": 0}));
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
    // Хук часов: скрипт поставило ядро, `hook time` пишет ту же строку.
    let root = d.join("root");
    let script = root.join("opt/etc/ndm/time.d/50-awgm-core.sh");
    assert!(Command::new("sh").arg(script).arg("start").status().unwrap().success());
    assert!(devkit(&["hook", "--dir", d.to_str().unwrap(), "time"]).status.success());
    let spool = root.join(awgm_proto::SPOOL_DIR.trim_start_matches('/')).join(awgm_devkit::SPOOL_FILE);
    let spool = std::fs::read_to_string(spool).unwrap();
    let times: Vec<_> = spool.lines().filter(|l| l.starts_with("type=time&id=&system_name=&layer=&level=&address=&t=")).collect();
    assert_eq!(times.len(), 2, "{spool}");
    // 5. Падение модуля после готовности — один перезапуск.
    let core = child_named(up.pid, "awgm-core");
    let module = child_named(core, "awgm-mod-hello");
    check_fetch(module);
    kill("-KILL", module);
    until_event(&ev, invalidated("modules", "starting"));
    until_event(&ev, invalidated("modules", "running"));
    assert_eq!(note(&addr)["note"], "e2e");
    let module = child_named(core, "awgm-mod-hello");
    // 6. SIGTERM `up`: ядро и модуль вышли, следов в каталоге нет.
    kill("-TERM", up.pid);
    let st = up.wait();
    assert!(st.success(), "{st}; вывод up: {seen:#?}");
    for p in [core, module] {
        assert!(!Path::new(&format!("/proc/{p}")).exists(), "процесс {p} жив");
    }
    assert!(!d.join(".up.json").exists());
    stopped_clean(&d, "hello");
}

// B39 firc: настоящие ядро и модуль — готовность и ручка статуса через прокси ядра. Состояние
// пакета зависит от машины. Мутация: другой путь ручки статуса → 404, красный.
#[test]
fn up_firc_status_end_to_end() {
    check_bins();
    let d = TmpDir::new("up-firc");
    let Dev { mut up, seen, addr, ev, rx: _rx } = start_up(&["--module", "firc"], &d);
    until_running(&addr, &ev, "firc");
    let (st, b) = call(&addr, "GET", "/api/m/firc/status", None);
    assert_eq!(st, 200, "{b}");
    let v: Value = serde_json::from_str(&b).unwrap();
    assert!(v["minVersion"].is_string() && matches!(v["state"].as_str(), Some("absent" | "ready" | "unsupported")), "{v}");
    assert!(!d.join("data/modules/firc.json").exists());
    kill("-TERM", up.pid);
    let st = up.wait();
    assert!(st.success(), "{st}; вывод up: {seen:#?}");
    assert_eq!(alive(&d), [] as [&str; 0]);
    stopped_clean(&d, "firc");
}

// B12–B19, B42, B44, B46, B47 mcp: модуль из архива `pack-modules.sh` — настоящие ядро и модуль.
// Мутации: ключи не в файле → после перезапуска список пуст; битый файл стартует со значениями по
// умолчанию; хук `uninstall` не знаком → удаление не проходит; адрес MCP обслуживается → красный.
#[test]
fn up_mcp_keys_end_to_end() {
    check_bins();
    let d = TmpDir::new("up-mcp");
    let pack = d.join("pack");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let out = Command::new("bash")
        .arg(repo.join("scripts/pack-modules.sh"))
        .args(["--arch", std::env::consts::ARCH, "--no-ui", "--devkit", env!("CARGO_BIN_EXE_awgm-devkit"), "--bins"])
        .arg(bins())
        .arg("--out")
        .arg(&pack)
        .arg("mcp")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let Dev { mut up, seen, addr, ev, rx: _rx } = start_up(&["--release", pack.to_str().unwrap()], &d);
    let ok = |method: &str, path: &str, body: Option<Value>, want: u16| {
        let (st, b) = call(&addr, method, path, body);
        assert_eq!(st, want, "{method} {path}: {b}");
        if b.is_empty() { Value::Null } else { serde_json::from_str::<Value>(&b).unwrap() }
    };
    let op = |name: &str, body: Option<Value>| {
        ok("POST", &format!("/api/modules/mcp/{name}"), body, 202);
        until_event(&ev, invalidated("modules", "finished"));
        assert_eq!(ok("GET", "/api/modules/catalog", None, 200)["errors"], json!({}), "{name}");
    };
    op("install", None);
    until_running(&addr, &ev, "mcp");

    let created = ok("POST", "/api/m/mcp/keys", Some(json!({"name": "laptop"})), 201);
    until_event(&ev, invalidated("mcp.keys", "created"));
    let second = ok("POST", "/api/m/mcp/keys", Some(json!({"name": "reader", "readOnly": true})), 201);
    ok("PUT", "/api/m/mcp/settings", Some(json!({"enabled": true})), 204);
    until_event(&ev, invalidated("mcp.settings", "saved"));
    let keys = ok("GET", "/api/m/mcp/keys", None, 200);
    assert_eq!((keys[0]["name"].as_str(), keys[1]["name"].as_str()), (Some("laptop"), Some("reader")), "{keys}");
    ok("POST", "/api/m/mcp/rpc", Some(json!({})), 404);
    let file = d.join("data/modules/mcp.json");
    for k in [&created, &second] {
        let secret = k["key"].as_str().unwrap().strip_prefix("awgm_").unwrap();
        assert!(!std::fs::read_to_string(&file).unwrap().contains(secret));
        assert!(!seen.iter().any(|l| l.contains(secret)));
    }

    // Перезапуск модуля: ключи и настройка на месте.
    ok("POST", "/api/modules/mcp/stop", None, 204);
    ok("POST", "/api/modules/mcp/start", None, 204);
    until_running(&addr, &ev, "mcp");
    assert_eq!(ok("GET", "/api/m/mcp/keys", None, 200), keys);
    assert_eq!(ok("GET", "/api/m/mcp/settings", None, 200), json!({"enabled": true}));
    ok("DELETE", &format!("/api/m/mcp/keys/{}", created["id"].as_str().unwrap()), None, 204);
    until_event(&ev, invalidated("mcp.keys", "revoked"));
    assert_eq!(ok("GET", "/api/m/mcp/keys", None, 200).as_array().unwrap().len(), 1);

    // Файл не читается: модуль выходит с 78, ядро называет причину и файл не трогает.
    ok("POST", "/api/modules/mcp/stop", None, 204);
    let saved = std::fs::read(&file).unwrap();
    std::fs::write(&file, b"{").unwrap();
    ok("POST", "/api/modules/mcp/start", None, 204);
    until_event(&ev, invalidated("modules", "failed"));
    let row = modules(&addr).remove(0);
    let reason = row["reason"].as_str().unwrap();
    assert!(row["state"] == "failed" && reason.contains("mcp.json") && reason.contains("строка 1"), "{row}");
    assert_eq!(std::fs::read(&file).unwrap(), b"{");
    std::fs::write(&file, &saved).unwrap();
    ok("POST", "/api/modules/mcp/start", None, 204);
    until_running(&addr, &ev, "mcp");

    // Удаление через ядро: хук прошёл, процесса и каталога нет, файл данных цел.
    let core = child_named(up.pid, "awgm-core");
    op("uninstall", Some(json!({"settings": "keep"})));
    assert_eq!(modules(&addr), [] as [Value; 0]);
    assert_eq!(children(core), []);
    assert!(!d.join("root/opt/lib/awg-manager/modules/mcp").exists());
    assert_eq!(std::fs::read(&file).unwrap(), saved);
    kill("-TERM", up.pid);
    let st = up.wait();
    assert!(st.success(), "{st}; вывод up: {seen:#?}");
    assert_eq!(alive(&d), [] as [&str; 0]);
    stopped_clean(&d, "mcp");
}

/// WebSocket терминала через порт ядра — по билету, как у страницы, — и `sid` из `hello`.
fn terminal(p: &Panel) -> (WebSocket<TcpStream>, String) {
    let (st, b) = call(p, "POST", "/api/auth/ticket", None);
    assert_eq!(st, 200, "{b}");
    let ticket = serde_json::from_str::<Value>(&b).unwrap()["ticket"].as_str().unwrap().to_owned();
    let s = TcpStream::connect(&p.addr).unwrap();
    s.set_read_timeout(Some(WAIT)).unwrap();
    let (mut ws, _) = client(format!("ws://{}/api/m/terminal/ws?client=e2e-client&ticket={ticket}", p.addr), s).unwrap();
    let hello: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(hello["t"], "hello", "{hello}");
    let sid = hello["sid"].as_str().unwrap().to_owned();
    assert!(sid.len() == 32 && sid.bytes().all(|b| b.is_ascii_hexdigit()), "{sid}");
    (ws, sid)
}

/// Код, с которым модуль закрыл соединение: 1000 — `login` вышел раньше.
fn close_code(ws: &mut WebSocket<TcpStream>) -> u16 {
    loop {
        if let Message::Close(c) = ws.read().unwrap() {
            return c.unwrap().code.into();
        }
    }
}

// Настоящие ядро и модуль: WebSocket, `close` и остановка — через порт ядра. `login` без root
// выходит сразу, ввода и вывода здесь нет. Окно после `hello` не читает и на Close не отвечает, поэтому
// к остановке его соединение ещё открыто. Мутации: `close` — по другому пути; модуль на SIGTERM ждёт
// окно без срока → красный.
#[test]
fn up_terminal_ws_through_core() {
    use std::os::unix::fs::MetadataExt;
    assert_ne!(std::fs::metadata("/proc/self").unwrap().uid(), 0, "под root не запускать: login начнёт вход в систему");
    check_bins();
    let d = TmpDir::new("up-term");
    let Dev { mut up, mut seen, addr, ev, rx } = start_up(&["--module", "terminal"], &d);
    until_running(&addr, &ev, "terminal");
    let (mut ws, first) = terminal(&addr);
    let (st, b) = call(&addr, "POST", "/api/m/terminal/close", Some(json!({"sid": first, "client": "e2e-client"})));
    assert_eq!(st, 204, "{b}");
    let code = close_code(&mut ws);
    assert!(matches!(code, 4002 | 1000), "{code}");

    let (mut ws, second) = terminal(&addr);
    assert_ne!(second, first);
    for op in ["stop", "reset", "start"] {
        let (st, b) = call(&addr, "POST", &format!("/api/modules/terminal/{op}"), None);
        assert_eq!(st, 204, "{op}: {b}");
    }
    let code = close_code(&mut ws);
    assert!(matches!(code, 1001 | 1000), "{code}");
    until_event(&ev, invalidated("modules", "stopped"));
    until_running(&addr, &ev, "terminal");

    let (mut ws, _) = terminal(&addr);
    let t = Instant::now();
    kill("-INT", up.pid);
    let st = up.wait();
    // Модуль вышел сам, в срок B18: ядро убило бы его через 5 с.
    assert!(t.elapsed() < Duration::from_millis(4500), "{:?}", t.elapsed());
    seen.extend(rx.try_iter());
    assert_eq!(st.code(), Some(0), "{seen:#?}");
    assert_eq!(alive(&d), [] as [&str; 0]);
    stopped_clean(&d, "terminal");
    let code = close_code(&mut ws);
    assert!(matches!(code, 1001 | 1000), "{code}");
    assert!(!d.join("data/modules/terminal.json").exists());
}

/// Код выхода и журнал `awgm-core cleanup`. Всё — под `d`: без `--sys-root` он снял бы файлы этой
/// машины, а RCI и шина ndm — фейки.
fn cleanup(d: &Path) -> (Option<i32>, String) {
    let log = d.join("cleanup.log");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let code = rt.block_on(async {
        let ndms = Arc::new(FakeNdms::start(KN1810).await);
        ndm_bus(&d.join("root/var/run/ndm.event.socket"), ndms.clone());
        let child = Command::new(bins().join("awgm-core"))
            .args(["cleanup", "--rci", &ndms.addr().to_string(), "--data-dir"])
            .arg(d.join("data"))
            .arg("--sys-root")
            .arg(d.join("root"))
            .stdin(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        tokio::task::spawn_blocking(move || exit_within(child, WAIT)).await.unwrap().code()
    });
    (code, std::fs::read_to_string(log).unwrap())
}

// B2, B5–B7, B12, B13, B17, B22, B26: `hello` из архива `pack-modules.sh` — настоящие ядро,
// `awgm-fetch` и модуль. Мутации: ядро ищет `awgm-fetch` не рядом с собой; hello не знает
// `uninstall`; удаление стирает файл данных; `up` по SIGINT выходит, убив ядро → красный.
#[test]
fn up_release_install_end_to_end() {
    check_bins();
    let d = TmpDir::new("rel");
    let pack = d.join("pack");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let out = Command::new("bash")
        .arg(repo.join("scripts/pack-modules.sh"))
        .args(["--arch", std::env::consts::ARCH, "--no-ui", "--devkit", env!("CARGO_BIN_EXE_awgm-devkit"), "--bins"])
        .arg(bins())
        .arg("--out")
        .arg(&pack)
        .arg("hello")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let Dev { mut up, mut seen, addr, ev, rx } = start_up(&["--release", pack.to_str().unwrap()], &d);
    let catalog = || {
        let (st, b) = call(&addr, "GET", "/api/modules/catalog", None);
        assert_eq!(st, 200, "{b}");
        serde_json::from_str::<Value>(&b).unwrap()
    };
    // Операция целиком: принята, прошла без отказа. Возврат — события до её конца.
    let run = |op: &str, body: Option<Value>| {
        let (st, b) = call(&addr, "POST", &format!("/api/modules/hello/{op}"), body);
        assert_eq!(st, 202, "{b}");
        let seen = until_event(&ev, invalidated("modules", "finished"));
        assert_eq!(catalog()["errors"], json!({}), "{op}");
        seen
    };
    assert_eq!(modules(&addr), [] as [Value; 0]);
    let c = catalog();
    assert_eq!((c["modules"][0]["name"].as_str(), &c["modules"][0]["installed"]), (Some("hello"), &json!(false)), "{c}");

    // Установка: ход, раскладка, модуль работает.
    let mut steps: Vec<String> = Vec::new();
    for (name, data) in run("install", None) {
        if name == "modules:progress" {
            assert_eq!(data["name"], "hello");
            steps.push(data["step"].as_str().unwrap().to_owned());
        }
    }
    steps.dedup();
    assert_eq!(steps, ["download", "verify", "unpack", "start"]);
    let home = d.join("root/opt/lib/awg-manager/modules/hello");
    assert_eq!(std::fs::read_link(home.join("current")).unwrap(), Path::new(VERSION));
    until_running(&addr, &ev, "hello");
    assert_eq!(catalog()["modules"][0]["installed"], true);
    let (st, b) = call(&addr, "PUT", "/api/m/hello/note", Some(json!({"note": "e2e"})));
    assert_eq!(st, 204, "{b}");
    let file = d.join("data/modules/hello.json");
    let saved = std::fs::read(&file).unwrap();
    assert!(String::from_utf8_lossy(&saved).contains("e2e"));

    // Переустановка: процесс новый, заметка прежняя.
    let core = child_named(up.pid, "awgm-core");
    let first = child_named(core, "awgm-mod-hello");
    check_fetch(first);
    run("install", None);
    until_running(&addr, &ev, "hello");
    assert_ne!(child_named(core, "awgm-mod-hello"), first);
    assert_eq!(note(&addr)["note"], "e2e");

    // Удаление с настройками на месте: процесса и каталога нет, файл данных цел.
    run("uninstall", Some(json!({"settings": "keep"})));
    assert_eq!(modules(&addr), [] as [Value; 0]);
    assert_eq!(children(core), []);
    assert!(!home.exists());
    assert_eq!(std::fs::read(&file).unwrap(), saved);

    // Снова установлен — заметка прежняя (B13); SIGINT при работающем модуле не оставляет никого.
    run("install", None);
    until_running(&addr, &ev, "hello");
    assert_eq!(note(&addr)["note"], "e2e");
    assert_eq!(alive(&d), ["awgm-core", "awgm-devkit", "awgm-mod-hello"]);
    kill("-INT", up.pid);
    let st = up.wait();
    seen.extend(rx.try_iter());
    assert_eq!(st.code(), Some(0), "{seen:#?}");
    assert_eq!(alive(&d), [] as [&str; 0]);
    stopped_clean(&d, "hello");

    // Удаление пакета: модуль снят своим хуком, без отказов; файл данных цел.
    assert!(home.join("current").exists());
    let (code, log) = cleanup(&d);
    assert_eq!(code, Some(0), "{log}");
    assert!(log.lines().any(|l| l == "I модуль hello удалён") && !log.lines().any(|l| l.starts_with("E ")), "{log}");
    // Конец сохранения ядро узнало от шины, а не по сроку.
    assert!(!log.contains("сохранение"), "{log}");
    assert!(!home.parent().unwrap().exists());
    assert_eq!(std::fs::read(&file).unwrap(), saved);
    assert_eq!(alive(&d), [] as [&str; 0]);
}

// Q10, Q13, B28: сторонний модуль из архива, собранного без наших скриптов, — настоящие ядро,
// `awgm-fetch` и процесс. `awgm-mod-hello` под чужим именем `ready` не получит (имя в нём зашито),
// поэтому проверяется запуск, а не `running`. Мутации: ядро не берёт `file:///`
// и в dev-сборке; строка `done` не читается → красный.
#[test]
fn up_third_party_end_to_end() {
    check_bins();
    let d = TmpDir::new("third");
    let (tree, ar) = (d.join("tree"), d.join("x-demo.tar.zst"));
    std::fs::create_dir(&tree).unwrap();
    let manifest = json!({
        "name": "x-demo", "version": "0.4.1", "contract": awgm_proto::CONTRACT, "author": "Автор", "title": {"ru": "Демо", "en": "Demo"},
        "description": {"ru": "", "en": ""}, "bin": "demo", "executors": [], "requires": {"modules": [], "kmod": false}, "capabilities": [],
        "resources": [], "streams": [], "menu": [], "ui": {"routes": []}, "schema": 1
    });
    std::fs::write(tree.join("manifest.json"), manifest.to_string()).unwrap();
    std::fs::copy(bins().join("awgm-mod-hello"), tree.join("demo")).unwrap();
    let pack = Command::new("sh").args(["-c", "tar --format=ustar -C \"$1\" -cf - . | zstd -q > \"$2\"", "sh"]).arg(&tree).arg(&ar).status().unwrap();
    assert!(pack.success());
    let Dev { mut up, mut seen, addr, ev, rx } = start_up(&["--module", "hello"], &d);
    let post = |path: &str, body: Value| {
        let (st, b) = call(&addr, "POST", &format!("/api/modules/{path}"), Some(body));
        assert_eq!(st, 202, "{b}");
        until_event(&ev, invalidated("modules", "finished"));
        serde_json::from_str::<Value>(&call(&addr, "GET", "/api/modules/catalog", None).1).unwrap()
    };
    // Узел не отвечает: отказ называет его, но не ссылку.
    let c = post("probe", json!({"url": "https://127.0.0.1:1/SECRET?key=SECRET"}));
    assert_eq!((&c["probeError"]["code"], &c["pending"]), (&json!("download_failed"), &Value::Null), "{c}");
    assert!(!c.to_string().contains("SECRET"), "{c}");

    let url = format!("file://{}", ar.display());
    let c = post("probe", json!({"url": url}));
    let p = &c["pending"];
    assert_eq!((&c["probeError"], &p["name"], &p["version"], &p["source"]), (&Value::Null, &json!("x-demo"), &json!("0.4.1"), &json!(url)), "{c}");
    assert_eq!(p["size"], std::fs::metadata(&ar).unwrap().len());
    let mods = d.join("root/opt/lib/awg-manager/modules");
    let staged = std::fs::read_dir(&mods).unwrap().map(|e| e.unwrap().file_name());
    assert_eq!(staged.collect::<Vec<_>>(), [".staging"]);

    let c = post("confirm", json!({"sha256": p["sha256"]}));
    assert_eq!((&c["errors"], &c["pending"]), (&json!({}), &Value::Null), "{c}");
    let row = modules(&addr).into_iter().find(|m| m["name"] == "x-demo").unwrap();
    assert_eq!((&row["source"], &row["version"]), (&json!("thirdParty"), &json!("0.4.1")));
    // Процесс запущен: его строка в журнале ядра.
    until_line(&rx, &mut seen, |l| l.contains(" [x-demo] ").then_some(()));
    let home = mods.join("x-demo");
    assert_eq!(std::fs::read_link(home.join("current")).unwrap(), Path::new("0.4.1"));
    let origin: Value = serde_json::from_slice(&std::fs::read(home.join("0.4.1/origin.json")).unwrap()).unwrap();
    assert_eq!(origin, json!({"url": url, "sha256": p["sha256"]}));
    assert!(!mods.join(".staging").exists());

    let c = post("x-demo/uninstall", json!({"settings": "delete", "force": true}));
    assert_eq!(c["errors"], json!({}));
    assert!(!home.exists());
    kill("-TERM", up.pid);
    assert!(up.wait().success(), "{seen:#?}");
    seen.extend(rx.try_iter());
    assert!(!seen.iter().any(|l| l.contains("SECRET")), "{seen:#?}");
}
