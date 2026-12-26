//! Инструменты разработки модулей и тестов: временный каталог, фейк RCI роутера, spool хуков.
//! Крейт — только для тестов и devkit; в выпуск ядра не входит. /tmp здесь — RAM: брошенные
//! каталоги копятся, поэтому `TmpDir` удаляется вместе с содержимым и при панике (Drop на раскрутке).

pub mod auth;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use std::ops::Deref;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::time::Instant;

/// Список интерфейсов KN-1810 (`show/interface/`) — фикстура ядра.
pub const KN1810: &str = include_str!("../../awgm-core/src/ndms/testdata/show_interface_kn1810.json");

/// Имя файла spool в каталоге хуков; совпадение с ядром держит тест ядра
/// `testutil_spool_file_name_matches_core`.
pub const SPOOL_FILE: &str = "ndm-hooks";

/// Каталог в `std::env::temp_dir()`, а не в `target/`: под ним как под `--sys-root` лежат
/// сокеты (`var/run/awgm-core/core.sock`, `mod-<имя>.sock`, шина ndm), а путь сокета короче
/// 108 байт `sun_path` (SUN_LEN). Имя `awgm-<pid>-<n>-<name>` в `/tmp` даёт 65 байт до
/// `core.sock` и 81 до `mod-<16 букв>.sock`; в `rust/target/tmp` того же — 137, за пределом.
pub struct TmpDir(PathBuf);

impl TmpDir {
    /// Уникальное имя: pid + счётчик процесса, `name` — для узнаваемости при разборе.
    pub fn new(name: &str) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let d = std::env::temp_dir().join(format!(
            "awgm-{}-{}-{name}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        TmpDir(d)
    }
}

impl Deref for TmpDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Выпущенный ключ API: sha256 — в `core.json` каталога `data` (прочее в нём цело), сам ключ — в файле рядом,
/// путь которого и возвращается. Звать до старта ядра.
pub fn seed_key(data: &Path) -> PathBuf {
    const KEY: &str = "awgk_devkit";
    std::fs::create_dir_all(data).unwrap();
    let core = data.join("core.json");
    let mut v = std::fs::read(&core).map_or_else(|_| json!({"schema": 1}), |b| serde_json::from_slice(&b).unwrap());
    let hash: String = Sha256::digest(KEY).iter().map(|b| format!("{b:02x}")).collect();
    v["settings"]["auth"]["apiKeyHash"] = hash.into();
    std::fs::write(&core, v.to_string()).unwrap();
    let file = data.join("api.key");
    std::fs::write(&file, format!("{KEY}\n")).unwrap();
    // Права шире `awgm-core api` не примет.
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    file
}

/// Выход процесса не дольше `bound`: `wait` в своём потоке, без опроса. Не вышел — SIGKILL и
/// провал (процесс ещё не подобран, pid его). Для тестов, запускающих бинари.
pub fn exit_within(mut child: std::process::Child, bound: Duration) -> std::process::ExitStatus {
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait());
    });
    match rx.recv_timeout(bound) {
        Ok(s) => s.unwrap(),
        Err(_) => {
            let _ = std::process::Command::new("kill").args(["-KILL", &pid.to_string()]).status();
            panic!("процесс {pid} не вышел за {bound:?}");
        }
    }
}

/// Порт, свободный на `127.0.0.1`–`127.0.0.3`. Ниже тех, что ядро Linux раздаёт само: между выбором и занятием его не
/// возьмёт соседний тест.
pub fn free_port() -> u16 {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    loop {
        let p = 20_000 + ((std::process::id() as usize + NEXT.fetch_add(1, Ordering::Relaxed)) % 10_000) as u16;
        if (1..=3).all(|n| std::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, n], p))).is_ok()) {
            return p;
        }
    }
}

/// Строка списка `acl`, открывающая tcp-порт `n` модулю, — как её отдаёт роутер.
pub fn port_line(acl: &str, module: &str, n: u16) -> Value {
    json!({"acl": acl, "action": "permit", "protocol": "tcp", "source": "0.0.0.0", "source-mask": "0.0.0.0", "destination": "0.0.0.0",
        "destination-mask": "0.0.0.0", "dst-port-operator": "eq", "destination-port": n.to_string(), "description": format!("{module}: порт {n} [awgm:{module}/port-tcp-{n}]")})
}

/// Команда сохранения конфигурации NDMS.
pub fn is_save(v: &Value) -> bool {
    *v == json!({"system": {"configuration": {"save": {}}}})
}

