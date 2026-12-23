//! Модуль целиком против фейка ядра: `run` на сокете в `TmpDir`, запросы — как их шлёт прокси.

use super::*;
use awgm_devkit::TmpDir;
use awgm_proto::manifest::{Manifest, stamp};
use awgm_proto::testkit::{FakeCore, Recorded};
use awgm_proto::{HEADER_CORE_VERSION, VERSION, env as ev};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::PathBuf;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::api::{KEYS_PATH, SETTINGS_PATH};

/// Фейк ядра и окружение §0. Пути сокетов короткие (`c.sock`, `m.sock`) — предел `sun_path`.
struct H {
    d: TmpDir,
    fake: FakeCore,
    env: HashMap<&'static str, String>,
    used: Arc<LastUsed>,
}

/// Запущенный модуль.
struct Running {
    task: JoinHandle<u8>,
    stop: oneshot::Sender<()>,
}

impl Running {
    async fn stop(self) -> u8 {
        self.stop.send(()).unwrap();
        self.task.await.unwrap()
    }
}

impl H {
    async fn new(name: &str) -> H {
        let d = TmpDir::new(name);
        std::fs::create_dir(d.join("data")).unwrap();
        let fake = FakeCore::start(&d.join("c.sock")).await;
        let p = |s: &str| d.join(s).to_string_lossy().into_owned();
        let env = HashMap::from([
            (ev::CORE_SOCK, p("c.sock")),
            (ev::MODULE_SOCK, p("m.sock")),
            (ev::MODULE_DIR, p("mod")),
            (ev::DATA_FILE, p("data/mcp.json")),
            (ev::RUN_DIR, p("run")),
            (ev::CORE_VERSION, VERSION.to_owned()),
        ]);
        H { d, fake, env, used: Arc::default() }
    }

    fn data(&self) -> PathBuf {
        self.d.join("data/mcp.json")
    }

    fn file(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.data()).unwrap()).unwrap()
    }

    fn sock(&self) -> PathBuf {
        self.d.join("m.sock")
    }

    fn spawn(&self) -> Running {
        let env = self.env.clone();
        let (stop, rx) = oneshot::channel::<()>();
        let stopped = async move {
            let _ = rx.await;
        };
        let task = tokio::spawn(run(move |k| env.get(k).cloned(), stopped, self.used.clone()));
        Running { task, stop }
    }

    /// `run` до приёма фейком `POST /ready`; модуль вышел раньше — провал с его кодом.
    async fn started(&self) -> Running {
        let mut ready = self.hits("POST", "/ready");
        let mut m = self.spawn();
        tokio::select! {
            _ = ready.recv() => {}
            c = &mut m.task => panic!("модуль вышел до ready: {c:?}"),
        }
        m
    }

    /// Каждый принятый фейком запрос с `method` и префиксом `path` — в канал, при приёме.
    fn hits(&self, method: &str, path: &str) -> mpsc::UnboundedReceiver<Recorded> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.fake.on(method, path, move |r| {
            let _ = tx.send(r.clone());
        });
        rx
    }

    /// Тела событий, отправленных модулем ядру.
    fn events(&self) -> Vec<Value> {
        let all = self.fake.requests().into_iter();
        all.filter(|r| r.method == "POST" && r.path == "/events").map(|r| r.body).collect()
    }

    /// Запрос к сокету модуля с данными заголовками.
    async fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, Value) {
        let s = tokio::net::UnixStream::connect(self.sock()).await.unwrap();
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s)).await.unwrap();
        tokio::spawn(conn);
        let mut req = hyper::Request::builder().method(method).uri(path).header("host", "localhost");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let resp = tx.send_request(req.body(Full::new(Bytes::from(body.to_owned()))).unwrap()).await.unwrap();
        let status = resp.status().as_u16();
        let b = resp.into_body().collect().await.unwrap().to_bytes();
        (status, if b.is_empty() { Value::Null } else { serde_json::from_slice(&b).unwrap() })
    }

    /// Как прокси ядра: с версией ядра.
    async fn call(&self, method: &str, path: &str, body: &str) -> (u16, Value) {
        self.send(method, path, &[(HEADER_CORE_VERSION, VERSION)], body).await
    }

    async fn create(&self, body: &str) -> Value {
        let (s, v) = self.call("POST", KEYS_PATH, body).await;
        assert_eq!(s, 201, "{v}");
        v
    }

    async fn list(&self) -> Vec<Value> {
        let (s, v) = self.call("GET", KEYS_PATH, "").await;
        assert_eq!(s, 200, "{v}");
        v.as_array().unwrap().clone()
    }

    async fn revoke(&self, id: &str) -> (u16, Value) {
        self.call("DELETE", &format!("{KEYS_PATH}/{id}"), "").await
    }
}

