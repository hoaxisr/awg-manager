//! Общий харнесс тестов: временный каталог, который удаляется вместе с содержимым при выходе
//! из теста — и при панике (Drop на раскрутке). /tmp здесь — RAM: брошенные каталоги копятся.

use serde_json::{Value, json};
use std::net::SocketAddr;
use std::ops::{Deref, RangeInclusive};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Instant;

use crate::ndms::hooks::{Hook, HookKind};

pub(crate) struct TmpDir(PathBuf);

impl TmpDir {
    /// Уникальное имя: pid + счётчик процесса, `name` — для узнаваемости при разборе.
    pub(crate) fn new(name: &str) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let d = std::env::temp_dir().join(format!(
            "awgm-core-{}-{}-{name}",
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

/// Один запрос: голова в нижнем регистре и тело по Content-Length. `None` — клиент закрыл.
pub(crate) async fn read_req(s: &mut TcpStream) -> Option<(String, Vec<u8>)> {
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
    let head = String::from_utf8_lossy(&buf[..end]).to_lowercase();
    let len: usize = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .map_or(0, |v| v.trim().parse().unwrap());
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

pub(crate) fn resp(status: &str, headers: &str, body: &str) -> String {
    format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\n{headers}\r\n{body}", body.len())
}

/// Прод-часть файла без комментариев: до тестового модуля (`#[cfg(test)]`, за которым
/// строка `… mod tests {`), а не до первого `#[cfg(test)]` — в main.rs он стоит у
/// `mod testutil;` в начале файла. `//` вне строкового литерала — до конца строки.
/// `'"'` — символ, а не начало строки.
pub(crate) fn prod_code(src: &str) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let end = lines
        .windows(2)
        .position(|w| w[0].trim() == "#[cfg(test)]" && w[1].trim_end().ends_with("mod tests {"))
        .unwrap_or(lines.len());
    let mut code = String::new();
    for line in &lines[..end] {
        let b = line.as_bytes();
        let (mut i, mut in_str, mut end) = (0, false, b.len());
        while i < b.len() {
            match b[i] {
                b'\\' if in_str => i += 1,
                b'"' => in_str = !in_str,
                b'\'' if !in_str && b[i..].starts_with(b"'\"'") => i += 2,
                b'/' if !in_str && b[i..].starts_with(b"//") => {
                    end = i;
                    break;
                }
                _ => {}
            }
            i += 1;
        }
        code.push_str(&line[..end]);
        code.push('\n');
    }
    code
}

/// Прод-код всех файлов крейта: (путь от `src/`, код). Проверка `main.rs` — гард видит
/// прод-код и за ранним `#[cfg(test)] mod testutil;` (раньше файл резался на нём).
pub(crate) fn prod_sources() -> Vec<(String, String)> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    // Весь файл — `#[cfg(test)] mod testutil;`: фейк RCI (сокеты, `show/interface`) — не прод.
    files.retain(|f| f != &src.join("testutil.rs"));
    let out: Vec<(String, String)> = files
        .iter()
        .map(|f| (f.strip_prefix(&src).unwrap().to_string_lossy().into_owned(), prod_code(&std::fs::read_to_string(f).unwrap())))
        .collect();
    assert!(out.len() > 3, "{files:?}");
    let main = out.iter().find(|(rel, _)| rel == "main.rs").expect("main.rs не найден");
    assert!(main.1.contains("async fn serve("), "сканер не видит прод-код main.rs");
    out
}

pub(crate) fn rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}


/// Что фейк отвечает на запись. Без правила — `Ok`.
#[derive(Debug, Clone)]
pub(crate) enum Reply {
    Ok,
    /// `status: error` с этим сообщением (форма `write::status_errors`).
    Status(&'static str),
    /// Фраза `"<id>" interface created` (rci B6); запись `id` появляется в списке.
    Created(&'static str),
    /// Ответ `interface.wireguard.import` (rci B7); запись `created` появляется в списке.
    Imported { created: &'static str, intersects: &'static str },
    /// Обрыв соединения без ответа.
    Transport,
    /// Ответ внутреннего правила не раньше чем через срок.
    Delay(Duration, Box<Reply>),
    /// Каждый GET списка интерфейсов → 500; подстрока правила игнорируется; действует, пока
    /// правило не снято `clear_rules`.
    FailList,
    /// Тело ответа дословно; список не меняется.
    Raw(&'static str),
}

/// Запрос, принятый фейком. Путь — в нижнем регистре: так его отдаёт `read_req`.
#[derive(Debug, Clone)]
pub(crate) struct Req {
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
    /// Задержка ответа на GET списка интерфейсов.
    list_delay: Duration,
}

/// Фейк RCI роутера (`127.0.0.1:0`). `conf` записи списка — `summary.layer.conf` фикстуры
/// (на живой 5.02.C.2 он есть у каждой записи: `running` у включённой, `disabled` у выключенной);
/// `up` в POST меняет его вместе с `state`.
/// Фейк пишет принятое, отвечает по правилам и ведёт список
/// интерфейсов ровно в объёме, описанном у `apply`; остального NDMS не моделирует.
pub(crate) struct FakeNdms {
    addr: SocketAddr,
    st: Arc<Mutex<FakeState>>,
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

    /// `up`, `no`, `description` — всё, что фейк применяет к списку. Только для принятых команд.
    fn apply(&mut self, cmd: &Value, reply: &Reply) {
        let mut reply = reply;
        while let Reply::Delay(_, r) = reply {
            reply = r;
        }
        match reply {
            Reply::Created(id) => self.set_iface(id, &json!({})),
            Reply::Imported { created, .. } => self.set_iface(created, &json!({})),
            Reply::Ok => {}
            _ => return,
        }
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
        }
    }

    fn rule_for(&self, cmd: &Value) -> Reply {
        let text = cmd.to_string();
        self.rules.iter().find(|(s, r)| !matches!(r, Reply::FailList) && text.contains(s.as_str())).map_or(Reply::Ok, |(_, r)| r.clone())
    }
}

fn reply_json(r: &Reply) -> Option<Value> {
    Some(match r {
        Reply::Ok | Reply::FailList => json!({}),
        Reply::Status(m) => json!({"interface": {"status": [{"status": "error", "message": m}]}}),
        Reply::Created(id) => {
            json!({"interface": {"status": [{"status": "message", "message": format!("\"{id}\" interface created.")}]}})
        }
        Reply::Imported { created, intersects } => {
            json!({"interface": {"wireguard": {"import": {"created": created, "intersects": intersects}}}})
        }
        Reply::Raw(t) => serde_json::from_str(t).unwrap(),
        Reply::Transport => return None,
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
    pub(crate) async fn start(list_fixture: &str) -> FakeNdms {
        let Value::Object(list) = serde_json::from_str(list_fixture).unwrap() else { panic!("список — не объект") };
        let st = Arc::new(Mutex::new(FakeState { list, ..FakeState::default() }));
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let shared = st.clone();
        tokio::spawn(async move {
            loop {
                let (s, _) = l.accept().await.unwrap();
                tokio::spawn(serve_conn(s, shared.clone()));
            }
        });
        FakeNdms { addr, st }
    }

    pub(crate) fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub(crate) fn requests(&self) -> Vec<Req> {
        self.st.lock().unwrap().reqs.clone()
    }

    /// Тела POST по порядку; батч — одним элементом-массивом, как пришёл.
    pub(crate) fn posts(&self) -> Vec<Value> {
        self.st.lock().unwrap().reqs.iter().filter(|r| r.method == "POST").map(|r| r.body.clone()).collect()
    }

    pub(crate) fn gets(&self, path_prefix: &str) -> usize {
        self.st.lock().unwrap().reqs.iter().filter(|r| r.method == "GET" && r.path.starts_with(path_prefix)).count()
    }

    /// Забыть принятые запросы; список и правила остаются.
    pub(crate) fn clear(&self) {
        self.st.lock().unwrap().reqs.clear();
    }

    /// Первое совпавшее правило — по подстроке сериализованной команды (у батча — каждого
    /// элемента отдельно). `FailList` подстроку не смотрит.
    pub(crate) fn rule(&self, body_contains: &str, reply: Reply) {
        self.st.lock().unwrap().rules.push((body_contains.to_owned(), reply));
    }

    /// Ответ на каждый GET списка — не раньше чем через `d`.
    pub(crate) fn list_delay(&self, d: Duration) {
        self.st.lock().unwrap().list_delay = d;
    }

    pub(crate) fn clear_rules(&self) {
        self.st.lock().unwrap().rules.clear();
    }

    /// Правка записи списка (создаёт, если id нет): `patch` вливается в JSON записи.
    pub(crate) fn set_iface(&self, id: &str, patch: Value) {
        self.st.lock().unwrap().set_iface(id, &patch);
    }

    pub(crate) fn drop_iface(&self, id: &str) {
        let mut st = self.st.lock().unwrap();
        if let Some(k) = st.key_of(id) {
            st.list.remove(&k);
        }
    }
}

async fn serve_conn(mut s: TcpStream, st: Arc<Mutex<FakeState>>) {
    while let Some((head, body)) = read_req(&mut s).await {
        let mut line = head.lines().next().unwrap().split_whitespace();
        let (method, path) = (line.next().unwrap().to_uppercase(), line.next().unwrap().to_owned());
        let body: Value = if body.is_empty() { Value::Null } else { serde_json::from_slice(&body).unwrap() };
        let text = {
            let mut g = st.lock().unwrap();
            g.reqs.push(Req { method: method.clone(), path: path.clone(), body: body.clone(), at: Instant::now() });
            if method == "GET" {
                if g.rules.iter().any(|(_, r)| matches!(r, Reply::FailList)) && path.starts_with("/rci/show/interface") {
                    Some((Duration::ZERO, None))
                } else {
                    Some((g.list_delay, Some(Value::Object(g.list.clone()).to_string())))
                }
            } else {
                let cmds: Vec<Value> = match &body {
                    Value::Array(a) => a.clone(),
                    c => vec![c.clone()],
                };
                let mut out = Vec::new();
                let mut wait = Duration::ZERO;
                let mut cut = false;
                for c in &cmds {
                    let r = g.rule_for(c);
                    wait = wait.max(delay_of(&r));
                    match reply_json(&r) {
                        Some(j) => out.push(j),
                        None => cut = true,
                    }
                    g.apply(c, &r);
                }
                if cut {
                    None
                } else {
                    Some((wait, Some(if body.is_array() { Value::Array(out) } else { out.remove(0) }.to_string())))
                }
            }
        };
        let Some((wait, text)) = text else {
            // shutdown, а не drop: EOF сразу (implementer-common).
            let _ = s.shutdown().await;
            return;
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        // `None` — GET списка при правиле `FailList`.
        let r = match text {
            Some(t) => resp("200 OK", "", &t),
            None => resp("500 Internal Server Error", "", ""),
        };
        s.write_all(r.as_bytes()).await.unwrap();
    }
}

/// Spool хуков в своём `TmpDir`; строки — в формате скрипта хука (`ndms/hook-script.sh`).
/// Каталог spool — `<TmpDir>/hooks`, а не сам `TmpDir`: читатель берёт `flock` на каталоге
/// над spool, и общий `/tmp` у параллельных тестов дал бы «занят другим процессом».
pub(crate) struct Spool {
    _dir: TmpDir,
    hooks: PathBuf,
}

impl Spool {
    pub(crate) fn new() -> Self {
        let dir = TmpDir::new("spool");
        let hooks = dir.join("hooks");
        std::fs::create_dir(&hooks).unwrap();
        Spool { _dir: dir, hooks }
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.hooks
    }

    pub(crate) fn file(&self) -> PathBuf {
        self.hooks.join(crate::ndms::hooks::SPOOL_FILE)
    }

    pub(crate) fn push(&self, h: &Hook) {
        use std::io::Write;
        let kind = match h.kind {
            HookKind::IfCreated => "ifcreated",
            HookKind::IfDestroyed => "ifdestroyed",
            HookKind::IfLayerChanged => "iflayerchanged",
            HookKind::IfIpChanged => "ifipchanged",
        };
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(self.file()).unwrap();
        // Одним write: строка не рвётся между писателями.
        let line = format!(
            "type={kind}&id={}&system_name={}&layer={}&level={}&address={}&t=0.00\n",
            h.id, h.system_name, h.layer, h.level, h.address
        );
        f.write_all(line.as_bytes()).unwrap();
    }

    pub(crate) fn push_all(&self, hs: &[Hook]) {
        hs.iter().for_each(|h| self.push(h));
    }
}

const HOOKCAP: &str = include_str!("tunnel/testdata/hookcap-2026-12-20.log");

/// Хуки из захвата стенда 20.12; `lines` — физические номера строк с 1. Смещение — по
/// второму столбцу (аптайм) от первой строки диапазона с аптаймом. `rename` — (id записи
/// захвата, наш id, наше имя ядра): подменяет их у хуков этой записи.
pub(crate) fn hookcap(lines: RangeInclusive<usize>, rename: Option<(&str, &str, &str)>) -> Vec<(Duration, Hook)> {
    hookcap_from(HOOKCAP, lines, rename)
}

/// Разбор текста захвата; пустые строки, `#`-заголовки секций и `ConfigurationSaved`
/// пропускаются, прочее негодное — паника с номером строки (не глотается).
fn hookcap_from(text: &str, lines: RangeInclusive<usize>, rename: Option<(&str, &str, &str)>) -> Vec<(Duration, Hook)> {
    let mut base = None;
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate().map(|(i, l)| (i + 1, l)) {
        if !lines.contains(&i) || line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = |why: &str| -> ! { panic!("hookcap: строка {i}: {why}: {line:?}") };
        let mut it = line.splitn(4, ' ');
        let (_clock, up, what, rest) = (it.next(), it.next(), it.next(), it.next());
        let (Some(up), Some(what)) = (up, what) else { bad("нет столбцов") };
        let Some(at) = parse_millis(up) else { bad("аптайм") };
        let base = *base.get_or_insert(at);
        if what == "ConfigurationSaved" {
            continue;
        }
        if what != "hook" {
            bad("не hook");
        }
        let Some(mut h) = rest.and_then(parse_hook) else { bad("не Hook { … }") };
        if let Some((_, id, name)) = rename.filter(|(from, ..)| *from == h.id) {
            h.id = id.to_owned();
            h.system_name = name.to_owned();
        }
        out.push((Duration::from_millis(at.saturating_sub(base)), h));
    }
    out
}

/// «273628.99» → миллисекунды без float: разности должны быть точными.
fn parse_millis(s: &str) -> Option<u64> {
    let (i, f) = s.split_once('.')?;
    let f = format!("{f:0<3}");
    Some(i.parse::<u64>().ok()? * 1000 + f.get(..3)?.parse::<u64>().ok()?)
}

fn parse_hook(s: &str) -> Option<Hook> {
    let s = s.strip_prefix("Hook { ")?.strip_suffix(" }")?;
    let kind = s.strip_prefix("kind: ")?.split(',').next()?;
    let q = |k: &str| -> Option<String> {
        let t = s.split_once(&format!("{k}: \""))?.1;
        Some(t.split_once('"')?.0.to_owned())
    };
    Some(Hook {
        kind: match kind {
            "IfCreated" => HookKind::IfCreated,
            "IfDestroyed" => HookKind::IfDestroyed,
            "IfLayerChanged" => HookKind::IfLayerChanged,
            "IfIpChanged" => HookKind::IfIpChanged,
            _ => return None,
        },
        id: q("id")?,
        system_name: q("system_name")?,
        layer: q("layer")?,
        level: q("level")?,
        address: q("address")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndms::hooks::{Hook, HookKind, parse_line};
    use crate::ndms::ifaces::map_from_fixture;
    use serde_json::{Value, json};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::time::Instant;

    const KN1810: &str = include_str!("ndms/testdata/show_interface_kn1810.json");
    const CAP: &str = include_str!("tunnel/testdata/hookcap-2026-12-20.log");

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

    async fn list(f: &FakeNdms) -> std::collections::BTreeMap<String, crate::ndms::ifaces::Iface> {
        let (_, b) = call(f.addr(), "GET", "/rci/show/interface/", "").await;
        map_from_fixture(&b)
    }

    #[tokio::test]
    async fn testutil_fake_records_post_bodies_in_order() {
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
    async fn testutil_fake_applies_up_and_no_to_list() {
        let f = FakeNdms::start(KN1810).await;
        assert_eq!(list(&f).await["OpkgTun10"].state, "up");
        post(&f, json!({"interface":{"OpkgTun10":{"up":false}}})).await;
        let i = list(&f).await.remove("OpkgTun10").unwrap();
        assert_eq!((i.conf.as_str(), i.state.as_str()), ("disabled", "down"));
        post(&f, json!({"interface":{"OpkgTun10":{"description":"x"}}})).await;
        assert_eq!(list(&f).await["OpkgTun10"].description, "x");
        post(&f, json!({"interface":{"OpkgTun10":{"up":true}}})).await;
        assert_eq!(list(&f).await["OpkgTun10"].conf, "running");
        post(&f, json!({"interface":{"OpkgTun10":{"no":true}}})).await;
        assert!(!list(&f).await.contains_key("OpkgTun10"));
        f.set_iface("OpkgTun11", json!({"description":"n"}));
        assert_eq!(list(&f).await["OpkgTun11"].description, "n");
        f.drop_iface("OpkgTun11");
        assert!(!list(&f).await.contains_key("OpkgTun11"));
    }

    #[tokio::test(start_paused = true)]
    async fn testutil_fake_rule_reply_and_delay() {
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
    async fn testutil_fake_transport_and_fail_list() {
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
    async fn testutil_fake_created_phrase_and_import_reply() {
        let f = FakeNdms::start(KN1810).await;
        f.rule("mk", Reply::Created("OpkgTun3"));
        let r = post(&f, json!({"interface":{"mk":{}}})).await;
        assert!(crate::ndms::write::created(&r, "OpkgTun3"), "{r}");
        assert_eq!(list(&f).await["OpkgTun3"].id, "OpkgTun3");
        f.rule("imp", Reply::Imported { created: "Wireguard5", intersects: "Wireguard1" });
        let r = post(&f, json!({"interface":{"wireguard":{"import":"imp"}}})).await;
        assert_eq!(r["interface"]["wireguard"]["import"]["created"], "Wireguard5");
        assert_eq!(r["interface"]["wireguard"]["import"]["intersects"], "Wireguard1");
        assert!(list(&f).await.contains_key("Wireguard5"));
    }

    // Мутация: `ConfigurationSaved` не пропускается / смещение от нуля → красный.
    #[test]
    fn testutil_hookcap_parses_all_lines() {
        let hs = hookcap(1..=90, None);
        assert_eq!(hs.len(), 80);
        let h = &hookcap(23..=23, None)[0].1;
        assert_eq!(
            (h.kind, h.id.as_str(), h.system_name.as_str(), h.layer.as_str(), h.level.as_str()),
            (HookKind::IfLayerChanged, "Wireguard2", "nwg2", "conf", "disabled")
        );
        let d = hookcap(64..=67, None);
        assert_eq!(d[0].0, Duration::ZERO);
        assert_eq!(d.last().unwrap().0, Duration::from_millis(420));
        assert_eq!(d.last().unwrap().1.id, "Wireguard1");
        let r = hookcap(64..=64, Some(("Wireguard1", "OpkgTun7", "t2s7")));
        assert_eq!((r[0].1.id.as_str(), r[0].1.system_name.as_str()), ("OpkgTun7", "t2s7"));
        // Другой id не трогается.
        let r = hookcap(23..=23, Some(("Wireguard1", "OpkgTun7", "t2s7")));
        assert_eq!(r[0].1.id, "Wireguard2");
    }

    #[test]
    #[should_panic(expected = "строка 2")]
    fn testutil_hookcap_garbage_line_panics_with_line_number() {
        let text = format!("{}\nnot a hook line\n", CAP.lines().next().unwrap());
        hookcap_from(&text, 1..=2, None);
    }

    #[test]
    fn testutil_hookcap_skips_comment_lines() {
        let plain = hookcap_from(CAP, 1..=90, None);
        let with = format!("{}\n# opkgtun 14 section\n", CAP.trim_end());
        assert_eq!(hookcap_from(&with, 1..=91, None), plain);
        // Физические номера строк: комментарий в середине не сдвигает нумерацию.
        let mid: String = CAP.lines().enumerate().flat_map(|(i, l)| if i == 5 { vec!["# x", l] } else { vec![l] }).map(|l| format!("{l}\n")).collect();
        assert_eq!(hookcap_from(&mid, 1..=91, None).len(), 80);
        assert_eq!(hookcap_from(&mid, 7..=7, None)[0].1, hookcap_from(CAP, 6..=6, None)[0].1);
    }

    #[test]
    fn testutil_spool_push_roundtrips_through_parse_line() {
        let sp = Spool::new();
        let hs: Vec<Hook> = hookcap(1..=5, None).into_iter().map(|(_, h)| h).collect();
        sp.push(&hs[0]);
        sp.push_all(&hs[1..]);
        let text = std::fs::read_to_string(sp.file()).unwrap();
        let back: Vec<Hook> = text.lines().map(|l| parse_line(l).unwrap()).collect();
        assert_eq!(back, hs);
        assert_eq!(sp.file().parent().unwrap(), sp.dir());
    }
}
