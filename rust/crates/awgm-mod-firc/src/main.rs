//! Модуль FIRC (BEHAVIOR.md): старт по MODULES.md §4, статус интеграции,
//! события ядра и штатная остановка. Сетевой движок на этом этапе не
//! запускается (B35 закрыт до совместимого релиза, разрешение ядра — B7).

mod api;
mod data;
mod log;

use std::fmt::Display;
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use awgm_proto::core::{Core, CoreError};
use awgm_proto::env::Env;
use awgm_proto::events::CoreEvent;
use awgm_proto::exit;
use tokio::net::UnixListener;

const NAME: &str = "firc";
/// Корень системы на роутере; тесты подставляют временный каталог.
const PACKAGE_ROOT: &str = "/";

fn main() {
    // B39: своего в системе модуль пока не создаёт — снимать нечего.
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
    run_at(PathBuf::from(PACKAGE_ROOT), get, stop).await
}

async fn run_at(root: PathBuf, get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    let env = match Env::read(get) {
        Ok(env) => env,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let _store = match awgm_store::load::<data::Data>(env.data_file.clone(), data::FIRC_SCHEMA, |w| log::warn(w)) {
        Ok(s) => s,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let listener = match bind(&env.module_sock) {
        Ok(l) => l,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let core = Core::from_env(&env, NAME.parse().expect("имя модуля годно"));
    let app = api::router(api::St { root });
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

/// Шаги §4 после сокета: `GET /events` → `connected` → `POST /ready`, затем
/// удержание потока событий. Потеря ядра — код 75; 409 на `ready` — 78.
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
            Ok(_) => {}
            Err(gone) => return fail(exit::CORE_GONE, gone),
        }
    }
}

/// B1: старый файл сокета снимается, новый — 0600. При выходе файл не снимается (B7): по пути
/// может лежать уже сокет следующего экземпляра.
fn bind(path: &Path) -> Result<UnixListener, String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    awgm_proto::check_sock_len(path)?;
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
    use awgm_mod_firc::MINIMUM_VERSION;
    use awgm_proto::events::{CoreEvent, HookName};
    use awgm_proto::manifest::{Capability, Manifest, stamp};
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

    /// Фейк ядра на сокете в `TmpDir`, окружение §0 и запуск `run_at` в задаче теста.
    struct H {
        d: TmpDir,
        fake: FakeCore,
        env: HashMap<&'static str, String>,
        root: PathBuf,
    }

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
            std::fs::create_dir_all(d.join("data")).unwrap();
            let fake = FakeCore::start(&d.join("c.sock")).await;
            let p = |s: &str| d.join(s).to_string_lossy().into_owned();
            let env = HashMap::from([
                (ev::CORE_SOCK, p("c.sock")),
                (ev::MODULE_SOCK, p("m.sock")),
                (ev::MODULE_DIR, p("mod")),
                (ev::DATA_FILE, p("data/firc.json")),
                (ev::RUN_DIR, p("run")),
                (ev::CORE_VERSION, VERSION.to_owned()),
            ]);
            H { root: d.join("root"), d, fake, env }
        }

        fn data(&self) -> PathBuf {
            self.d.join("data/firc.json")
        }

        fn sock(&self) -> PathBuf {
            self.d.join("m.sock")
        }

        fn package_root(&self) -> PathBuf {
            self.root.clone()
        }

        fn spawn(&self) -> Running {
            let env = self.env.clone();
            let root = self.package_root();
            let (stop, rx) = oneshot::channel::<()>();
            let task = tokio::spawn(run_at(root, move |k| env.get(k).cloned(), async move {
                let _ = rx.await;
            }));
            Running { task, stop }
        }

        /// `run_at` до приёма фейком `POST /ready`; модуль вышел раньше — провал с его кодом.
        async fn started(&self) -> Running {
            let mut ready = self.hits("POST", "/ready");
            let mut m = self.spawn();
            tokio::select! {
                _ = ready.recv() => {}
                c = &mut m.task => panic!("модуль вышел до ready: {c:?}"),
            }
            m
        }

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
        async fn call_at(&self, method: &str, path: &str, version: Option<&str>, body: &str) -> (u16, Value) {
            let s = tokio::net::UnixStream::connect(self.sock()).await.unwrap();
            let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s)).await.unwrap();
            tokio::spawn(conn);
            let mut req = hyper::Request::builder().method(method).uri(path).header("host", "localhost");
            if let Some(v) = version {
                req = req.header(HEADER_CORE_VERSION, v);
            }
            let resp = tx.send_request(req.body(Full::new(Bytes::from(body.to_owned()))).unwrap()).await.unwrap();
            let status = resp.status().as_u16();
            let b = resp.into_body().collect().await.unwrap().to_bytes();
            (status, if b.is_empty() { Value::Null } else { serde_json::from_slice(&b).unwrap() })
        }

        async fn call(&self, method: &str, version: Option<&str>, body: &str) -> (u16, Value) {
            self.call_at(method, api::STATUS_PATH, version, body).await
        }

        async fn status(&self) -> (u16, Value) {
            self.call("GET", Some(VERSION), "").await
        }
    }

    fn has_error(lines: &[String], parts: &[&str]) -> bool {
        lines.iter().any(|l| l.starts_with("E ") && parts.iter().all(|p| l.contains(p)))
    }

    fn write_control(root: &Path, version: &str) {
        let info = root.join("opt/lib/opkg/info");
        std::fs::create_dir_all(&info).unwrap();
        std::fs::write(info.join("firc.control"), format!("Package: firc\nVersion: {version}\n")).unwrap();
    }

    // B39. Старый файл сокета снимается; сокет 0600; порядок `connected` → `ready`;
    // готовность модуля не ждёт пакета FIRC.
    #[tokio::test]
    async fn firc_b39_start_order_socket_and_absent_status() {
        let h = H::new("b39start").await;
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
        let want = [("GET", "/events"), ("POST", "/ready")];
        assert_eq!(got, want.map(|(m, p)| (m.to_owned(), p.to_owned())));
        assert_eq!(h.fake.requests()[1].body, json!({ "version": VERSION, "contract": awgm_proto::CONTRACT }));
        assert!(!h.data().exists(), "файл данных не создаётся при старте");
        let (st, v) = h.status().await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v, json!({"state": "absent", "minVersion": MINIMUM_VERSION}));
        assert_eq!(m.stop().await, exit::OK);
        assert!(h.sock().exists(), "файл сокета снимает ядро");
        assert!(tokio::net::UnixStream::connect(h.sock()).await.is_err());
    }

    // B39. Состояние пакета читается в момент запроса: готовый пакет, версия ниже той, что нужна
    // запуску (B35), и бинарь без пакета; модуль остаётся готовым и не меняет файл данных.
    // Мутация: статус сверяет с "0.9.1" → красный.
    #[tokio::test]
    async fn firc_b39_status_reports_package_states_without_stopping_module() {
        let h = H::new("b39pkg").await;
        let m = h.started().await;
        let root = h.package_root();
        write_control(&root, "0.9.3-1");
        let (st, v) = h.status().await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v, json!({"state": "ready", "version": "0.9.3-1", "minVersion": MINIMUM_VERSION}));
        write_control(&root, "0.9.2-1");
        let (st, v) = h.status().await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["state"], "unsupported");
        assert_eq!(v["version"], "0.9.2-1");
        assert!(v["reason"].as_str().unwrap().contains("0.9.2-1"), "{v}");
        std::fs::remove_dir_all(root.join("opt/lib/opkg/info")).unwrap();
        std::fs::create_dir_all(root.join("opt/sbin")).unwrap();
        std::fs::write(root.join("opt/sbin/fircd"), b"x").unwrap();
        let (st, v) = h.status().await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["state"], "unsupported");
        assert!(v.get("version").is_none(), "{v}");
        assert!(v["reason"].as_str().unwrap().contains("opt/sbin/fircd"), "{v}");
        assert!(!h.data().exists());
        assert!(!m.task.is_finished(), "модуль должен оставаться готовым");
        assert_eq!(m.stop().await, exit::OK);
    }

    // B39. Ошибка чтения установки — 500 `internal` в формате контракта; модуль жив.
    #[tokio::test]
    async fn firc_b39_status_read_error_is_internal_and_module_stays_ready() {
        let h = H::new("b39err").await;
        let root = h.package_root();
        std::fs::create_dir_all(root.join("opt/lib/opkg")).unwrap();
        std::fs::write(root.join("opt/lib/opkg/info"), b"not a directory").unwrap();
        let m = h.started().await;
        let (st, v) = h.status().await;
        assert_eq!(st, 500, "{v}");
        assert_eq!(v["code"], "internal");
        assert!(v["message"].as_str().unwrap().contains("opt/lib/opkg/info"), "{v}");
        assert!(!m.task.is_finished());
        assert_eq!(m.stop().await, exit::OK);
    }

    // B9/B39. Несовпадение версии ядра — 409; неизвестный путь и метод — в форме контракта.
    #[tokio::test]
    async fn firc_b39_version_header_and_fallbacks() {
        let h = H::new("b39http").await;
        let m = h.started().await;
        for version in [Some("0.0.0"), None] {
            let (st, v) = h.call("GET", version, "").await;
            assert_eq!((st, v["code"].as_str()), (409, Some("version_mismatch")), "{version:?}: {v}");
        }
        let (st, v) = h.call_at("POST", api::STATUS_PATH, Some(VERSION), "").await;
        assert_eq!((st, v["code"].as_str()), (405, Some("method_not_allowed")), "{v}");
        let (st, v) = h.call_at("GET", "/api/m/firc/nope", Some(VERSION), "").await;
        assert_eq!((st, v["code"].as_str()), (404, Some("not_found")), "{v}");
        assert_eq!(m.stop().await, exit::OK);
    }

    // B10 (Q1), B39. 409 на `ready` — 78; иной отказ `ready` — 75; оба с текстом `E`.
    #[tokio::test]
    async fn firc_b39_ready_refusals_codes() {
        for (status, want, part) in [(409, exit::CONFIG, "version_mismatch"), (500, exit::CORE_GONE, "internal")] {
            let h = H::new("b39ready").await;
            h.fake.rule("POST", "/ready", status, json!({"code": part, "message": "отказ"}));
            awgm_proto::log::take_lines();
            let m = h.spawn();
            assert_eq!(m.task.await.unwrap(), want, "status {status}");
            let lines = awgm_proto::log::take_lines();
            assert!(has_error(&lines, &[part]), "{lines:?}");
        }
    }

    // B6/B39. Поток событий не восстановился — 75 с текстом `E`; обрыв до `ready` тоже 75.
    #[tokio::test]
    async fn firc_b39_core_gone_exits_75() {
        let h = H::new("b39gone").await;
        let m = h.started().await;
        awgm_proto::log::take_lines();
        h.fake.refuse_events(true);
        h.fake.drop_events();
        assert_eq!(m.task.await.unwrap(), exit::CORE_GONE);
        let lines = awgm_proto::log::take_lines();
        assert!(has_error(&lines, &["поток событий ядра оборвался и не восстановился"]), "{lines:?}");
        assert_eq!(h.count("GET", "/events"), 2);

        let h = H::new("b39gone-start").await;
        h.fake.refuse_events(true);
        awgm_proto::log::take_lines();
        let m = h.spawn();
        assert_eq!(m.task.await.unwrap(), exit::CORE_GONE);
        assert!(has_error(&awgm_proto::log::take_lines(), &["поток событий ядра оборвался и не восстановился"]));
        assert_eq!(h.count("POST", "/ready"), 0);
    }

    // B8/B39. Битый или более новый файл данных — 78, файл не тронут, копий нет, сокета нет.
    #[tokio::test]
    async fn firc_b39_corrupt_or_newer_data_exits_78_untouched() {
        let h = H::new("b39data").await;
        let path = h.data().to_string_lossy().into_owned();
        for (bytes, parts) in [
            (&br#"{"schema":1"#[..], vec![path.as_str(), "строка 1"]),
            (&br#"{"schema":1,"note":"x"}"#[..], vec![path.as_str(), "note"]),
            (&br#"{"schema":2}"#[..], vec![path.as_str(), "schema 2"]),
            (&br#"{}"#[..], vec![path.as_str(), "нет поля schema"]),
        ] {
            std::fs::write(h.data(), bytes).unwrap();
            awgm_proto::log::take_lines();
            let get = |k: &str| h.env.get(k).cloned();
            assert_eq!(run_at(h.package_root(), get, std::future::pending()).await, exit::CONFIG);
            let lines = awgm_proto::log::take_lines();
            assert!(has_error(&lines, &parts), "{lines:?}");
            assert_eq!(std::fs::read(h.data()).unwrap(), bytes);
            let names: Vec<_> = std::fs::read_dir(h.d.join("data")).unwrap().map(|e| e.unwrap().file_name()).collect();
            assert_eq!(names, ["firc.json"]);
            assert!(!h.sock().exists());
        }
        assert_eq!(h.fake.requests(), vec![]);
    }

    // B11/B39. Нет переменной окружения — 78 с её именем.
    #[tokio::test]
    async fn firc_b39_missing_env_exits_78() {
        let h = H::new("b39env").await;
        awgm_proto::log::take_lines();
        let get = |k: &str| if k == ev::MODULE_SOCK { None } else { h.env.get(k).cloned() };
        assert_eq!(run_at(h.package_root(), get, std::future::pending()).await, exit::CONFIG);
        let lines = awgm_proto::log::take_lines();
        assert!(has_error(&lines, &[ev::MODULE_SOCK]), "{lines:?}");
        assert_eq!(h.fake.requests(), vec![]);
        // Файл данных при отсутствии переменной ещё не создаётся.
        assert!(!h.data().exists());
    }

    // B39. Манифест: имя, бинарь, схема, группа, пустые права/ресурсы/меню/потоки.
    #[test]
    fn firc_b39_manifest_is_valid_and_minimal() {
        let src = include_bytes!("../manifest.json");
        let m = Manifest::parse(&stamp(src, VERSION).unwrap()).unwrap();
        assert_eq!(m.name.as_str(), NAME);
        assert_eq!(m.version, VERSION);
        assert_eq!(m.bin, env!("CARGO_PKG_NAME"));
        assert_eq!(m.capabilities, Vec::<Capability>::new());
        assert!(m.resources.is_empty());
        assert!(m.streams.is_empty());
        assert!(m.public.is_empty());
        assert!(m.menu.is_empty());
        assert!(m.ui.routes.is_empty());
        assert_eq!(m.schema, data::FIRC_SCHEMA);
        let x = m.exclusive.unwrap();
        assert_eq!(x.group, "routing");
        assert!(x.locks.is_empty());
    }

    /// Макросы печати мимо `log.rs`: имя с `!(` (в тексте теста имён с `!(` нет).
    fn prints(code: &str) -> Vec<&'static str> {
        ["println", "eprintln", "print", "eprint", "dbg"].into_iter().filter(|m| code.contains(&format!("{m}!("))).collect()
    }

    // Печать — только через `log.rs` (global constraints). Мутация: `eprintln!` в `api.rs` → красный.
    #[test]
    fn firc_b39_prints_only_via_log() {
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
        assert!(seen > 0, "{}", src.display());
    }

    // B39: статус не мешает событиям ядра; неизвестные события игнорируются без чтения таблиц.
    #[tokio::test]
    async fn firc_b39_ignores_unrelated_events() {
        let h = H::new("b39ev").await;
        let m = h.started().await;
        let start = h.fake.requests().len();
        h.fake.emit(CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: HookName::IfCreated });
        h.fake.emit(CoreEvent::Viewers { present: true });
        // События дойдут до модуля; после них он по-прежнему отвечает на статус.
        assert_eq!(h.status().await.0, 200);
        assert_eq!(h.fake.requests().len(), start, "события и статус не ходят в ядро");
        assert_eq!(m.stop().await, exit::OK);
    }
}