fn names(list: &[Value]) -> Vec<&str> {
    list.iter().map(|k| k["name"].as_str().unwrap()).collect()
}

fn mtime(p: &std::path::Path) -> (u64, i64, i64) {
    let m = std::fs::metadata(p).unwrap();
    (m.ino(), m.mtime(), m.mtime_nsec())
}

fn has_error(lines: &[String], parts: &[&str]) -> bool {
    lines.iter().any(|l| l.starts_with("E ") && parts.iter().all(|p| l.contains(p)))
}

// Мутации: `ready` до `events` → порядок другой; сокет без chmod → права не 0600; не снимать
// старый файл → bind падает; создавать файл данных на старте — красный.
#[tokio::test]
async fn b44_start_order() {
    let h = H::new("b44").await;
    std::fs::write(h.sock(), b"old").unwrap();
    let (tx, mut seen) = mpsc::unbounded_channel();
    let sock = h.sock();
    h.fake.on("POST", "/ready", move |_| {
        let m = std::fs::metadata(&sock).ok().map(|m| (m.file_type().is_socket(), m.permissions().mode() & 0o777));
        let _ = tx.send(m);
    });
    let m = h.started().await;
    assert_eq!(seen.recv().await.unwrap(), Some((true, 0o600)));
    let got: Vec<(String, String)> = h.fake.requests().into_iter().map(|r| (r.method, r.path)).collect();
    assert_eq!(got, [("GET", "/events"), ("POST", "/ready")].map(|(m, p)| (m.to_owned(), p.to_owned())));
    assert_eq!(h.fake.requests()[1].body, json!({"version": VERSION, "contract": awgm_proto::CONTRACT}));
    assert!(!h.data().exists());
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: снимать файл сокета при выходе → файла нет; не закрывать сокет → соединение принято.
#[tokio::test]
async fn b45_stop_exits_0_and_leaves_socket_file() {
    let h = H::new("b45").await;
    let m = h.started().await;
    assert_eq!(m.stop().await, exit::OK);
    assert!(h.sock().exists());
    assert!(tokio::net::UnixStream::connect(h.sock()).await.is_err());
}

// Мутации: продолжать старт при отказе загрузки → не 78; строка без пути → красный.
#[tokio::test]
async fn b46_bad_data_file_exits_78_untouched() {
    let h = H::new("b46").await;
    let path = h.data().to_string_lossy().into_owned();
    let cases: [(&[u8], &str); 3] = [
        (br#"{"schema":1,"#, "строка 1"),
        (br#"{"schema":2,"enabled":false,"keys":[]}"#, "schema 2"),
        (br#"{"schema":1,"enabled":false,"keys":[],"x":1}"#, "`x`"),
    ];
    for (bytes, part) in cases {
        std::fs::write(h.data(), bytes).unwrap();
        awgm_proto::log::take_lines();
        assert_eq!(h.spawn().task.await.unwrap(), exit::CONFIG);
        let lines = awgm_proto::log::take_lines();
        assert!(has_error(&lines, &[path.as_str(), part]), "{lines:?}");
        assert_eq!(std::fs::read(h.data()).unwrap(), bytes);
        let files: Vec<_> = std::fs::read_dir(h.d.join("data")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(files, ["mcp.json"]);
        assert!(!h.sock().exists());
    }
    // Не читается вовсе: на месте файла каталог (и под root тоже отказ).
    std::fs::remove_file(h.data()).unwrap();
    std::fs::create_dir(h.data()).unwrap();
    assert_eq!(h.spawn().task.await.unwrap(), exit::CONFIG);
    assert!(has_error(&awgm_proto::log::take_lines(), &[path.as_str()]));
    assert_eq!(h.fake.requests(), vec![]);
}

// Мутации: строка без имени переменной или пути сокета; код не 78 → красный.
#[tokio::test]
async fn b46_bad_environment_exits_78() {
    let mut h = H::new("b46e").await;
    let sock = h.env.remove(ev::MODULE_SOCK).unwrap();
    awgm_proto::log::take_lines();
    assert_eq!(h.spawn().task.await.unwrap(), exit::CONFIG);
    assert!(has_error(&awgm_proto::log::take_lines(), &[ev::MODULE_SOCK]));
    let missing = format!("{sock}.d/m");
    h.env.insert(ev::MODULE_SOCK, missing.clone());
    assert_eq!(h.spawn().task.await.unwrap(), exit::CONFIG);
    assert!(has_error(&awgm_proto::log::take_lines(), &[&missing]));
    assert_eq!(h.fake.requests(), vec![]);
}

// Мутация: на `CoreGone` выходить с 0 → красный.
#[tokio::test]
async fn b46_core_gone_exits_75() {
    let h = H::new("b46g").await;
    let m = h.started().await;
    awgm_proto::log::take_lines();
    h.fake.refuse_events(true);
    h.fake.drop_events();
    assert_eq!(m.task.await.unwrap(), exit::CORE_GONE);
    let lines = awgm_proto::log::take_lines();
    assert!(has_error(&lines, &["поток событий ядра оборвался и не восстановился"]), "{lines:?}");
}

// Мутации: отказ `ready` пропускать → задача не кончается; любой отказ → 78 или 75 → красный.
#[tokio::test]
async fn b41_ready_refusal_exit_codes() {
    for (status, code, want) in [(409, "version_mismatch", exit::CONFIG), (500, "internal", exit::CORE_GONE)] {
        let h = H::new(&format!("b41-{status}")).await;
        h.fake.rule("POST", "/ready", status, json!({"code": code, "message": "отказ"}));
        awgm_proto::log::take_lines();
        assert_eq!(h.spawn().task.await.unwrap(), want);
        assert!(has_error(&awgm_proto::log::take_lines(), &["ready", code]));
    }
}

// Мутация: снять проверку версии или вешать её не на все пути → красный.
#[tokio::test]
async fn b40_foreign_core_version_is_409() {
    let h = H::new("b40").await;
    let m = h.started().await;
    let requests: [(&str, &str, &str); 4] = [
        ("GET", SETTINGS_PATH, ""),
        ("PUT", SETTINGS_PATH, r#"{"enabled":true}"#),
        ("POST", KEYS_PATH, r#"{"name":"a"}"#),
        ("GET", "/api/m/mcp/rpc", ""),
    ];
    for (method, path, body) in requests {
        for headers in [&[(HEADER_CORE_VERSION, "0.0.0")][..], &[]] {
            let (s, v) = h.send(method, path, headers, body).await;
            assert_eq!((s, v["code"].as_str()), (409, Some("version_mismatch")), "{method} {path}: {v}");
        }
    }
    assert!(!h.data().exists());
    assert_eq!(h.events(), Vec::<Value>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// Транспорта нет: адрес MCP не обслуживается ни с ключом, ни без, и выключенность не видна.
// Мутация: маршрут на `rpc` с любым ответом, кроме 404 → красный.
#[tokio::test]
async fn b47_mcp_address_is_not_served() {
    let h = H::new("b47").await;
    let m = h.started().await;
    let auth = format!("Bearer {}", h.create(r#"{"name":"a"}"#).await["key"].as_str().unwrap());
    for enabled in [false, true] {
        assert_eq!(h.call("PUT", SETTINGS_PATH, &json!({"enabled": enabled}).to_string()).await.0, 204);
        for (method, path) in [("POST", "/api/m/mcp/rpc"), ("GET", "/api/m/mcp/rpc"), ("POST", "/api/m/mcp/rpc/")] {
            for headers in [&[(HEADER_CORE_VERSION, VERSION)][..], &[(HEADER_CORE_VERSION, VERSION), ("authorization", &auth)]] {
                let (s, v) = h.send(method, path, headers, "{}").await;
                assert_eq!((s, v["code"].as_str()), (404, Some("not_found")), "{method} {path}: {v}");
            }
        }
    }
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: по умолчанию включён; не писать в файл; принимать незнакомое поле → красный.
#[tokio::test]
async fn b1_settings_are_read_and_changed() {
    let h = H::new("b1s").await;
    let m = h.started().await;
    assert_eq!(h.call("GET", SETTINGS_PATH, "").await, (200, json!({"enabled": false})));
    for bad in [r#"{"enabled":true,"x":1}"#, "{}", r#"{"enabled":1}"#, ""] {
        let (s, v) = h.call("PUT", SETTINGS_PATH, bad).await;
        assert_eq!((s, v["code"].as_str()), (400, Some("invalid_body")), "{bad:?}: {v}");
    }
    assert!(!h.data().exists());
    assert_eq!(h.call("PUT", SETTINGS_PATH, r#"{"enabled":true}"#).await, (204, Value::Null));
    assert_eq!(h.call("GET", SETTINGS_PATH, "").await, (200, json!({"enabled": true})));
    assert_eq!(h.file(), json!({"schema": 1, "enabled": true, "keys": []}));
    assert_eq!(std::fs::metadata(h.data()).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: не проверять имя в API; писать файл до проверки; другой код → красный.
#[tokio::test]
async fn b12_bad_name_is_400_and_file_is_kept() {
    let h = H::new("b12").await;
    let m = h.started().await;
    for name in ["  ".to_owned(), "a\nb".to_owned(), "a\u{200B}b".to_owned(), "я".repeat(65)] {
        let (s, v) = h.call("POST", KEYS_PATH, &json!({"name": name}).to_string()).await;
        assert_eq!((s, v["code"].as_str()), (400, Some("mcp.invalid_name")), "{name:?}: {v}");
    }
    assert!(!h.data().exists());
    assert_eq!(h.events(), Vec::<Value>::new());
    assert_eq!(h.create(r#"{"name":"  a  "}"#).await["name"], "a");
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: ключ или хэш в списке; открытый текст в файле, событии или журнале; другой порядок.
#[tokio::test]
async fn b13_b14_plain_key_only_in_the_creation_answer() {
    let h = H::new("b13").await;
    let m = h.started().await;
    awgm_proto::log::take_lines();
    let a = h.create(r#"{"name":"b-first"}"#).await;
    let b = h.create(r#"{"name":"a-second","readOnly":true}"#).await;
    let token = a["key"].as_str().unwrap();
    assert!(token.starts_with("awgm_") && token.len() == 69, "{token}");
    assert_ne!(token, b["key"].as_str().unwrap());
    let mut fields: Vec<&String> = a.as_object().unwrap().keys().collect();
    fields.sort();
    assert_eq!(fields, ["createdAt", "id", "key", "name", "readOnly"]);
    let record = |v: &Value| {
        let mut v = v.clone();
        v.as_object_mut().unwrap().remove("key");
        v
    };
    assert_eq!(h.list().await, [record(&a), record(&b)]);
    let stored = awgm_mod_mcp::keys::verify(&serde_json::from_value::<Data>(h.file()).unwrap().keys, token).map(|k| k.name.clone());
    assert_eq!(stored.as_deref(), Some("b-first"));
    let secret = &token["awgm_".len()..];
    for text in [h.file().to_string(), format!("{:?}", h.events()), format!("{:?}", awgm_proto::log::take_lines())] {
        assert!(!text.contains(secret), "{text}");
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B18. Мутация: по умолчанию «только чтение» или поле не доходит до файла → красный.
#[tokio::test]
async fn b18_key_is_full_unless_asked() {
    let h = H::new("b18").await;
    let m = h.started().await;
    assert_eq!(h.create(r#"{"name":"full"}"#).await["readOnly"], false);
    assert_eq!(h.create(r#"{"name":"reader","readOnly":true}"#).await["readOnly"], true);
    assert_eq!(h.file()["keys"][0]["readOnly"], false);
    assert_eq!(h.file()["keys"][1]["readOnly"], true);
    let (s, v) = h.call("POST", KEYS_PATH, r#"{"name":"x","read_only":true}"#).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("invalid_body")), "{v}");
    assert_eq!(h.list().await.len(), 2);
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: удалять не тот ключ; на незнакомый id отвечать 204 или писать файл → красный.
#[tokio::test]
async fn b15_revoke_removes_only_that_key() {
    let h = H::new("b15").await;
    let m = h.started().await;
    let mut ids = Vec::new();
    for name in ["a", "b", "c"] {
        ids.push(h.create(&json!({"name": name}).to_string()).await["id"].as_str().unwrap().to_owned());
    }
    assert_eq!(h.revoke(&ids[1]).await, (204, Value::Null));
    assert_eq!(names(&h.list().await), ["a", "c"]);
    let before = mtime(&h.data());
    for id in [ids[1].as_str(), "nope", "%ff"] {
        let (s, v) = h.revoke(id).await;
        assert_eq!((s, v["code"].as_str()), (404, Some("not_found")), "{id}: {v}");
    }
    assert_eq!(mtime(&h.data()), before);
    let (s, v) = h.call("GET", &format!("{KEYS_PATH}/{}", ids[0]), "").await;
    assert_eq!((s, v["code"].as_str()), (405, Some("method_not_allowed")), "{v}");
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: менять память до записи; отвечать 2xx или публиковать при отказе записи → красный.
#[tokio::test]
async fn b16_failed_write_keeps_the_keys() {
    let h = H::new("b16").await;
    let m = h.started().await;
    let id = h.create(r#"{"name":"kept"}"#).await["id"].as_str().unwrap().to_owned();
    let (file, list, events) = (std::fs::read(h.data()).unwrap(), h.list().await, h.events());
    // Каталог на месте временного файла хранилища: запись не проходит и под root.
    std::fs::create_dir(h.d.join("data/mcp.json.part")).unwrap();
    awgm_proto::log::take_lines();
    for (status, v) in [
        h.call("POST", KEYS_PATH, r#"{"name":"new"}"#).await,
        h.revoke(&id).await,
        h.call("PUT", SETTINGS_PATH, r#"{"enabled":true}"#).await,
    ] {
        assert_eq!((status, v["code"].as_str()), (500, Some("internal")), "{v}");
        assert!(v.get("key").is_none(), "{v}");
    }
    assert_eq!(std::fs::read(h.data()).unwrap(), file);
    assert_eq!(h.list().await, list);
    assert_eq!(h.call("GET", SETTINGS_PATH, "").await.1, json!({"enabled": false}));
    assert_eq!(h.events(), events);
    let lines = awgm_proto::log::take_lines();
    assert_eq!(lines.iter().filter(|l| l.starts_with("E файл данных не записан")).count(), 3, "{lines:?}");
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: публиковать до записи; событие без изменения; не тот ресурс → красный.
#[tokio::test]
async fn b19_events_after_successful_changes() {
    let h = H::new("b19").await;
    let m = h.started().await;
    let (tx, mut at_publish) = mpsc::unbounded_channel();
    let data = h.data();
    h.fake.on("POST", "/events", move |r| {
        let file: Option<Value> = std::fs::read(&data).ok().map(|b| serde_json::from_slice(&b).unwrap());
        let _ = tx.send((r.body.clone(), file.map(|f| (f["enabled"].clone(), f["keys"].as_array().unwrap().len()))));
    });
    let event = |resource: &str, reason: &str| json!({"resource": resource, "reason": reason});
    let id = h.create(r#"{"name":"a"}"#).await["id"].as_str().unwrap().to_owned();
    assert_eq!(at_publish.recv().await.unwrap(), (event("mcp.keys", "created"), Some((json!(false), 1))));
    assert_eq!(h.call("PUT", SETTINGS_PATH, r#"{"enabled":true}"#).await.0, 204);
    assert_eq!(at_publish.recv().await.unwrap(), (event("mcp.settings", "saved"), Some((json!(true), 1))));
    assert_eq!(h.revoke(&id).await.0, 204);
    assert_eq!(at_publish.recv().await.unwrap(), (event("mcp.keys", "revoked"), Some((json!(true), 0))));
    // То же значение и отказы — без событий.
    assert_eq!(h.call("PUT", SETTINGS_PATH, r#"{"enabled":true}"#).await.0, 204);
    assert_eq!(h.revoke(&id).await.0, 404);
    assert_eq!(h.events().len(), 3);
    // Ядро не приняло событие: изменение уже сделано, ответ прежний, в журнале `W`.
    h.fake.rule("POST", "/events", 503, json!({"code": "unavailable", "message": "m"}));
    awgm_proto::log::take_lines();
    h.create(r#"{"name":"b"}"#).await;
    let lines = awgm_proto::log::take_lines();
    assert!(lines.iter().any(|l| l.starts_with("W ") && l.contains("mcp.keys")), "{lines:?}");
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: не отдавать время; писать его в файл; хранить между запусками → красный.
#[tokio::test]
async fn b20_last_use_is_listed_and_lives_in_memory() {
    let mut h = H::new("b20").await;
    let m = h.started().await;
    let a = h.create(r#"{"name":"a"}"#).await["id"].as_str().unwrap().to_owned();
    h.create(r#"{"name":"b"}"#).await;
    let file = std::fs::read(h.data()).unwrap();
    h.used.touch(&a, 1_797_800_000);
    let list = h.list().await;
    assert_eq!(list[0]["lastUsedAt"], 1_797_800_000);
    assert!(list[1].get("lastUsedAt").is_none(), "{list:?}");
    assert_eq!(std::fs::read(h.data()).unwrap(), file);
    assert_eq!(m.stop().await, exit::OK);
    // Новый процесс: ключи те же, времени нет.
    h.used = Arc::default();
    let m = h.started().await;
    let list = h.list().await;
    assert_eq!(names(&list), ["a", "b"]);
    assert!(list.iter().all(|k| k.get("lastUsedAt").is_none()), "{list:?}");
    assert_eq!(m.stop().await, exit::OK);
}

/// Макросы печати мимо `log.rs`.
fn prints(code: &str) -> Vec<&'static str> {
    ["println", "eprintln", "print", "eprint", "dbg"].into_iter().filter(|m| code.contains(&format!("{m}!("))).collect()
}

// Мутация: `eprintln!` в `api.rs` → красный.
#[test]
fn prints_only_via_log() {
    assert_eq!(prints(&format!("{}!(\"x\");", "dbg")), ["dbg"]);
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut seen = 0;
    for e in std::fs::read_dir(&src).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("log.rs") && !p.ends_with("tests.rs") {
            assert_eq!(prints(&std::fs::read_to_string(&p).unwrap()), Vec::<&str>::new(), "{}", p.display());
            seen += 1;
        }
    }
    assert_eq!(seen, 7);
}

// Мутации: другой ключ в коде или манифесте; лишнее право; путь в `public` без транспорта.
#[test]
fn manifest_is_valid_and_matches_code() {
    let m = Manifest::parse(&stamp(include_bytes!("../manifest.json"), VERSION).unwrap()).unwrap();
    assert_eq!(m.name.as_str(), NAME);
    assert_eq!(m.bin, env!("CARGO_PKG_NAME"));
    assert_eq!(m.resources, [api::KEYS_RESOURCE, api::SETTINGS_RESOURCE]);
    assert_eq!(m.capabilities, []);
    assert!(m.public.is_empty() && m.menu.is_empty() && m.ui.routes.is_empty());
    assert_eq!(m.schema, data::SCHEMA);
}
