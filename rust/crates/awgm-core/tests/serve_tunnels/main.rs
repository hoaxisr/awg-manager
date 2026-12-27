//! Туннели в `serve` целиком: бинарь, фейк RCI в потоках теста, `--sys-root` и `--data-dir`
//! в каталоге теста, запросы — через `awgm-core api` с ключом (на стенде так же).

mod refusals;
mod lifecycle;
mod cli;
mod waits;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use awgm_devkit::{TmpDir, exit_within, seed_key};
use serde_json::{Value, json};

const PRIV: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
const WAIT: Duration = Duration::from_secs(60);

/// Принятый фейком запрос: метод и тело (у GET — `Null`).
type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// Фейк RCI: список интерфейсов (`PPPoE0` — поднятый WAN), резолвер имён ядра, импорт
/// (`Wireguard2`), `up`/`description`/`no` правят список. Потоки живут до конца процесса.
struct Fake {
    addr: SocketAddr,
    seen: Seen,
    list: Arc<Mutex<Value>>,
}

impl Fake {
    fn start() -> Fake {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let seen: Seen = Arc::default();
        let list = Arc::new(Mutex::new(json!({
            "PPPoE0": {"id": "PPPoE0", "type": "PPPoE", "security-level": "public", "state": "up",
                       "summary": {"layer": {"ipv4": "running", "conf": "running"}}}
        })));
        let (s, ifaces) = (seen.clone(), list.clone());
        thread::spawn(move || {
            for conn in l.incoming() {
                let (mut c, s, list) = (conn.unwrap(), s.clone(), ifaces.clone());
                thread::spawn(move || {
                    while let Some((method, path, body)) = read_req(&mut c) {
                        s.lock().unwrap().push((method.clone(), body.clone()));
                        // GET не будит: их шлёт и сама проверка условия (`wait_for`).
                        if method != "GET" {
                            tick();
                        }
                        let reply = if method == "GET" {
                            if path == "/rci/show/interface/" { list.lock().unwrap().clone() } else { json!({}) }
                        } else {
                            match &body {
                                Value::Array(cmds) => Value::Array(cmds.iter().map(|c| answer(&list, c)).collect()),
                                c => answer(&list, c),
                            }
                        };
                        let text = reply.to_string();
                        let r = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{text}", text.len());
                        if c.write_all(r.as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Fake { addr, seen, list }
    }

    fn requests(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    /// POST записи: без резолвера имён ядра (`show`) и сохранения (`system`).
    fn writes(&self) -> Vec<Value> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "POST")
            .flat_map(|(_, b)| match b {
                Value::Array(a) => a.clone(),
                b => vec![b.clone()],
            })
            .filter(|c| c.get("show").is_none() && c.get("system").is_none())
            .collect()
    }
}

fn answer(list: &Mutex<Value>, cmd: &Value) -> Value {
    let mut list = list.lock().unwrap();
    if let Some(id) = cmd["show"]["interface"]["system-name"]["name"].as_str() {
        let k = if id == "PPPoE0" { "ppp0" } else { "" };
        return json!({"show": {"interface": {"system-name": k}}});
    }
    if cmd["interface"]["wireguard"].get("import").is_some() {
        list["Wireguard2"] = json!({"id": "Wireguard2", "type": "Wireguard", "state": "down",
                                    "summary": {"layer": {"conf": "disabled"}}});
        return json!({"interface": {"wireguard": {"import": {"created": "Wireguard2", "intersects": ""}}}});
    }
    if let Some(ifs) = cmd["interface"].as_object() {
        for (id, v) in ifs {
            if list.get(id).is_none() {
                continue;
            }
            if v["no"] == true {
                list.as_object_mut().unwrap().remove(id);
                continue;
            }
            if let Some(up) = v["up"].as_bool() {
                let conf = if up { "running" } else { "disabled" };
                list[id]["state"] = json!(if up { "up" } else { "down" });
                list[id]["summary"]["layer"]["conf"] = json!(conf);
            }
            if let Some(d) = v["description"].as_str() {
                list[id]["description"] = json!(d);
            }
        }
    }
    json!({})
}

fn read_req(c: &mut TcpStream) -> Option<(String, String, Value)> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if c.read(&mut b).ok()? == 0 {
            return None;
        }
        buf.push(b[0]);
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    let mut first = head.lines().next()?.split_whitespace();
    let (method, path) = (first.next()?.to_owned(), first.next()?.to_owned());
    let len = head
        .lines()
        .find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    c.read_exact(&mut body).ok()?;
    let body = if body.is_empty() { Value::Null } else { serde_json::from_slice(&body).unwrap() };
    Some((method, path, body))
}

/// `--sys-root`: WAN `ppp0` в sysfs, пустые `sys/module` и `proc`; `components` — тело
/// `etc/components.xml` (`None` — файла нет).
fn sys_root(d: &TmpDir, components: Option<&str>) -> PathBuf {
    let root = d.join("root");
    for p in ["sys/class/net/ppp0", "sys/module", "proc", "etc"] {
        std::fs::create_dir_all(root.join(p)).unwrap();
    }
    if let Some(c) = components {
        std::fs::write(root.join("etc/components.xml"), c).unwrap();
    }
    root
}

fn components(version: &str) -> String {
    format!(r#"<?xml version="1.0"?><components version="{version}" model="KN-1810"></components>"#)
}

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_awgm-core"))
}

/// Готовый `serve` (строка `I ядро готово`): адрес HTTP — из строки журнала, остальные
/// строки копятся.
struct Serve {
    child: Option<Child>,
    addr: String,
    key: PathBuf,
    lines: Arc<Mutex<Vec<String>>>,
    reader: Option<thread::JoinHandle<()>>,
}

impl Serve {
    fn start(d: &TmpDir, root: &Path, rci: SocketAddr) -> Serve {
        let key = seed_key(&d.join("data"));
        let mut child = bin()
            .args(["serve", "--listen", "127.0.0.1:0", "--rci", &rci.to_string(), "--data-dir"])
            .arg(d.join("data"))
            .arg("--sys-root")
            .arg(root)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let lines: Arc<Mutex<Vec<String>>> = Arc::default();
        let (tx, rx) = mpsc::channel();
        let (err, sink) = (child.stderr.take().unwrap(), lines.clone());
        let reader = thread::spawn(move || {
            let mut addr = None;
            for l in BufReader::new(err).lines() {
                let Ok(l) = l else { return };
                if let Some(a) = l.strip_prefix("I HTTP: ") {
                    addr = Some(a.to_owned());
                }
                // HTTP отвечает с первой строки, полный API — после готовности (R001).
                if l == "I ядро готово"
                    && let Some(a) = addr.take()
                {
                    let _ = tx.send(a);
                }
                sink.lock().unwrap().push(l);
                tick();
            }
        });
        // Страж — до первого возможного провала: его Drop подбирает процесс `serve`.
        let mut s = Serve { child: Some(child), addr: String::new(), key, lines, reader: Some(reader) };
        s.addr = rx.recv_timeout(WAIT).unwrap_or_else(|_| panic!("serve не стал слушать: {:?}", s.lines.lock().unwrap()));
        watch_events(&s.addr, &std::fs::read_to_string(&s.key).unwrap(), WAIT);
        s
    }

    fn api(&self, args: &[&str]) -> Output {
        bin().args(["api", "--listen", &self.addr, "--key-file"]).arg(&self.key).args(args).output().unwrap()
    }

    /// Успешный запрос: тело ответа (вторая строка вывода и дальше).
    fn ok(&self, args: &[&str]) -> Value {
        let o = self.api(args);
        assert!(o.status.success(), "{args:?}: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        let out = String::from_utf8(o.stdout).unwrap();
        let body = out.split_once('\n').map_or("", |(_, b)| b).trim();
        if body.is_empty() { Value::Null } else { serde_json::from_str(body).unwrap() }
    }

    fn get(&self, id: &str) -> Value {
        self.ok(&["GET", &format!("/api/tunnels/{id}")])
    }

    /// SIGTERM и код выхода.
    fn term(mut self) -> (bool, Vec<String>) {
        let child = self.child.take().unwrap();
        assert!(Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap().success());
        let status = exit_within(child, Duration::from_secs(120));
        // Поток stderr дочитывает до EOF: процесс вышел, труба закрыта.
        self.reader.take().unwrap().join().unwrap();
        (status.success(), self.lines.lock().unwrap().clone())
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        if let Some(c) = self.child.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Счётчик «что-то произошло»: запись у фейка RCI, строка журнала ядра, кадр `/api/events`.
/// Общий на процесс теста: чужие события только лишний раз будят проверку.
static TICK: (Mutex<u64>, Condvar) = (Mutex::new(0), Condvar::new());

fn tick() {
    *TICK.0.lock().unwrap() += 1;
    TICK.1.notify_all();
}

/// Поток `/api/events` ядра: каждый кадр (`\n\n`) — `tick`. Кончается с ядром.
fn watch_events(addr: &str, key: &str, bound: Duration) {
    let mut c = TcpStream::connect(addr).unwrap();
    c.write_all(format!("GET /api/events HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n", key.trim()).as_bytes()).unwrap();
    // Отказ (401, 503) — провал сразу, а не ожидание до предохранителя; молчание — провал
    // по `bound`. Дальше поток читается без срока: кончается с ядром.
    c.set_read_timeout(Some(bound)).unwrap();
    let mut status = Vec::new();
    let mut b = [0u8; 1];
    while !status.ends_with(b"\r\n") {
        let n = c.read(&mut b).unwrap_or_else(|e| panic!("/api/events: нет статуса за {bound:?}: {e}"));
        assert_eq!(n, 1, "/api/events: соединение закрыто до статуса");
        status.push(b[0]);
    }
    c.set_read_timeout(None).unwrap();
    let status = String::from_utf8_lossy(&status);
    assert!(status.starts_with("HTTP/1.1 200 "), "/api/events: {status}");
    thread::spawn(move || {
        let mut b = [0u8; 4096];
        let mut last = 0u8;
        while let Ok(n) = c.read(&mut b) {
            if n == 0 {
                return;
            }
            for &x in &b[..n] {
                if x == b'\n' && last == b'\n' {
                    tick();
                }
                last = x;
            }
        }
    });
}

/// Условие проверяется заново на каждое событие, без опроса по таймеру; `bound` — только
/// предохранитель, по его истечении — последняя проверка (условие могло стать истинным без
/// события). `false` — не дождались.
fn wait_until(bound: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + bound;
    loop {
        let seen = *TICK.0.lock().unwrap();
        if cond() {
            return true;
        }
        let g = TICK.0.lock().unwrap();
        let left = deadline.saturating_duration_since(Instant::now());
        let (_g, r) = TICK.1.wait_timeout_while(g, left, |t| *t == seen).unwrap();
        if r.timed_out() {
            return cond();
        }
    }
}

/// `s` — журнал ядра в сообщение отказа.
fn wait_for(s: &Serve, what: &str, cond: impl FnMut() -> bool) {
    assert!(wait_until(WAIT, cond), "не дождались: {what}; журнал: {:#?}", s.lines.lock().unwrap());
}

fn create_body(backend: &str) -> String {
    json!({
        "name": "tun", "backend": backend, "defaultRoute": false, "wan": "auto",
        "interface": {"privateKey": PRIV, "addresses": ["10.0.0.2/32"], "mtu": 1420, "dns": [],
            "awg": {"qlen": 0, "jc": 0, "jmin": 0, "jmax": 0, "s1": 0, "s2": 0, "s3": 0, "s4": 0,
                    "h1": "", "h2": "", "h3": "", "h4": ""}},
        "peer": {"publicKey": KEY, "endpoint": "192.0.2.1:51820", "allowedIps": ["0.0.0.0/0"]}
    })
    .to_string()
}