/// Шина ndm: на каждое сохранение, принятое фейком, — `ConfigurationSaved` (кадр — из
/// `rci_bus_leaf_event_parsed`), время заведомо позже запроса.
/// Без неё конец сохранения ядро ждёт по своей границе (10 с).
pub fn ndm_bus(path: &Path, f: Arc<FakeNdms>) {
    const SAVED: &[u8] = b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x01\x00\x00\x00\x05event\x00\x00\x00\x00\
        \x40\x00\x00\x00\x05class\x00\x00\x00\x1fEvent::Type::ConfigurationSaved\
        \x40\x00\x00\x00\x0araise_time\x00\x00\x00\x0d999999999.000\xc0";
    let l = tokio::net::UnixListener::bind(path).unwrap();
    tokio::spawn(async move {
        loop {
            let (mut c, _) = l.accept().await.unwrap();
            let f = f.clone();
            tokio::spawn(async move {
                let saves = |r: &[Req]| r.iter().filter(|r| is_save(&r.body)).count();
                let mut n = saves(&f.requests());
                loop {
                    n += 1;
                    f.wait_reqs(|r| saves(r) >= n).await;
                    if c.write_all(SAVED).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
}

/// Как `read_req_raw`, голова — в нижнем регистре.
pub async fn read_req(s: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    read_req_raw(s).await.map(|(head, body)| (head.to_lowercase(), body))
}

/// Один запрос: голова как есть (в строке запроса — метод и путь) и тело по Content-Length. `None` —
/// клиент закрыл либо прислал не HTTP: соединение остаётся закрыть.
pub async fn read_req_raw(s: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        let n = s.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    if head.lines().next()?.split_whitespace().count() < 2 {
        return None;
    }
    let len: usize = header(&head, "content-length").map_or(Ok(0), str::parse).ok()?;
    let mut body = buf[end..].to_vec();
    while body.len() < len {
        let n = s.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Some((head, body))
}

/// Значение первого заголовка `name` (без учёта регистра имени).
pub fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).filter_map(|l| l.split_once(':')).find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
}

pub fn resp(status: &str, headers: &str, body: &str) -> String {
    format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\n{headers}\r\n{body}", body.len())
}

/// Что фейк отвечает на запись. Без правила — `Ok`.
#[derive(Debug, Clone)]
pub enum Reply {
    Ok,
    /// `status: error` с этим сообщением (форма `write::status_errors`).
    Status(&'static str),
    /// Фраза `"<id>" interface created` (rci B6); запись `id` появляется в списке.
    Created(&'static str),
    /// Ответ `interface.wireguard.import` (rci B7); запись `created` появляется в списке.
    Imported { created: &'static str, intersects: &'static str },
    /// Обрыв соединения без ответа; команда не применена.
    Transport,
    /// То же, но команда применена: ответ потерян.
    Lost,
    /// `ip http proxy`: запись заведена без `upstream`, отказ — у этого поля.
    Partial,
    /// Ответ внутреннего правила не раньше чем через срок.
    Delay(Duration, Box<Reply>),
    /// Каждый GET списка интерфейсов → 500; подстрока правила игнорируется; действует, пока
    /// правило не снято `clear_rules`.
    FailList,
    /// Тело ответа дословно; список не меняется.
    Raw(&'static str),
    /// HTTP-статус и заголовок `X-Detail` (код ошибки ndm), тело пустое. У батча — ответ на
    /// весь запрос.
    Http { status: u16, detail: &'static str },
    /// Тело 200 как есть, без разбора JSON (не-JSON, не массив на батч). У батча — ответ на
    /// весь запрос.
    Body(&'static str),
}

/// Запрос, принятый фейком. Путь — в нижнем регистре: так его отдаёт `read_req`.
#[derive(Debug, Clone)]
pub struct Req {
    pub method: String,
    pub path: String,
    pub body: Value,
    pub at: Instant,
}

#[derive(Default)]
struct FakeState {
    reqs: Vec<Req>,
    /// Записи списка по ключу фикстуры (ключ ≠ `id`: у портов он «0», «1»).
    list: serde_json::Map<String, Value>,
    rules: Vec<(String, Reply)>,
    /// Ответы на GET по началу пути (`get_rule`), путь — в нижнем регистре.
    get_rules: Vec<(String, Reply)>,
    /// Задержка ответа на GET списка интерфейсов.
    list_delay: Duration,
    /// `on_created`: с ним голая форма создания создаёт запись.
    on_created: Option<OnCreated>,
    /// Пиры, поставленные командами или `set_peer`.
    peers: Vec<FakePeer>,
    /// `peer_lag` для пиров, которым адрес поставят дальше.
    peer_lag: u32,
    /// Строки всех списков доступа по порядку (`FakeNdms::acl`).
    acl: Vec<Value>,
    /// Привязки списков на вход: интерфейс, список.
    acl_in: Vec<(String, String)>,
    /// Записи `ip http proxy` по имени — как в `show/rc/ip/http` (`FakeNdms::proxies`).
    proxies: serde_json::Map<String, Value>,
    /// `booked` и `domain` из `show/ndns` (`FakeNdms::ndns`).
    ndns: Option<(String, String)>,
}

struct FakePeer {
    iface: String,
    key: String,
    address: String,
    /// Сколько чтений ещё увидят `0.0.0.0`.
    lag: u32,
}

type OnCreated = Arc<dyn Fn(&str) + Send + Sync>;

/// Фейк RCI роутера (`127.0.0.1:0`). `conf` записи списка — `summary.layer.conf` фикстуры
/// (на живой 5.02.C.2 он есть у каждой записи: `running` у включённой, `disabled` у выключенной);
/// `up` в POST меняет его вместе с `state`.
/// Фейк пишет принятое, отвечает по правилам и ведёт список интерфейсов и их пиров (ключ и
/// адрес) ровно в объёме, описанном у `apply`, строки списков доступа (`acl_cmd`), записи
/// `ip http proxy` (`proxy_cmd`) и имя KeenDNS; остального NDMS не моделирует.
#[derive(Clone)]
pub struct FakeNdms {
    addr: SocketAddr,
    st: Arc<Mutex<FakeState>>,
    /// Будится каждым принятым запросом (`wait_reqs`).
    seen: Arc<Notify>,
}

/// Тип записи по началу id (`OpkgTun3` → `OpkgTun`), как в образцах фикстуры.
fn type_of(id: &str) -> &str {
    id.trim_end_matches(|c: char| c.is_ascii_digit())
}

fn merge(dst: &mut Value, patch: &Value) {
    match (dst, patch) {
        (Value::Object(d), Value::Object(p)) => {
            for (k, v) in p {
                merge(d.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (d, p) => *d = p.clone(),
    }
}

impl FakeState {
    fn key_of(&self, id: &str) -> Option<String> {
        self.list.iter().find(|(_, e)| e["id"] == id).map(|(k, _)| k.clone())
    }

    fn set_iface(&mut self, id: &str, patch: &Value) {
        let key = self.key_of(id).unwrap_or_else(|| id.to_owned());
        let e = self.list.entry(key).or_insert_with(|| {
            json!({"id": id, "interface-name": id, "type": type_of(id), "state": "down",
                   "summary": {"layer": {"conf": "disabled"}}})
        });
        merge(e, patch);
    }

    /// `up`, `no`, `description`, пир с endpoint и его снятие — всё, что фейк применяет к списку. Только для принятых команд.
    fn apply(&mut self, cmd: &Value, reply: &Reply) {
        let mut reply = reply;
        while let Reply::Delay(_, r) = reply {
            reply = r;
        }
        match reply {
            Reply::Created(id) => self.set_iface(id, &json!({})),
            Reply::Imported { created, .. } => self.set_iface(created, &json!({})),
            Reply::Ok | Reply::Lost => {}
            _ => return,
        }
        self.proxy_cmd(cmd);
        let Some(Value::Object(ifs)) = cmd.get("interface") else { return };
        for (id, v) in ifs {
            if v["no"] == true {
                if let Some(k) = self.key_of(id) {
                    self.list.remove(&k);
                }
                continue;
            }
            if let Some(up) = v["up"].as_bool() {
                let conf = if up { "running" } else { "disabled" };
                self.set_iface(id, &json!({"state": if up { "up" } else { "down" }, "summary": {"layer": {"conf": conf}}, "conf-layer": conf}));
            }
            if let Some(d) = v["description"].as_str() {
                self.set_iface(id, &json!({"description": d}));
            }
            for p in v["wireguard"]["peer"].as_array().into_iter().flatten() {
                let key = p["key"].as_str().unwrap_or_default();
                let address = p["endpoint"]["address"].as_str().and_then(|a| a.rsplit_once(':')).map(|(ip, _)| ip);
                if p["no"] == true || address.is_some() {
                    self.peers.retain(|q| q.iface != *id || q.key != key);
                }
                if let Some(a) = address {
                    self.peers.push(FakePeer { iface: id.clone(), key: key.into(), address: a.into(), lag: self.peer_lag });
                }
            }
        }
    }

    /// Команда `ip http proxy`; `None` — команда не о них. Как у роутера (стенд KN-1810, 22.12 и 26.12): поля
    /// вливаются в запись, не названные остаются; новой без `ssl` прошивка ставит `ssl.redirect: true`;
    /// `auth: {no: true}` убирает ключ `auth`; снятие отсутствующей — отказ.
    fn proxy_cmd(&mut self, cmd: &Value) -> Option<Value> {
        let names = cmd.pointer("/ip/http/proxy")?.as_object()?;
        let mut said = serde_json::Map::new();
        for (name, v) in names {
            if v["no"] == true {
                if self.proxies.remove(name).is_none() {
                    let why = json!({"status": "error", "code": "18483202", "ident": "Http::Manager", "message": format!("no such proxy: \"{name}\".")});
                    said.insert(name.clone(), json!({"status": [why]}));
                }
                continue;
            }
            let rec = self.proxies.entry(name.clone()).or_insert_with(|| json!({"ssl": {"redirect": true}}));
            merge(rec, v);
            if v["auth"]["no"] == true
                && let Some(o) = rec.as_object_mut()
            {
                o.remove("auth");
            }
        }
        Some(if said.is_empty() { json!({}) } else { json!({"ip": {"http": {"proxy": said}}}) })
    }

    /// `Reply::Partial`: форма ответа и записи — с роутера (26.12).
    fn proxy_partial(&mut self, cmd: &Value) -> Option<Value> {
        let mut cmd = cmd.clone();
        let (name, v) = cmd.pointer_mut("/ip/http/proxy")?.as_object_mut()?.iter_mut().next()?;
        let (name, up) = (name.clone(), v.as_object_mut()?.remove("upstream")?);
        self.proxy_cmd(&cmd);
        let said = |status: &str, code: &str, ident: &str, message: String| json!({"status": [{"status": status, "code": code, "ident": ident, "message": message}]});
        let mut of = said("message", "18483152", "Http::Manager", format!("created proxy \"{name}\"."));
        of["upstream"] = said("error", "18546804", "Http::Proxy", format!("\"{name}\": invalid upstream port: {}.", up["port"]));
        of["domain"] = json!({"ndns": said("message", "18547321", "Http::Proxy", format!("\"{name}\": enabled NDNS domain."))});
        Some(json!({"ip": {"http": {"proxy": {name: of}}}}))
    }

    /// Ответ на `show/interface/<id>/wireguard/peer` (путь — в нижнем регистре); `None` — путь не тот.
    fn peers_at(&mut self, path: &str) -> Option<Value> {
        let id = path.strip_prefix("/rci/show/interface/")?.strip_suffix("/wireguard/peer")?;
        let mut out = Vec::new();
        for p in self.peers.iter_mut().filter(|p| p.iface.to_lowercase() == id) {
            let address = if p.lag > 0 { "0.0.0.0" } else { &p.address };
            out.push(json!({"public-key": p.key, "remote-endpoint-address": address}));
            p.lag = p.lag.saturating_sub(1);
        }
        Some(Value::Array(out))
    }

    /// `show/rc/interface/`: интерфейсы списка и привязки к ним.
    fn rc_ifaces(&self) -> Value {
        let mut out = serde_json::Map::new();
        for id in self.list.values().filter_map(|e| e["id"].as_str()) {
            let groups: Vec<Value> = self.acl_in.iter().filter(|(i, _)| i == id).map(|(_, a)| json!({"acl": a, "direction": "in"})).collect();
            out.insert(id.to_owned(), if groups.is_empty() { json!({}) } else { json!({"ip": {"access-group": groups}}) });
        }
        Value::Object(out)
    }

    /// Строка списка доступа или привязка списка на вход; `None` — команда не о них. Формы ответов —
    /// стенд KN-1810, 5.02.C.2; снятие с `index` сносит весь список, как у роутера.
    fn acl_cmd(&mut self, cmd: &Value) -> Option<Value> {
        if let Some(p) = cmd["parse"].as_str() {
            let ["interface", id, "ip", "access-group", acl, "in"] = p.split(' ').collect::<Vec<_>>()[..] else { return None };
            let b = (id.to_owned(), acl.to_owned());
            if !self.acl_in.contains(&b) {
                self.acl_in.push(b);
            }
            return Some(json!({}));
        }
        let rule = |v: &Value| {
            let mut o = v.as_object().cloned().unwrap_or_default();
            o.retain(|k, _| !["no", "index", "description"].contains(&k.as_str()));
            o
        };
        let mut said = Vec::new();
        for l in cmd["access-list"].as_array()? {
            let at = self.acl.iter().position(|x| rule(x) == rule(l));
            let (status, message) = match at {
                _ if l["no"] == true && l.get("index").is_some() => {
                    self.acl.retain(|x| x["acl"] != l["acl"]);
                    ("message", "rule deleted.")
                }
                Some(i) if l["no"] == true => {
                    self.acl.remove(i);
                    ("message", "rule deleted.")
                }
                None if l["no"] == true => ("error", "no rule found to delete."),
                Some(_) => ("error", "a duplicate was found for the rule being set."),
                None => {
                    self.acl.push(l.clone());
                    ("message", "rule accepted.")
                }
            };
            said.push(json!({"status": status, "message": message}));
        }
        Some(json!({"access-list": {"status": said}}))
    }

    /// Id голой формы создания (`{"interface":{"<id>":{}}}`, `forms::create` ядра), которого
    /// нет в списке.
    fn bare_create(&self, cmd: &Value) -> Option<String> {
        let ifs = cmd.as_object().filter(|o| o.len() == 1)?.get("interface")?.as_object().filter(|o| o.len() == 1)?;
        let (id, v) = ifs.iter().next()?;
        (v.as_object().is_some_and(|o| o.is_empty()) && self.key_of(id).is_none()).then(|| id.clone())
    }

    fn posts(&self) -> Vec<Value> {
        self.reqs.iter().filter(|r| r.method == "POST").map(|r| r.body.clone()).collect()
    }

    fn rule_for(&self, cmd: &Value) -> Reply {
        let text = cmd.to_string();
        self.rules.iter().find(|(s, r)| !matches!(r, Reply::FailList) && text.contains(s.as_str())).map_or(Reply::Ok, |(_, r)| r.clone())
    }
}

fn reply_json(r: &Reply) -> Option<Value> {
    Some(match r {
        Reply::Ok | Reply::Partial | Reply::FailList => json!({}),
        Reply::Status(m) => json!({"interface": {"status": [{"status": "error", "message": m}]}}),
        Reply::Created(id) => {
            json!({"interface": {"status": [{"status": "message", "message": format!("\"{id}\" interface created.")}]}})
        }
        Reply::Imported { created, intersects } => {
            json!({"interface": {"wireguard": {"import": {"created": created, "intersects": intersects}}}})
        }
        Reply::Raw(t) => serde_json::from_str(t).unwrap(),
        Reply::Transport | Reply::Lost | Reply::Http { .. } | Reply::Body(_) => return None,
        Reply::Delay(_, r) => return reply_json(r),
    })
}

fn delay_of(r: &Reply) -> Duration {
    match r {
        Reply::Delay(d, r) => *d + delay_of(r),
        _ => Duration::ZERO,
    }
}

impl FakeNdms {
    /// `list_fixture` — JSON `show/interface/` (`ndms/testdata/show_interface_kn1810.json`).
    pub async fn start(list_fixture: &str) -> FakeNdms {
        let Value::Object(list) = serde_json::from_str(list_fixture).unwrap() else { panic!("список — не объект") };
        let st = Arc::new(Mutex::new(FakeState { list, ..FakeState::default() }));
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let (shared, seen) = (st.clone(), Arc::new(Notify::new()));
        let notify = seen.clone();
        tokio::spawn(async move {
            loop {
                let (s, _) = l.accept().await.unwrap();
                tokio::spawn(serve_conn(s, shared.clone(), notify.clone()));
            }
        });
        FakeNdms { addr, st, seen }
    }

    /// Ждать, пока принятые запросы удовлетворят `cond`: проверка — на каждом новом запросе,
    /// без опроса. Срок — у вызывающего.
    pub async fn wait_reqs(&self, cond: impl Fn(&[Req]) -> bool) {
        loop {
            let mut n = std::pin::pin!(self.seen.notified());
            // До проверки: запрос между проверкой и ожиданием не потеряется.
            n.as_mut().enable();
            if cond(&self.st.lock().unwrap().reqs) {
                return;
            }
            n.await;
        }
    }

    /// Ждать POST с этим телом.
    pub async fn wait_post(&self, body: &Value) {
        self.wait_reqs(|r| r.iter().any(|q| q.method == "POST" && q.body == *body)).await;
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn requests(&self) -> Vec<Req> {
        self.st.lock().unwrap().reqs.clone()
    }

    /// Тела POST по порядку; батч — одним элементом-массивом, как пришёл.
    pub fn posts(&self) -> Vec<Value> {
        self.st.lock().unwrap().posts()
    }

    pub fn gets(&self, path_prefix: &str) -> usize {
        self.st.lock().unwrap().reqs.iter().filter(|r| r.method == "GET" && r.path.starts_with(path_prefix)).count()
    }

    /// Забыть принятые запросы; список и правила остаются.
    pub fn clear(&self) {
        self.st.lock().unwrap().reqs.clear();
    }

    /// Первое совпавшее правило — по подстроке сериализованной команды (у батча — каждого
    /// элемента отдельно). `FailList` подстроку не смотрит.
    pub fn rule(&self, body_contains: &str, reply: Reply) {
        self.st.lock().unwrap().rules.push((body_contains.to_owned(), reply));
    }

    /// Ответ на каждый GET списка — не раньше чем через `d`.
    pub fn list_delay(&self, d: Duration) {
        self.st.lock().unwrap().list_delay = d;
    }

    /// Ответ на GET, чей путь начинается с `path_prefix` (без учёта регистра: фейк пишет
    /// путь в нижнем регистре); первое совпавшее правило. Без правила GET отдаёт список
    /// интерфейсов. `Raw` и `Body` — тело дословно.
    pub fn get_rule(&self, path_prefix: &str, reply: Reply) {
        self.st.lock().unwrap().get_rules.push((path_prefix.to_lowercase(), reply));
    }

    /// Списки доступа: строки в форме `show/rc/access-list` и привязки на вход (интерфейс, список) —
    /// посмотреть или поправить, как человек в веб-интерфейсе.
    pub fn acl<T>(&self, f: impl FnOnce(&mut Vec<Value>, &mut Vec<(String, String)>) -> T) -> T {
        let mut st = self.st.lock().unwrap();
        let st = &mut *st;
        f(&mut st.acl, &mut st.acl_in)
    }

    /// Записи `ip http proxy` — посмотреть или поправить, как человек в веб-интерфейсе.
    pub fn proxies<T>(&self, f: impl FnOnce(&mut serde_json::Map<String, Value>) -> T) -> T {
        f(&mut self.st.lock().unwrap().proxies)
    }

    /// Имя KeenDNS: `booked` и `domain`; `None` (так с начала) — не настроен.
    pub fn ndns(&self, name: Option<(&str, &str)>) {
        self.st.lock().unwrap().ndns = name.map(|(b, d)| (b.to_owned(), d.to_owned()));
    }

    pub fn clear_rules(&self) {
        let mut st = self.st.lock().unwrap();
        st.rules.clear();
        st.get_rules.clear();
    }

    /// Правка записи списка (создаёт, если id нет): `patch` вливается в JSON записи.
    pub fn set_iface(&self, id: &str, patch: Value) {
        self.st.lock().unwrap().set_iface(id, &patch);
    }

    /// Голая форма создания записи, которой нет в списке, без совпавшего правила — как у NDMS:
    /// фраза `"<id>" interface created`, запись в списке, затем `f(id)` — до ответа, так что
    /// ответ клиент получает уже после действий `f`. Без `on_created` такая форма — `Ok`.
    pub fn on_created(&self, f: impl Fn(&str) + Send + Sync + 'static) {
        self.st.lock().unwrap().on_created = Some(Arc::new(f));
    }

    /// Пир записи, уже с адресом в ядре.
    pub fn set_peer(&self, iface: &str, key: &str, address: &str) {
        self.st.lock().unwrap().peers.push(FakePeer { iface: iface.into(), key: key.into(), address: address.into(), lag: 0 });
    }

    /// Адрес, поставленный командой дальше, первые `n` чтений ещё `0.0.0.0`: NDMS отвечает на
    /// команду раньше, чем отдаёт адрес ядру.
    pub fn peer_lag(&self, n: u32) {
        self.st.lock().unwrap().peer_lag = n;
    }

    pub fn drop_iface(&self, id: &str) {
        let mut st = self.st.lock().unwrap();
        if let Some(k) = st.key_of(id) {
            st.list.remove(&k);
        }
    }
}

/// Ответ на запрос целиком: HTTP-текст или обрыв (`None`).
fn http_of(r: &Reply) -> Option<String> {
    match r {
        Reply::Transport | Reply::Lost => None,
        Reply::Http { status, detail } => Some(resp(&format!("{status} Error"), &format!("x-detail: {detail}\r\n"), "")),
        Reply::Body(t) | Reply::Raw(t) => Some(resp("200 OK", "", t)),
        Reply::Delay(_, r) => http_of(r),
        r => Some(resp("200 OK", "", &reply_json(r).unwrap_or_default().to_string())),
    }
}

async fn serve_conn(mut s: TcpStream, st: Arc<Mutex<FakeState>>, seen: Arc<Notify>) {
    while let Some((head, body)) = read_req(&mut s).await {
        let mut line = head.lines().next().unwrap().split_whitespace();
        let (method, path) = (line.next().unwrap().to_uppercase(), line.next().unwrap().to_owned());
        let body: Value = if body.is_empty() { Value::Null } else { serde_json::from_slice(&body).unwrap() };
        // Ручка devkit (`awgm-devkit ndms`), не RCI: в принятые не пишется.
        if method == "GET" && path == "/devkit/requests" {
            let posts = st.lock().unwrap().posts();
            s.write_all(resp("200 OK", "", &Value::Array(posts).to_string()).as_bytes()).await.unwrap();
            continue;
        }
        let mut created = Vec::new();
        let (wait, text) = {
            let mut g = st.lock().unwrap();
            g.reqs.push(Req { method: method.clone(), path: path.clone(), body: body.clone(), at: Instant::now() });
            seen.notify_waiters();
            if method == "GET" {
                let rule = g.get_rules.iter().find(|(p, _)| path.starts_with(p.as_str()));
                if let Some((_, r)) = rule {
                    (delay_of(r), http_of(r))
                } else if g.rules.iter().any(|(_, r)| matches!(r, Reply::FailList)) && path.starts_with("/rci/show/interface") {
                    (Duration::ZERO, Some(resp("500 Internal Server Error", "", "")))
                } else if let Some(peers) = g.peers_at(&path) {
                    (Duration::ZERO, Some(resp("200 OK", "", &peers.to_string())))
                } else if path == "/rci/show/rc/access-list" {
                    let v = if g.acl.is_empty() { json!({}) } else { json!(g.acl) };
                    (Duration::ZERO, Some(resp("200 OK", "", &v.to_string())))
                } else if path == "/rci/show/rc/ip/http" {
                    // Записей нет — ключа `proxy` нет.
                    let v = if g.proxies.is_empty() { json!({}) } else { json!({"proxy": g.proxies}) };
                    (Duration::ZERO, Some(resp("200 OK", "", &v.to_string())))
                } else if path == "/rci/show/ndns" {
                    let v = g.ndns.as_ref().map_or_else(|| json!({}), |(b, d)| json!({"booked": b, "domain": d}));
                    (Duration::ZERO, Some(resp("200 OK", "", &v.to_string())))
                } else if path == "/rci/show/rc/interface/" {
                    (Duration::ZERO, Some(resp("200 OK", "", &g.rc_ifaces().to_string())))
                } else {
                    (g.list_delay, Some(resp("200 OK", "", &Value::Object(g.list.clone()).to_string())))
                }
            } else {
                let cmds: Vec<Value> = match &body {
                    Value::Array(a) => a.clone(),
                    c => vec![c.clone()],
                };
                let mut out = Vec::new();
                let mut wait = Duration::ZERO;
                // Обрыв, `Http` или `Body` у любой команды — ответ на весь запрос.
                let mut whole = None;
                for c in &cmds {
                    let r = g.rule_for(c);
                    if matches!(r, Reply::Ok)
                        && let Some(f) = g.on_created.clone()
                        && let Some(id) = g.bare_create(c)
                    {
                        g.set_iface(&id, &json!({}));
                        out.push(json!({"interface": {"status": [{"status": "message", "message": format!("\"{id}\" interface created.")}]}}));
                        created.push((f, id));
                        continue;
                    }
                    if matches!(r, Reply::Ok)
                        && let Some(j) = g.acl_cmd(c).or_else(|| g.proxy_cmd(c))
                    {
                        out.push(j);
                        continue;
                    }
                    if matches!(r, Reply::Partial)
                        && let Some(j) = g.proxy_partial(c)
                    {
                        out.push(j);
                        continue;
                    }
                    wait = wait.max(delay_of(&r));
                    match reply_json(&r) {
                        Some(j) => out.push(j),
                        None => whole = whole.or(Some(http_of(&r))),
                    }
                    g.apply(c, &r);
                }
                let text = match whole {
                    Some(t) => t,
                    None => Some(resp("200 OK", "", &if body.is_array() { Value::Array(out) } else { out.remove(0) }.to_string())),
                };
                (wait, text)
            }
        };
        // Вне замка: `f` делает своё (файлы), фейк тем временем отвечает другим.
        for (f, id) in created {
            f(&id);
        }
        let Some(text) = text else {
            // shutdown, а не drop: EOF сразу (implementer-common).
            let _ = s.shutdown().await;
            return;
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        s.write_all(text.as_bytes()).await.unwrap();
    }
}

/// Spool хуков в своём `TmpDir`; строки — в формате скрипта хука (`ndms/hook-script.sh`).
/// Каталог spool — `<TmpDir>/hooks`, а не сам `TmpDir`: читатель берёт `flock` на каталоге
/// над spool, и общий `/tmp` у параллельных тестов дал бы «занят другим процессом».
pub struct Spool {
    _dir: TmpDir,
    hooks: PathBuf,
}

impl Spool {
    pub fn new() -> Self {
        let dir = TmpDir::new("spool");
        let hooks = dir.join("hooks");
        std::fs::create_dir(&hooks).unwrap();
        Spool { _dir: dir, hooks }
    }

    pub fn dir(&self) -> &Path {
        &self.hooks
    }

    pub fn file(&self) -> PathBuf {
        self.hooks.join(SPOOL_FILE)
    }

    /// Строка хука в формате скрипта; `kind` — `ifcreated`, `ifdestroyed`, `iflayerchanged`, `ifipchanged`, `time`.
    pub fn push_line(&self, kind: &str, id: &str, system_name: &str, layer: &str, level: &str, address: &str) {
        push_hook_line(&self.file(), kind, id, system_name, layer, level, address).unwrap();
    }
}

/// Строка хука в файл spool `file` — как `Spool::push_line`, но в чужой spool (`awgm-devkit
/// hook`, создание в `up`). Как у скрипта хука: каталог не создаётся — ядро не читает, строку
/// не копим (отказ).
pub fn push_hook_line(file: &Path, kind: &str, id: &str, system_name: &str, layer: &str, level: &str, address: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(file)?;
    // Одним write: строка не рвётся между писателями.
    let line = format!("type={kind}&id={id}&system_name={system_name}&layer={layer}&level={level}&address={address}&t=0.00\n");
    f.write_all(line.as_bytes())
}

impl Default for Spool {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Один запрос на своём соединении; ответ — до EOF (`shutdown` клиента: сервер выходит из цикла).
    async fn call(addr: SocketAddr, method: &str, path: &str, body: &str) -> (String, String) {
        let mut s = TcpStream::connect(addr).await.unwrap();
        let req = format!("{method} {path} HTTP/1.1\r\nhost: x\r\ncontent-length: {}\r\n\r\n{body}", body.len());
        s.write_all(req.as_bytes()).await.unwrap();
        s.shutdown().await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        let (head, body) = out.split_once("\r\n\r\n").unwrap();
        (head.lines().next().unwrap().to_owned(), body.to_owned())
    }

    async fn post(f: &FakeNdms, v: Value) -> Value {
        let (_, b) = call(f.addr(), "POST", "/rci/", &v.to_string()).await;
        serde_json::from_str(&b).unwrap()
    }

    /// Список фейка по `id` записи (ключ фикстуры — не id: у портов он «0», «1»).
    async fn list(f: &FakeNdms) -> std::collections::BTreeMap<String, Value> {
        let (_, b) = call(f.addr(), "GET", "/rci/show/interface/", "").await;
        let Value::Object(m) = serde_json::from_str(&b).unwrap() else { panic!("список — не объект: {b}") };
        m.into_values().map(|e| (e["id"].as_str().unwrap().to_owned(), e)).collect()
    }

    // Мутации: строку запроса не проверять; длину — `unwrap` → паника вместо закрытия, красный.
    #[tokio::test]
    async fn read_req_drops_non_http() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        for (raw, ok) in [
            ("\r\n\r\n", false),
            ("GET\r\n\r\n", false),
            ("POST /x HTTP/1.1\r\ncontent-length: abc\r\n\r\n", false),
            ("POST /x HTTP/1.1\r\ncontent-length: -1\r\n\r\n", false),
            ("POST /X HTTP/1.1\r\nContent-Length: 2\r\n\r\nab", true),
        ] {
            let mut c = TcpStream::connect(l.local_addr().unwrap()).await.unwrap();
            let (mut s, _) = l.accept().await.unwrap();
            c.write_all(raw.as_bytes()).await.unwrap();
            let got = read_req_raw(&mut s).await;
            assert_eq!(got.is_some(), ok, "{raw:?}: {got:?}");
            if let Some((head, body)) = got {
                assert!(head.starts_with("POST /X "), "{head}");
                assert_eq!(body, b"ab");
            }
        }
    }

    // Мутация: без `notify_waiters` при записи запроса → ожидание не просыпается, срок, красный.
    #[tokio::test]
    async fn wait_reqs_wakes_on_request() {
        let f = FakeNdms::start(KN1810).await;
        let addr = f.addr();
        let body = json!({"interface": {"X": {}}});
        let sent = body.clone();
        tokio::spawn(async move { post_to(addr, sent).await });
        tokio::time::timeout(Duration::from_secs(10), f.wait_post(&body)).await.expect("не разбужено");
        // Уже принятый — без ожидания.
        tokio::time::timeout(Duration::from_secs(10), f.wait_reqs(|r| r.len() == 1)).await.unwrap();
    }

    async fn post_to(addr: SocketAddr, v: Value) {
        call(addr, "POST", "/rci/", &v.to_string()).await;
    }

    #[tokio::test]
    async fn fake_records_post_bodies_in_order() {
        let f = FakeNdms::start(KN1810).await;
        let a = json!({"interface":{"A":{"up":true}}});
        let b = json!([{"interface":{"B":{}}},{"interface":{"C":{}}}]);
        let c = json!({"system":{"configuration":{"save":{}}}});
        for v in [&a, &b, &c] {
            post(&f, v.clone()).await;
        }
        call(f.addr(), "GET", "/rci/show/interface/", "").await;
        assert_eq!(f.posts(), vec![a, b, c]);
        assert_eq!(f.gets("/rci/show/interface"), 1);
        assert_eq!(f.requests().len(), 4);
        let ats: Vec<_> = f.requests().iter().map(|r| r.at).collect();
        assert!(ats.windows(2).all(|w| w[0] <= w[1]));
        f.clear();
        assert!(f.requests().is_empty());
    }

    // Мутация: `up:false` не меняет conf → красный.
    #[tokio::test]
    async fn fake_applies_up_and_no_to_list() {
        let f = FakeNdms::start(KN1810).await;
        assert_eq!(list(&f).await["OpkgTun10"]["state"], "up");
        post(&f, json!({"interface":{"OpkgTun10":{"up":false}}})).await;
        let i = list(&f).await.remove("OpkgTun10").unwrap();
        assert_eq!((&i["summary"]["layer"]["conf"], &i["conf-layer"], &i["state"]), (&json!("disabled"), &json!("disabled"), &json!("down")));
        post(&f, json!({"interface":{"OpkgTun10":{"description":"x"}}})).await;
        assert_eq!(list(&f).await["OpkgTun10"]["description"], "x");
        post(&f, json!({"interface":{"OpkgTun10":{"up":true}}})).await;
        assert_eq!(list(&f).await["OpkgTun10"]["summary"]["layer"]["conf"], "running");
        post(&f, json!({"interface":{"OpkgTun10":{"no":true}}})).await;
        assert!(!list(&f).await.contains_key("OpkgTun10"));
        f.set_iface("OpkgTun11", json!({"description":"n"}));
        assert_eq!(list(&f).await["OpkgTun11"]["description"], "n");
        f.drop_iface("OpkgTun11");
        assert!(!list(&f).await.contains_key("OpkgTun11"));
    }

    #[tokio::test(start_paused = true)]
    async fn fake_rule_reply_and_delay() {
        let f = FakeNdms::start(KN1810).await;
        f.rule("slow", Reply::Delay(Duration::from_secs(3), Box::new(Reply::Status("x"))));
        let t = Instant::now();
        let r = post(&f, json!({"interface":{"slow":{}}})).await;
        assert!(t.elapsed() >= Duration::from_secs(3));
        assert_eq!(r["interface"]["status"][0]["status"], "error");
        assert_eq!(r["interface"]["status"][0]["message"], "x");
        // Без совпавшего правила — Ok.
        assert_eq!(post(&f, json!({"interface":{"other":{}}})).await, json!({}));
        // Батч: правило — по элементам, ответ — массив той же длины.
        let r = post(&f, json!([{"interface":{"other":{}}},{"interface":{"a-fail":{}}}])).await;
        assert_eq!(r.as_array().unwrap().len(), 2);
        f.rule("a-fail", Reply::Status("y"));
        let r = post(&f, json!([{"interface":{"other":{}}},{"interface":{"a-fail":{}}}])).await;
        assert_eq!((&r[0], r[1]["interface"]["status"][0]["message"].as_str()), (&json!({}), Some("y")));
    }

    #[tokio::test]
    async fn fake_transport_and_fail_list() {
        let f = FakeNdms::start(KN1810).await;
        f.rule("cut", Reply::Transport);
        let mut s = TcpStream::connect(f.addr()).await.unwrap();
        let body = json!({"cut":1}).to_string();
        s.write_all(format!("POST /rci/ HTTP/1.1\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        assert!(out.is_empty());
        f.clear_rules();
        f.rule("", Reply::FailList);
        let (st, _) = call(f.addr(), "GET", "/rci/show/interface/", "").await;
        assert!(st.contains("500"), "{st}");
    }

    #[tokio::test]
    async fn fake_created_phrase_and_import_reply() {
        let f = FakeNdms::start(KN1810).await;
        f.rule("mk", Reply::Created("OpkgTun3"));
        let r = post(&f, json!({"interface":{"mk":{}}})).await;
        assert_eq!(r["interface"]["status"][0]["message"], "\"OpkgTun3\" interface created.", "{r}");
        assert_eq!(list(&f).await["OpkgTun3"]["type"], "OpkgTun");
        f.rule("imp", Reply::Imported { created: "Wireguard5", intersects: "Wireguard1" });
        let r = post(&f, json!({"interface":{"wireguard":{"import":"imp"}}})).await;
        assert_eq!(r["interface"]["wireguard"]["import"]["created"], "Wireguard5");
        assert_eq!(r["interface"]["wireguard"]["import"]["intersects"], "Wireguard1");
        assert!(list(&f).await.contains_key("Wireguard5"));
    }

    // Мутация: правило на любой GET → список интерфейсов не отдаётся, красный.
    #[tokio::test]
    async fn fake_get_rule_answers_by_path() {
        let f = FakeNdms::start(KN1810).await;
        f.get_rule("/rci/show/Version", Reply::Raw(r#"{"release":"5.02"}"#));
        f.get_rule("/rci/show/raw", Reply::Body("не json"));
        assert_eq!(call(f.addr(), "GET", "/rci/show/version", "").await.1, r#"{"release":"5.02"}"#);
        assert_eq!(call(f.addr(), "GET", "/rci/show/raw/x", "").await.1, "не json");
        assert!(list(&f).await.contains_key("OpkgTun10"));
    }

    // Мутации: запись заменяет прежнюю; без `ssl` ничего не ставится; `ssl` ставится и прежней; `auth` остаётся;
    // `no` не снимает; снятие отсутствующей — успех; `Lost` не применяет;
    // `Partial` записи не заводит или пишет `upstream` → красный.
    #[tokio::test]
    async fn fake_http_proxy_and_ndns() {
        let f = FakeNdms::start(KN1810).await;
        let cmd = |name: &str, v: Value| json!({"ip": {"http": {"proxy": {name: v}}}});
        let get = async |p: &'static str| serde_json::from_str::<Value>(&call(f.addr(), "GET", p, "").await.1).unwrap();
        post(&f, cmd("a", json!({"preserve-host": true, "auth": {"no": true}}))).await;
        post(&f, cmd("b", json!({"ssl": {"redirect": false}, "auth": true}))).await;
        assert_eq!(
            get("/rci/show/rc/ip/http").await,
            json!({"proxy": {"a": {"preserve-host": true, "ssl": {"redirect": true}}, "b": {"ssl": {"redirect": false}, "auth": true}}})
        );
        f.proxies(|p| p["a"] = json!({"preserve-host": true, "auth": true, "upstream": {"port": "1", "proto": "http"}}));
        assert_eq!(post(&f, cmd("a", json!({"domain": {"ndns": true}, "upstream": {"port": "2"}}))).await, json!({}));
        assert_eq!(post(&f, cmd("b", json!({"no": true}))).await, json!({}));
        let a = json!({"preserve-host": true, "auth": true, "upstream": {"port": "2", "proto": "http"}, "domain": {"ndns": true}});
        assert_eq!(f.proxies(|p| Value::Object(p.clone())), json!({"a": a}));
        post(&f, cmd("a", json!({"auth": {"no": true}}))).await;
        assert_eq!(f.proxies(|p| p["a"].get("auth").cloned()), None);
        let r = post(&f, cmd("b", json!({"no": true}))).await;
        // Дословно с роутера (26.12).
        assert_eq!(r, json!({"ip":{"http":{"proxy":{"b":{"status":[{"status":"error","code":"18483202","ident":"Http::Manager","message":"no such proxy: \"b\"."}]}}}}}));
        f.rule("\"part\"", Reply::Partial);
        let r = post(&f, cmd("part", json!({"upstream": {"port": "99999"}, "domain": {"ndns": true}}))).await;
        assert_eq!(r, json!({"ip":{"http":{"proxy":{"part":{
            "status":[{"status":"message","code":"18483152","ident":"Http::Manager","message":"created proxy \"part\"."}],
            "upstream":{"status":[{"status":"error","code":"18546804","ident":"Http::Proxy","message":"\"part\": invalid upstream port: \"99999\"."}]},
            "domain":{"ndns":{"status":[{"status":"message","code":"18547321","ident":"Http::Proxy","message":"\"part\": enabled NDNS domain."}]}},
        }}}}}));
        assert_eq!(f.proxies(|p| p.remove("part")), Some(json!({"domain": {"ndns": true}, "ssl": {"redirect": true}})));
        f.rule("proxy", Reply::Lost);
        let (mut s, body) = (TcpStream::connect(f.addr()).await.unwrap(), cmd("a", json!({"no": true})).to_string());
        s.write_all(format!("POST /rci/ HTTP/1.1\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        assert_eq!(s.read_to_end(&mut Vec::new()).await.unwrap(), 0);
        assert_eq!(f.proxies(|p| p.len()), 0);
        assert_eq!(get("/rci/show/ndns").await, json!({}));
        f.ndns(Some(("example", "crazedns.ru")));
        assert_eq!(get("/rci/show/ndns").await, json!({"booked": "example", "domain": "crazedns.ru"}));
    }

    // Мутации: `index` в снятии не смотрится; повтор строки принят; снятие не сверяет поля → красный.
    #[tokio::test]
    async fn fake_access_lists() {
        let f = FakeNdms::start(KN1810).await;
        let line = |acl: &str, port: &str| json!({"acl": acl, "action": "permit", "destination-port": port, "description": "d"});
        let cmd = |l: Value| json!({"access-list": [l]});
        let no = |mut l: Value| {
            l["no"] = json!(true);
            l
        };
        let said = |v: Value| v["access-list"]["status"][0]["message"].as_str().unwrap_or_default().to_owned();
        for p in ["1", "2"] {
            assert_eq!(said(post(&f, cmd(line("A", p))).await), "rule accepted.");
        }
        assert_eq!(said(post(&f, cmd(line("B", "1"))).await), "rule accepted.");
        assert!(said(post(&f, cmd(line("A", "1"))).await).contains("duplicate"));
        assert_eq!(said(post(&f, cmd(no(line("A", "3")))).await), "no rule found to delete.");
        assert_eq!(said(post(&f, cmd(no(line("A", "1")))).await), "rule deleted.");
        assert_eq!(f.acl(|l, _| l.clone()), [line("A", "2"), line("B", "1")]);
        post(&f, json!({"parse": "interface PPPoE0 ip access-group A in"})).await;
        let get = |p: &'static str| call(f.addr(), "GET", p, "");
        let rc: Value = serde_json::from_str(&get("/rci/show/rc/interface/").await.1).unwrap();
        assert_eq!(rc["PPPoE0"], json!({"ip": {"access-group": [{"acl": "A", "direction": "in"}]}}));
        assert_eq!(rc["Bridge0"], json!({}));
        let mut all = no(line("B", "7"));
        all["index"] = json!("b1");
        post(&f, cmd(all)).await;
        assert_eq!(serde_json::from_str::<Value>(&get("/rci/show/rc/access-list").await.1).unwrap(), json!([line("A", "2")]));
        f.acl(|l, _| l.clear());
        assert_eq!(get("/rci/show/rc/access-list").await.1, "{}");
    }

    // Мутация: отдавать принятые в обратном порядке (или GET вместе с POST) → красный.
    #[tokio::test]
    async fn fake_devkit_requests_lists_posts() {
        let f = FakeNdms::start(KN1810).await;
        let (a, b) = (json!({"interface":{"A":{"up":true}}}), json!([{"interface":{"B":{}}}]));
        post(&f, a.clone()).await;
        call(f.addr(), "GET", "/rci/show/interface/", "").await;
        post(&f, b.clone()).await;
        let (st, body) = call(f.addr(), "GET", "/devkit/requests", "").await;
        assert!(st.contains("200"), "{st}");
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), json!([a, b]));
    }

    // Мутация: звать замыкание на любой POST интерфейса → после `up` вызовов два, красный.
    #[tokio::test]
    async fn fake_on_created_called_with_id() {
        let f = FakeNdms::start(KN1810).await;
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let s = seen.clone();
        f.on_created(move |id| s.lock().unwrap().push(id.to_owned()));
        assert!(!list(&f).await.contains_key("Wireguard5"));
        let r = post(&f, json!({"interface":{"Wireguard5":{}}})).await;
        assert_eq!(r["interface"]["status"][0]["message"], "\"Wireguard5\" interface created.", "{r}");
        assert_eq!(list(&f).await["Wireguard5"]["type"], "Wireguard");
        // Не голая форма — и для id, которого нет в списке.
        post(&f, json!({"interface":{"Wireguard6":{"up":true}}})).await;
        // Уже есть в списке: голая форма не создаёт заново.
        post(&f, json!({"interface":{"Wireguard5":{}}})).await;
        assert_eq!(*seen.lock().unwrap(), ["Wireguard5"]);
    }

    #[tokio::test]
    async fn fake_http_and_body_replies() {
        let f = FakeNdms::start(KN1810).await;
        f.rule("deny", Reply::Http { status: 403, detail: "0x2312" });
        f.rule("junk", Reply::Body("[не json"));
        let mut s = TcpStream::connect(f.addr()).await.unwrap();
        let body = json!({"deny":1}).to_string();
        s.write_all(format!("POST /rci/ HTTP/1.1\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        s.shutdown().await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        assert!(out.starts_with("HTTP/1.1 403 "), "{out}");
        assert!(out.contains("x-detail: 0x2312\r\n"), "{out}");
        // Батч: `Body` у одного элемента — ответ на весь запрос.
        let (st, b) = call(f.addr(), "POST", "/rci/", &json!([{"a":1},{"junk":1}]).to_string()).await;
        assert!(st.contains("200"), "{st}");
        assert_eq!(b, "[не json");
    }
}
