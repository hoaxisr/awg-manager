//! Модуль целиком против фейка ядра: `run` на сокете в `TmpDir`, запросы — как их шлёт прокси.

use super::*;
use awgm_devkit::TmpDir;
use awgm_proto::testkit::{FakeCore, Recorded};
use awgm_proto::{HEADER_CORE_VERSION, VERSION, env as ev};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::PathBuf;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// Фейк ядра и окружение §0. Пути сокетов короткие (`c.sock`, `m.sock`) — предел `sun_path`.
struct H {
    d: TmpDir,
    fake: FakeCore,
    env: HashMap<&'static str, String>,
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
        H { d, fake, env }
    }

    fn data(&self) -> PathBuf {
        self.d.join("data/mcp.json")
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
        let task = tokio::spawn(run(move |k| env.get(k).cloned(), stopped));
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
    for headers in [&[(HEADER_CORE_VERSION, "0.0.0")][..], &[]] {
        let (s, v) = h.send("GET", "/api/m/mcp/keys", headers, "").await;
        assert_eq!((s, v["code"].as_str()), (409, Some("version_mismatch")), "{v}");
    }
    assert_eq!(m.stop().await, exit::OK);
}

// Транспорта нет: адрес MCP не обслуживается. Мутация: маршрут на `rpc` → красный.
#[tokio::test]
async fn b47_mcp_address_is_not_served() {
    let h = H::new("b47").await;
    let m = h.started().await;
    for method in ["POST", "GET"] {
        let (s, v) = h.send(method, "/api/m/mcp/rpc", &[(HEADER_CORE_VERSION, VERSION)], "{}").await;
        assert_eq!((s, v["code"].as_str()), (404, Some("not_found")), "{method}: {v}");
    }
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
