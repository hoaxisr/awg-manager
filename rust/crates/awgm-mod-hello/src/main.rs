//! Модуль-образец `hello` (BEHAVIOR.md): старт по MODULES.md §4, API заметки, события ядра.

mod api;
mod data;
mod log;

use std::fmt::Display;
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use awgm_proto::core::{Core, CoreError};
use awgm_proto::env::Env;
use awgm_proto::events::CoreEvent;
use awgm_proto::exit;
use tokio::net::UnixListener;

const NAME: &str = "hello";

fn main() {
    // B12: вне своих каталогов модуль ничего не создаёт — снимать нечего.
    if std::env::args().nth(1).as_deref() == Some("uninstall") {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("рантайм tokio");
    let code = rt.block_on(async {
        // Обработчик — до старта: SIGTERM во время старта идёт в `stop`, а не убивает процесс.
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("обработчик SIGTERM");
        run(|k| std::env::var(k).ok(), async move {
            term.recv().await;
        })
        .await
    });
    std::process::exit(code.into());
}

/// Модуль от чтения окружения до выхода; результат — код выхода (MODULES.md §4).
/// Сокет слушается с самого начала: до `ready` ядро к модулю запросов не проксирует (§4).
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    let env = match Env::read(get) {
        Ok(env) => env,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let store = match awgm_store::load(env.data_file.clone(), data::HELLO_SCHEMA, |w| log::warn(w)) {
        Ok(s) => s,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let listener = match bind(&env.module_sock) {
        Ok(l) => l,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let core = Core::from_env(&env, NAME.parse().expect("имя модуля годно"));
    let app = api::router(api::St { store, core: core.clone() });
    let (down, down_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let shutdown = async {
            let _ = down_rx.await;
        };
        if let Err(e) = axum::serve(listener, app).with_graceful_shutdown(shutdown).await {
            log::error(format_args!("сокет модуля: {e}"));
        }
    });
    let code = tokio::select! {
        () = stop => exit::OK,
        c = lifecycle(&core) => c,
    };
    // B7: новых соединений нет, запросы в полёте дорабатывают. Файл сокета снимает ядро.
    let _ = down.send(());
    // Ошибка — только паника задачи сервера; её текст уже в stderr.
    let _ = server.await;
    code
}

fn fail(code: u8, e: impl Display) -> u8 {
    log::error(e);
    code
}

/// Шаги §4 после сокета (B1) и разбор событий (B5, B6); возвращается только с кодом отказа.
async fn lifecycle(core: &Core) -> u8 {
    let mut events = match core.events().await {
        Ok(ev) => ev,
        Err(gone) => return fail(exit::CORE_GONE, gone),
    };
    loop {
        match events.next().await {
            Ok(CoreEvent::Connected { .. }) => break,
            Ok(_) => {}
            Err(gone) => return fail(exit::CORE_GONE, gone),
        }
    }
    let mut last = None;
    recount(core, &mut last).await;
    if let Err(e) = core.ready().await {
        // B10 (Q1): 409 — версия не та (78); прочее к настройкам модуля не относится (75).
        let code = match e {
            CoreError::Api { status: 409, .. } => exit::CONFIG,
            _ => exit::CORE_GONE,
        };
        return fail(code, format_args!("ready: {e}"));
    }
    log::info("готов");
    loop {
        match events.next().await {
            Ok(CoreEvent::Connected { .. } | CoreEvent::TunnelChanged { .. } | CoreEvent::TunnelDeleted { .. }) => recount(core, &mut last).await,
            Ok(_) => {}
            Err(gone) => return fail(exit::CORE_GONE, gone),
        }
    }
}

/// B5: число `running` перечитывается; отличается от прошлого прочитанного — инвалидация.
/// Первое чтение сравнивать не с чем; отказ — `W`, прошлое значение остаётся.
async fn recount(core: &Core, last: &mut Option<usize>) {
    match api::running(core).await {
        Ok(n) => {
            if last.is_some_and(|prev| prev != n) {
                api::publish(core, "tunnels").await;
            }
            *last = Some(n);
        }
        Err(e) => log::warn(format_args!("туннели не прочитаны: {e}")),
    }
}

/// B1: старый файл сокета снимается, новый — 0600. При выходе файл не снимается (B7): по пути
/// может лежать уже сокет следующего экземпляра.
fn bind(path: &Path) -> Result<UnixListener, String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(err(e)),
        _ => {}
    }
    let l = UnixListener::bind(path).map_err(err)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(err)?;
    Ok(l)
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_devkit::TmpDir;
    use awgm_proto::events::{CoreEvent, HookName};
    use awgm_proto::manifest::{Capability, Manifest, stamp};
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

    /// Фейк ядра на сокете в `TmpDir`, окружение §0 и запуск `run` в задаче теста. Пути
    /// сокетов короткие (`c.sock`, `m.sock`) — предел `sun_path`.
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
                (ev::DATA_FILE, p("data/hello.json")),
                (ev::RUN_DIR, p("run")),
                (ev::CORE_VERSION, VERSION.to_owned()),
            ]);
            H { d, fake, env }
        }

        fn data(&self) -> PathBuf {
            self.d.join("data/hello.json")
        }

        fn sock(&self) -> PathBuf {
            self.d.join("m.sock")
        }

        /// `run` в задаче; `stop` срабатывает по `Running::stop`.
        fn spawn(&self) -> Running {
            let env = self.env.clone();
            let (stop, rx) = oneshot::channel::<()>();
            let task = tokio::spawn(run(move |k| env.get(k).cloned(), async move {
                let _ = rx.await;
            }));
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

        fn count(&self, method: &str, path: &str) -> usize {
            self.fake.requests().iter().filter(|r| r.method == method && r.path == path).count()
        }

        /// Запрос к сокету модуля, как его шлёт прокси ядра.
        async fn call(&self, method: &str, version: Option<&str>, body: &str) -> (u16, Value) {
            let s = tokio::net::UnixStream::connect(self.sock()).await.unwrap();
            let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s)).await.unwrap();
            tokio::spawn(conn);
            let mut req = hyper::Request::builder().method(method).uri(api::NOTE_PATH).header("host", "localhost");
            if let Some(v) = version {
                req = req.header(HEADER_CORE_VERSION, v);
            }
            let resp = tx.send_request(req.body(Full::new(Bytes::from(body.to_owned()))).unwrap()).await.unwrap();
            let status = resp.status().as_u16();
            let b = resp.into_body().collect().await.unwrap().to_bytes();
            (status, if b.is_empty() { Value::Null } else { serde_json::from_slice(&b).unwrap() })
        }

        async fn get(&self) -> (u16, Value) {
            self.call("GET", Some(VERSION), "").await
        }

        async fn put(&self, body: &str) -> (u16, Value) {
            self.call("PUT", Some(VERSION), body).await
        }
    }

    /// Ответ `GET /tunnels`: пример MODULES.md §1 (фикстура `awgm-proto`) в данных состояниях.
    fn tunnels(states: &[&str]) -> Value {
        let base: Value = serde_json::from_str(include_str!("../../awgm-proto/testdata/tunnel.json")).unwrap();
        let all = states.iter().enumerate().map(|(i, s)| {
            let mut t = base.clone();
            t["id"] = json!(format!("t-aaaaa{}", char::from(b'a' + i as u8)));
            t["state"] = json!(s);
            t
        });
        Value::Array(all.collect())
    }

    fn tunnel_id() -> awgm_proto::tunnel::TunnelId {
        "t-aaaaaa".parse().unwrap()
    }

    fn mtime(p: &std::path::Path) -> (u64, i64, i64) {
        let m = std::fs::metadata(p).unwrap();
        (m.ino(), m.mtime(), m.mtime_nsec())
    }

    fn has_error(lines: &[String], parts: &[&str]) -> bool {
        lines.iter().any(|l| l.starts_with("E ") && parts.iter().all(|p| l.contains(p)))
    }

    // B1. Старый файл сокета на месте — снимается. Мутации: `ready` до `events` → порядок
    // другой; сокет без chmod → права не 0600; не снимать старый файл → bind падает, выход
    // до ready — красный.
    #[tokio::test]
    async fn hello_b1_start_order() {
        let h = H::new("b1").await;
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
        let want = [("GET", "/events"), ("GET", "/tunnels"), ("POST", "/ready")];
        assert_eq!(got, want.map(|(m, p)| (m.to_owned(), p.to_owned())));
        assert_eq!(h.fake.requests()[2].body, json!({ "version": VERSION, "contract": awgm_proto::CONTRACT }));
        assert!(!h.data().exists());
        assert_eq!(m.stop().await, exit::OK);
    }

    // B2. Мутации: считать и `starting` → 2; отдавать число, прочитанное на старте, → после
    // смены фикстуры прежнее, красный.
    #[tokio::test]
    async fn hello_b2_get_note_counts_running() {
        let h = H::new("b2").await;
        h.fake.rule("GET", "/tunnels", 200, tunnels(&["running", "starting", "stopped", "error"]));
        let m = h.started().await;
        assert_eq!(h.get().await, (200, json!({"note": "", "tunnelsRunning": 1})));
        // Читается в момент запроса, без события.
        h.fake.rule("GET", "/tunnels", 200, tunnels(&["running", "running"]));
        let before = h.count("GET", "/tunnels");
        assert_eq!(h.get().await, (200, json!({"note": "", "tunnelsRunning": 2})));
        assert_eq!(h.count("GET", "/tunnels"), before + 1);
        // Ядро отказало — 503 `unavailable`.
        h.fake.rule("GET", "/tunnels", 503, json!({"code": "unavailable", "message": "m"}));
        let (s, v) = h.get().await;
        assert_eq!((s, v["code"].as_str()), (503, Some("unavailable")), "{v}");
        assert_eq!(m.stop().await, exit::OK);
    }

    // B3. Мутации: снять `deny_unknown_fields` у тела → 204; `>=` вместо `>` → 200 байт
    // отвергнуты; длина в символах → 201 байт (101 символ) приняты;
    // экстрактор `Bytes` без `raw` → 413 текстом — красный.
    #[tokio::test]
    async fn hello_b3_put_rejects_and_keeps_file() {
        let h = H::new("b3").await;
        let m = h.started().await;
        let (s, v) = h.put(r#"{"note":"x","colour":1}"#).await;
        assert_eq!((s, v["code"].as_str()), (400, Some("invalid_body")), "{v}");
        assert!(v["message"].as_str().unwrap().contains("colour"), "{v}");
        let long = format!("{}a", "я".repeat(100));
        assert_eq!(long.len(), 201);
        let (s, v) = h.put(&json!({ "note": long }).to_string()).await;
        assert_eq!((s, v["code"].as_str()), (400, Some("hello.note_too_long")), "{v}");
        assert_eq!(v["details"], json!({"max": 200}));
        let (s, v) = h.put(&" ".repeat(2 * 1024 * 1024 + 1)).await;
        assert_eq!((s, v["code"].as_str()), (413, Some("body_too_large")), "{v}");
        assert!(!h.data().exists());
        assert_eq!(h.count("POST", "/events"), 0);
        // Предел — включительно и в байтах.
        assert_eq!(h.put(&json!({"note": "я".repeat(100)}).to_string()).await.0, 204);
        assert_eq!(m.stop().await, exit::OK);
    }

    // B4. Мутации: публиковать до `update` → при приёме события файла ещё нет; публиковать при
    // `Unchanged` → второе событие — красный.
    #[tokio::test]
    async fn hello_b4_put_writes_then_publishes_once() {
        let h = H::new("b4").await;
        let m = h.started().await;
        let (tx, mut at_publish) = mpsc::unbounded_channel();
        let data = h.data();
        h.fake.on("POST", "/events", move |r| {
            let _ = tx.send((r.body.clone(), std::fs::read(&data).ok()));
        });
        assert_eq!(h.put(r#"{"note":"привет"}"#).await, (204, Value::Null));
        let want = json!({"schema": 1, "note": "привет"});
        let file = std::fs::read(h.data()).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&file).unwrap(), want);
        assert_eq!(std::fs::metadata(h.data()).unwrap().permissions().mode() & 0o777, 0o600);
        let (body, seen) = at_publish.recv().await.unwrap();
        assert_eq!(body, json!({"resource": "hello.note", "reason": "saved"}));
        assert_eq!(seen.map(|b| serde_json::from_slice::<Value>(&b).unwrap()), Some(want));
        // То же значение: 204, файл не тронут, события нет.
        let before = mtime(&h.data());
        assert_eq!(h.put(r#"{"note":"привет"}"#).await, (204, Value::Null));
        assert_eq!(h.count("POST", "/events"), 1);
        assert_eq!(mtime(&h.data()), before);
        assert_eq!(m.stop().await, exit::OK);
    }

    // B5. Барьер — обрыв потока: события до обрыва разбираются раньше переподключения, при
    // переподключении фикстура меняется (хук `GET /events`), `connected` даёт чтение и событие.
    // Мутации: не перечитывать на `tunnel.changed` или `tunnel.deleted` → нет `GET`; читать на
    // `iface.changed` → лишний `GET`; публиковать без сравнения → лишнее событие — красный.
    #[tokio::test]
    async fn hello_b5_rereads_on_tunnel_events() {
        let h = H::new("b5").await;
        h.fake.rule("GET", "/tunnels", 200, tunnels(&["running"]));
        let m = h.started().await;
        let start = h.fake.requests().len();
        let f = h.fake.clone();
        h.fake.on("GET", "/events", move |_| f.rule("GET", "/tunnels", 200, tunnels(&["running"; 3])));
        // При каждом событии модуля — сколько `GET /events` к этому моменту принято.
        let (tx, mut published) = mpsc::unbounded_channel();
        let f = h.fake.clone();
        h.fake.on("POST", "/events", move |_| {
            let _ = tx.send(f.requests().iter().filter(|r| r.method == "GET" && r.path == "/events").count());
        });
        h.fake.rule("GET", "/tunnels", 200, tunnels(&["running", "running"]));
        h.fake.emit(CoreEvent::TunnelChanged { id: tunnel_id() });
        h.fake.emit(CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: HookName::IfCreated });
        h.fake.emit(CoreEvent::TunnelChanged { id: tunnel_id() });
        h.fake.emit(CoreEvent::TunnelDeleted { id: tunnel_id() });
        h.fake.drop_events();
        // Ждать событие от `connected` после переподключения: всё до обрыва уже разобрано.
        while published.recv().await.unwrap() < 2 {}
        let got: Vec<(String, String, Value)> = h.fake.requests()[start..].iter().map(|r| (r.method.clone(), r.path.clone(), r.body.clone())).collect();
        let tunnels_ev = json!({"resource": "hello.note", "reason": "tunnels"});
        let want = [
            ("GET", "/tunnels", Value::Null),
            ("POST", "/events", tunnels_ev.clone()),
            ("GET", "/tunnels", Value::Null),
            ("GET", "/tunnels", Value::Null),
            ("GET", "/events", Value::Null),
            ("GET", "/tunnels", Value::Null),
            ("POST", "/events", tunnels_ev),
        ];
        assert_eq!(got, want.map(|(m, p, b)| (m.to_owned(), p.to_owned(), b)));
        assert_eq!(m.stop().await, exit::OK);
    }

    // B6. Мутации: на `CoreGone` выходить с 0; строка `E` с другим текстом → красный.
    #[tokio::test]
    async fn hello_b6_core_gone_exits_75() {
        let h = H::new("b6").await;
        let m = h.started().await;
        awgm_proto::log::take_lines();
        h.fake.refuse_events(true);
        h.fake.drop_events();
        assert_eq!(m.task.await.unwrap(), exit::CORE_GONE);
        let lines = awgm_proto::log::take_lines();
        assert!(has_error(&lines, &["поток событий ядра оборвался и не восстановился"]), "{lines:?}");
        assert_eq!(h.count("GET", "/events"), 2);
    }

    // B7. Мутации: снимать файл сокета при выходе → файла нет; не закрывать сокет → соединение
    // принято — красный.
    #[tokio::test]
    async fn hello_b7_sigterm_exits_0_and_leaves_socket_file() {
        let h = H::new("b7").await;
        let m = h.started().await;
        assert!(h.sock().exists());
        assert_eq!(m.stop().await, exit::OK);
        assert!(h.sock().exists());
        assert!(tokio::net::UnixStream::connect(h.sock()).await.is_err());
    }

    // B8. Мутации: продолжать старт при отказе загрузки → не 78; строка без пути → красный.
    #[tokio::test]
    async fn hello_b8_corrupt_or_newer_file_exits_78_untouched() {
        let h = H::new("b8").await;
        let path = h.data().to_string_lossy().into_owned();
        for (bytes, parts) in [(&br#"{"schema":1,"note":"#[..], vec![path.as_str(), "строка 1"]), (br#"{"schema":2,"note":""}"#, vec![path.as_str(), "schema 2"])] {
            std::fs::write(h.data(), bytes).unwrap();
            awgm_proto::log::take_lines();
            let get = |k: &str| h.env.get(k).cloned();
            assert_eq!(run(get, std::future::pending()).await, exit::CONFIG);
            let lines = awgm_proto::log::take_lines();
            assert!(has_error(&lines, &parts), "{lines:?}");
            assert_eq!(std::fs::read(h.data()).unwrap(), bytes);
            let names: Vec<_> = std::fs::read_dir(h.d.join("data")).unwrap().map(|e| e.unwrap().file_name()).collect();
            assert_eq!(names, ["hello.json"]);
            assert!(!h.sock().exists());
        }
        assert_eq!(h.fake.requests(), vec![]);
    }

    // B9. Мутация: снять проверку версии → 200 — красный.
    #[tokio::test]
    async fn hello_b9_version_header_mismatch_409() {
        let h = H::new("b9").await;
        let m = h.started().await;
        for version in [Some("0.0.0"), None] {
            let (s, v) = h.call("GET", version, "").await;
            assert_eq!((s, v["code"].as_str()), (409, Some("version_mismatch")), "{version:?}: {v}");
        }
        // Правка с чужой версией не пишет файл.
        assert_eq!(h.call("PUT", Some("0.0.0"), r#"{"note":"x"}"#).await.0, 409);
        assert!(!h.data().exists());
        assert_eq!(m.stop().await, exit::OK);
    }

    // B10. Мутация: отказ `ready` пропускать → модуль работает, задача не кончается (тест
    // висит); выходить с 0 → красный.
    #[tokio::test]
    async fn hello_b10_ready_409_exits_78() {
        let h = H::new("b10").await;
        h.fake.rule("POST", "/ready", 409, json!({"code": "version_mismatch", "message": "версия"}));
        awgm_proto::log::take_lines();
        let m = h.spawn();
        assert_eq!(m.task.await.unwrap(), exit::CONFIG);
        assert!(has_error(&awgm_proto::log::take_lines(), &["version_mismatch"]));
    }

    // B10 (Q1). Мутация: любой отказ `ready` → 78 (прежнее правило) → красный.
    #[tokio::test]
    async fn hello_b10_ready_other_failure_exits_75() {
        let h = H::new("b10b").await;
        h.fake.rule("POST", "/ready", 500, json!({"code": "internal", "message": "сбой"}));
        awgm_proto::log::take_lines();
        let m = h.spawn();
        assert_eq!(m.task.await.unwrap(), exit::CORE_GONE);
        assert!(has_error(&awgm_proto::log::take_lines(), &["ready", "internal"]));
    }

    // B11. Мутация: строка без имени переменной / код не 78 → красный.
    #[tokio::test]
    async fn hello_b11_missing_env_exits_78() {
        let h = H::new("b11").await;
        awgm_proto::log::take_lines();
        let get = |k: &str| if k == ev::MODULE_SOCK { None } else { h.env.get(k).cloned() };
        assert_eq!(run(get, std::future::pending()).await, exit::CONFIG);
        let lines = awgm_proto::log::take_lines();
        assert!(has_error(&lines, &[ev::MODULE_SOCK]), "{lines:?}");
        assert_eq!(h.fake.requests(), vec![]);
    }

    /// Макросы печати мимо `log.rs`: имя с `!(` (в тексте теста имён с `!(` нет).
    fn prints(code: &str) -> Vec<&'static str> {
        ["println", "eprintln", "print", "eprint", "dbg"].into_iter().filter(|m| code.contains(&format!("{m}!("))).collect()
    }

    // Печать — только через `log.rs` (global constraints). Мутация: `eprintln!` в `api.rs` → красный.
    #[test]
    fn hello_prints_only_via_log() {
        assert_eq!(prints(&format!("let x = 1; {}!(\"{{x}}\");", "dbg")), ["dbg"]);
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut seen = 0;
        for e in std::fs::read_dir(&src).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("log.rs") {
                assert_eq!(prints(&std::fs::read_to_string(&p).unwrap()), Vec::<&str>::new(), "{}", p.display());
                seen += 1;
            }
        }
        assert_eq!(seen, 3, "main.rs, api.rs, data.rs");
    }

    // Мутации: другой ключ в `RESOURCE` или в манифесте; лишнее право — красный.
    #[test]
    fn hello_manifest_is_valid_and_matches_code() {
        let src = include_bytes!("../manifest.json");
        let m = Manifest::parse(&stamp(src, VERSION).unwrap()).unwrap();
        assert_eq!(m.name.as_str(), NAME);
        assert_eq!(m.bin, env!("CARGO_PKG_NAME"));
        assert_eq!(m.resources, [api::RESOURCE]);
        assert_eq!(m.capabilities, [Capability::TunnelsRead]);
        assert_eq!(m.schema, data::HELLO_SCHEMA);
    }
}
