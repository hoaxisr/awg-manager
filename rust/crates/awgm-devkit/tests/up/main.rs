//! `awgm-devkit up` целиком: ядро dev-сборки и модули hello, firc, terminal и mcp против фейков devkit — из
//! исходников и установкой из архива. Бинари собираются заранее (`BUILD`): `cargo test` их в нужном виде не
//! обещает.
#![cfg(feature = "e2e")]

mod signals;
mod modules;
mod terminal;
mod release;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use awgm_devkit::{FakeNdms, KN1810, TmpDir, executable, exit_within, ndm_bus};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{Message, WebSocket, client};

/// Граница каждого ожидания (READY_BOUND ядра).
const WAIT: Duration = Duration::from_secs(60);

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

/// `up` с `args` в каталоге `d` до готовности ядра: процесс, его вывод, адрес API и поток
/// событий, открытый до возврата.
struct Dev {
    up: Up,
    seen: Vec<String>,
    addr: Panel,
    ev: Receiver<(String, Value)>,
    rx: Receiver<String>,
}

/// Проверка новой версии отказывает на чтении источника: ни сети, ни лишнего `awgm-fetch` среди детей ядра.
fn no_update_check(d: &Path) {
    let dir = d.join("root/opt/etc/opkg");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("awgm.conf"), "src/gz awgm file:///\n").unwrap();
}

fn start_up(args: &[&str], d: &Path) -> Dev {
    no_update_check(d);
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
        ready |= l.starts_with("I ядро готово");
    }
    let (l, p) = account.unwrap();
    let addr = login(addr.unwrap(), &l, &p);
    let ev = events(&addr);
    let first = ev.recv_timeout(WAIT).unwrap();
    assert_eq!(first.0, "connected", "{first:?}");
    Dev { up, seen, addr, ev, rx }
}

/// Список компонентов ядро берёт из файла `up` уже после старта.
fn until_listed(addr: &Panel, ev: &Receiver<(String, Value)>) -> Value {
    loop {
        let (st, b) = call(addr, "GET", "/api/modules/catalog", None);
        assert_eq!(st, 200, "{b}");
        let c: Value = serde_json::from_str(&b).unwrap();
        if c["modules"] != json!([]) {
            return c;
        }
        until_event(ev, invalidated("modules", "catalog"));
    }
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

const BUILD: &str = "cargo build --manifest-path rust/Cargo.toml -p awgm-core -p awgm-fetch -p awgm-mod-hello -p awgm-mod-firc -p awgm-mod-terminal -p awgm-mod-mcp -p awgm-devkit --features awgm-core/dev";

fn bins() -> PathBuf {
    Path::new(env!("CARGO_BIN_EXE_awgm-devkit")).parent().unwrap().to_owned()
}

/// Архив модуля `name` из `pack-modules.sh` в `d/pack`. Страницы — заглушка входа `ui/index.js`: без него ядро
/// годными считает только модули своей версии. Репозиторий под неё — в `d`: настоящий не трогается.
fn pack(d: &Path, name: &str) -> PathBuf {
    let pack = d.join("pack");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let tree = d.join("tree");
    for file in ["scripts/pack-modules.sh", "scripts/lib/elf.sh", &format!("rust/crates/awgm-mod-{name}/manifest.json")] {
        std::fs::create_dir_all(tree.join(file).parent().unwrap()).unwrap();
        std::fs::copy(repo.join(file), tree.join(file)).unwrap();
    }
    let ui = tree.join(format!("frontend/build-modules/{name}/ui"));
    std::fs::create_dir_all(&ui).unwrap();
    std::fs::write(ui.join("index.js"), "export function mount() {}").unwrap();
    let out = Command::new("bash")
        .arg(tree.join("scripts/pack-modules.sh"))
        .args(["--arch", std::env::consts::ARCH, "--devkit", env!("CARGO_BIN_EXE_awgm-devkit"), "--bins"])
        .arg(bins())
        .arg("--out")
        .arg(&pack)
        .arg(name)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    pack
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

/// Команда devkit до её выхода.
fn devkit(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_awgm-devkit")).args(args).current_dir(env!("CARGO_MANIFEST_DIR")).stdin(Stdio::null()).output().unwrap()
}

fn note(addr: &Panel) -> Value {
    let (st, b) = call(addr, "GET", "/api/m/hello/note", None);
    assert_eq!(st, 200, "{b}");
    serde_json::from_str(&b).unwrap()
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
