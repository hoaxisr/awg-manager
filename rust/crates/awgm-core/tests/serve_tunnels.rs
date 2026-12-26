//! Туннели в `serve` целиком: бинарь, фейк RCI в потоках теста, `--sys-root` и `--data-dir`
//! в каталоге теста, запросы — через `awgm-core api` с ключом (на стенде так же).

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

/// Ядро приняло соединение и молчит: `watch_events` падает по сроку, а не висит.
// Мутация: без `set_read_timeout` чтение статуса ждёт вечно — тест висит.
#[test]
#[should_panic(expected = "нет статуса")]
fn watch_events_bounded_on_silent_core() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    watch_events(&l.local_addr().unwrap().to_string(), "x", Duration::from_millis(1));
}

// Мутация: без последней проверки по истечении срока → `false`, красный. Срок нулевой —
// граница выходит сразу, без настенных часов.
#[test]
fn wait_until_rechecks_after_bound() {
    let mut n = 0;
    assert!(wait_until(Duration::ZERO, || {
        n += 1;
        n > 1
    }));
    assert_eq!(n, 2);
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

/// Отказ старта: код ≠ 0 за срок, stderr.
fn refused(args: &[&str]) -> String {
    let mut child = bin().args(args).stderr(Stdio::piped()).spawn().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    assert!(!exit_within(child, Duration::from_secs(10)).success());
    let mut err = String::new();
    stderr.read_to_string(&mut err).unwrap();
    err
}

// Читателя журнала нет (logger умер): отказ — кодом 1, а не паникой. Мутация: `eprintln!` в
// `log.rs` ядра → код 101, красный.
#[test]
fn serve_log_survives_closed_stderr() {
    let (r, w) = std::io::pipe().unwrap();
    drop(r);
    let child = bin().args(["serve", "--listen", "localhost:0"]).stderr(w).spawn().unwrap();
    assert_eq!(exit_within(child, Duration::from_secs(10)).code(), Some(1));
}

// Слушаем только адрес IPv4, и не все сразу: имени, IPv6 и `0.0.0.0` — отказ до любых действий. Мутации:
// `SocketAddr` вместо `SocketAddrV4` → на `[::]` serve стартует; без `is_unspecified` → на `0.0.0.0` — красный.
#[test]
fn serve_refuses_listen_other_than_ipv4() {
    let (d, f) = (TmpDir::new("listen"), Fake::start());
    let root = sys_root(&d, None);
    let data = d.join("data");
    for listen in ["localhost:0", "[::]:0", "0.0.0.0", "0.0.0.0:0"] {
        let err = refused(&[
            "serve", "--listen", listen, "--rci", &f.addr.to_string(),
            "--data-dir", data.to_str().unwrap(), "--sys-root", root.to_str().unwrap(),
        ]);
        assert_eq!(err, format!("E --listen {listen}: нужен IPv4-адрес с портом, не 0.0.0.0\n"));
    }
    assert_eq!(f.requests(), 0);
    assert!(!data.exists(), "каталог данных создан до отказа");
}

// B5. Адреса из `--listen` у системы нет — ядро не стартует. Мутация: `IP_FREEBIND` и на нём → красный.
#[test]
fn serve_refuses_listen_address_system_lacks() {
    let (d, f) = (TmpDir::new("lacks"), Fake::start());
    let root = sys_root(&d, None);
    let err = refused(&[
        "serve", "--listen", "192.0.2.7:0", "--rci", &f.addr.to_string(),
        "--data-dir", d.join("data").to_str().unwrap(), "--sys-root", root.to_str().unwrap(),
    ]);
    assert!(err.contains("E listen 192.0.2.7:0: "), "{err}");
}

#[test]
fn serve_refuses_firmware_below_5() {
    let (d, f) = (TmpDir::new("fw4"), Fake::start());
    let root = sys_root(&d, Some(&components("4.03.C.6.3-9")));
    let err = refused(&[
        "serve", "--listen", "127.0.0.1:0", "--rci", &f.addr.to_string(),
        "--data-dir", d.join("data").to_str().unwrap(), "--sys-root", root.to_str().unwrap(),
    ]);
    assert!(err.contains("KeeneticOS < 5.0"), "{err}");
    // Без модели выпуск не читается, но версия есть — тоже отказ (ревью T16 M1).
    std::fs::write(root.join("etc/components.xml"), r#"<components version="4.03.C.6.3-9"></components>"#).unwrap();
    let err = refused(&[
        "serve", "--listen", "127.0.0.1:0", "--rci", &f.addr.to_string(),
        "--data-dir", d.join("data").to_str().unwrap(), "--sys-root", root.to_str().unwrap(),
    ]);
    assert!(err.contains("KeeneticOS < 5.0"), "{err}");
    assert_eq!(f.requests(), 0);
    // Файла нет — старт (версия неизвестна, отказывать нечем).
    std::fs::remove_file(root.join("etc/components.xml")).unwrap();
    let s = Serve::start(&d, &root, f.addr);
    let (ok, lines) = s.term();
    assert!(ok, "{lines:?}");
    assert!(lines.iter().any(|l| l.starts_with("W ") && l.contains("версия прошивки не прочитана")), "{lines:?}");
    assert!(lines.iter().any(|l| l.starts_with("W ") && l.contains("тестовый режим")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains("SUN_LEN")), "{lines:?}");
}

#[test]
fn serve_kernel_without_module_is_error_and_silent() {
    let (d, f) = (TmpDir::new("kernel"), Fake::start());
    let root = sys_root(&d, None);
    let s = Serve::start(&d, &root, f.addr);
    let id = s.ok(&["POST", "/api/tunnels", &create_body("kernel")])["id"].as_str().unwrap().to_owned();
    s.ok(&["POST", &format!("/api/tunnels/{id}/start")]);
    wait_for(&s, "state error", || s.get(&id)["state"] == "error");
    let v = s.get(&id);
    assert_eq!(v["enabled"], true, "{v}");
    assert!(v["reason"].as_str().unwrap().contains("модул"), "{v}");
    assert_eq!(f.writes(), Vec::<Value>::new());
    let (ok, lines) = s.term();
    assert!(ok, "{lines:?}");
}

/// nativewg создан и поднят через API: `link` на `Wireguard2`, фейк видел `up:true`.
fn native_up(name: &str) -> (TmpDir, Fake, Serve, String) {
    let (d, f) = (TmpDir::new(name), Fake::start());
    let root = sys_root(&d, Some(&components("5.02.C.2.0-1")));
    let s = Serve::start(&d, &root, f.addr);
    let id = s.ok(&["POST", "/api/tunnels", &create_body("nativewg")])["id"].as_str().unwrap().to_owned();
    // Импорт принят — NDMS шлёт хук `ifcreated` с именем ядра.
    wait_for(&s, "импорт", || f.writes().iter().any(|c| c["interface"]["wireguard"].get("import").is_some()));
    let hook = |line: &[u8]| {
        std::fs::OpenOptions::new().append(true).open(root.join("var/run/awgm-core/hooks/ndm-hooks")).unwrap().write_all(line).unwrap()
    };
    hook(b"type=ifcreated&id=Wireguard2&system_name=nwg2&layer=&level=&address=&t=0.00\n");
    wait_for(&s, "link", || s.get(&id)["link"]["ndms"] == "Wireguard2");
    s.ok(&["POST", &format!("/api/tunnels/{id}/start")]);
    wait_for(&s, "up", || f.writes().iter().any(|c| c.to_string().contains(r#""up":true"#)));
    // Своя запись карту не грязнит (П1): уровень приносит хук, как от NDMS.
    hook(b"type=iflayerchanged&id=Wireguard2&system_name=nwg2&layer=conf&level=running&address=&t=0.00\n");
    wait_for(&s, "starting", || s.get(&id)["state"] == "starting");
    (d, f, s, id)
}

#[test]
fn serve_native_lifecycle_against_fake_ndms() {
    let (d, _f, s, id) = native_up("native");
    let v = s.get(&id);
    assert_eq!((v["link"]["ndms"].as_str(), v["link"]["kernel"].as_str()), (Some("Wireguard2"), Some("nwg2")), "{v}");
    assert_eq!(v["state"], "starting", "{v}");
    let disk: Value = serde_json::from_slice(&std::fs::read(d.join("data/core.json")).unwrap()).unwrap();
    assert_eq!(disk["tunnels"][&id]["enabled"], true, "{disk}");
    let (ok, lines) = s.term();
    assert!(ok, "{lines:?}");
}

// B18, Q2 установщика: поводы обновить модуль — старт ядра и подъём WAN; скачать неоткуда — каждая
// попытка оставляет одну строку `E`. Мутация: установщику отдан не счёт `Tunnels` → второй строки
// нет, красный по предохранителю.
#[test]
fn serve_updates_modules_on_start_and_wan_up() {
    let (d, f) = (TmpDir::new("modupd"), Fake::start());
    f.list.lock().unwrap()["PPPoE0"]["summary"]["layer"]["ipv4"] = json!("pending");
    let root = sys_root(&d, None);
    let lib = root.join("opt/lib/awg-manager");
    let old = lib.join("modules/aa/0.9");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("manifest.json"), "{}").unwrap();
    std::os::unix::fs::symlink("0.9", lib.join("modules/aa/current")).unwrap();
    let ar = json!({"url": "https://127.0.0.1:1/a", "size": 1, "unpackedSize": 1, "sha256": "0".repeat(64)});
    let text = json!({"ru": "А", "en": "A"});
    let c = json!({"version": awgm_proto::VERSION, "modules": [
        {"name": "aa", "title": text, "description": text, "group": "system", "requires": [], "archives": {std::env::consts::ARCH: ar}}
    ]});
    std::fs::write(lib.join("catalog.json"), c.to_string()).unwrap();
    let s = Serve::start(&d, &root, f.addr);
    let tries = |l: &[String]| l.iter().filter(|l| l.starts_with("E модуль aa: обновление: ")).count();
    wait_for(&s, "попытка старта", || tries(&s.lines.lock().unwrap()) == 1);
    let up = b"type=iflayerchanged&id=PPPoE0&system_name=ppp0&layer=ipv4&level=running&address=&t=0.00\n";
    std::fs::OpenOptions::new().append(true).open(root.join("var/run/awgm-core/hooks/ndm-hooks")).unwrap().write_all(up).unwrap();
    wait_for(&s, "попытка по подъёму WAN", || tries(&s.lines.lock().unwrap()) == 2);
    let (ok, lines) = s.term();
    assert!(ok, "{lines:?}");
    assert_eq!(tries(&lines), 2, "{lines:#?}");
}

// B23. Мутация: `Tunnels::shutdown` шлёт задачам остановку → `up:false` у фейка, красный.
#[test]
fn serve_shutdown_keeps_running_tunnel() {
    let (_d, f, s, _id) = native_up("native-term");
    let before = f.writes().len();
    let (ok, lines) = s.term();
    assert!(ok, "{lines:?}");
    let after = f.writes().split_off(before);
    let touched: Vec<&Value> =
        after.iter().filter(|c| c.to_string().contains(r#""up":false"#) || c.to_string().contains(r#""no":true"#)).collect();
    assert!(touched.is_empty(), "{touched:?}");
}

#[test]
fn cli_api_exit_code_follows_status() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    thread::spawn(move || {
        let mut c = l.accept().unwrap().0;
        read_req(&mut c);
        let body = r#"{"code":"not_found","message":"нет"}"#;
        let r = format!("HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        c.write_all(r.as_bytes()).unwrap();
    });
    let o = bin().args(["api", "--listen", &addr, "GET", "/api/nope"]).output().unwrap();
    assert!(!o.status.success());
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.starts_with("404\n") && out.contains("not_found"), "{out}");
    // Порт занят, но не слушает: отказ соединения.
    let sock = tokio::net::TcpSocket::new_v4().unwrap();
    sock.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let refused = sock.local_addr().unwrap().to_string();
    let o = bin().args(["api", "--listen", &refused, "GET", "/api/health"]).output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains(&refused), "{o:?}");
    // Не loopback — отказ до соединения (Р2).
    let o = bin().args(["api", "--listen", "192.0.2.1:80", "GET", "/api/health"]).output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("loopback"), "{o:?}");
}

#[test]
fn cli_usage_lists_api_command() {
    let o = bin().output().unwrap();
    assert!(!o.status.success());
    let t = String::from_utf8_lossy(&o.stderr);
    for want in ["api --listen <addr> [--key-file <file>] <METHOD> <path> [json]", "--sys-root <dir>"] {
        assert!(t.contains(want), "нет {want:?} в {t:?}");
    }
}
