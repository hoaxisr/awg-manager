//! Модуль `terminal` (BEHAVIOR.md): командная строка роутера на странице панели. Пока каркас:
//! старт и остановка по MODULES.md §4.

mod log;
#[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 5"))]
mod modes;
#[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 5"))]
mod pty;
#[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 5"))]
mod ring;

use std::fmt::Display;
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use awgm_proto::core::{Core, CoreError};
use awgm_proto::env::Env;
use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::events::CoreEvent;
use awgm_proto::exit;
use axum::http::StatusCode;
use axum::response::Json;
use tokio::net::UnixListener;

const NAME: &str = "terminal";

fn main() {
    // Хук удаления: вне своих каталогов модуль ничего не создаёт — снимать нечего.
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

/// Модуль от чтения окружения до выхода; результат — код выхода (MODULES.md §4). Файла данных у
/// модуля нет, `AWGM_DATA_FILE` и `AWGM_RUN_DIR` не открываются (B2).
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    let env = match Env::read(get) {
        Ok(env) => env,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let listener = match bind(&env.module_sock) {
        Ok(l) => l,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let core = Core::from_env(&env, NAME.parse().expect("имя модуля годно"));
    let app = axum::Router::new().fallback(|| async { (StatusCode::NOT_FOUND, Json(ErrorBody::new(Code::NotFound, "нет такого пути"))) });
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
    // Новых соединений нет, запросы в полёте дорабатывают. Файл сокета снимает ядро.
    let _ = down.send(());
    // Ошибка — только паника задачи сервера; её текст уже в stderr.
    let _ = server.await;
    code
}

fn fail(code: u8, e: impl Display) -> u8 {
    log::error(e);
    code
}

/// Шаги §4 после сокета; возвращается только с кодом отказа. Приводить в системе нечего (B3), сами
/// события модулю не нужны: поток открыт, чтобы узнать о конце ядра.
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
        // 409 — версия не та (78); прочее к модулю не относится (75).
        let code = match e {
            CoreError::Api { status: 409, .. } => exit::CONFIG,
            _ => exit::CORE_GONE,
        };
        return fail(code, format_args!("ready: {e}"));
    }
    log::info("готов");
    loop {
        if let Err(gone) = events.next().await {
            return fail(exit::CORE_GONE, gone);
        }
    }
}

/// Старый файл сокета снимается, новый — 0600. При выходе файл не снимается: по пути может лежать
/// уже сокет следующего экземпляра.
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
    use awgm_proto::manifest::{Manifest, MenuItem, Section, ShellSection, stamp};
    use awgm_proto::testkit::FakeCore;
    use awgm_proto::{VERSION, env as ev};
    use serde_json::{Value, json};
    use std::collections::HashMap;
    use std::os::unix::fs::FileTypeExt;
    use std::path::PathBuf;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::{mpsc, oneshot};
    use tokio::task::JoinHandle;

    /// Фейк ядра на сокете в `TmpDir` и окружение §0. Имена сокетов короткие — предел `sun_path`.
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
            let fake = FakeCore::start(&d.join("c.sock")).await;
            let p = |s: &str| d.join(s).to_string_lossy().into_owned();
            let env = HashMap::from([
                (ev::CORE_SOCK, p("c.sock")),
                (ev::MODULE_SOCK, p("m.sock")),
                (ev::MODULE_DIR, p("mod")),
                (ev::DATA_FILE, p("terminal.json")),
                (ev::RUN_DIR, p("run")),
                (ev::CORE_VERSION, VERSION.to_owned()),
            ]);
            H { d, fake, env }
        }

        fn sock(&self) -> PathBuf {
            self.d.join("m.sock")
        }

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
            let (tx, mut ready) = mpsc::unbounded_channel();
            self.fake.on("POST", "/ready", move |_| {
                let _ = tx.send(());
            });
            let mut m = self.spawn();
            tokio::select! {
                _ = ready.recv() => {}
                c = &mut m.task => panic!("модуль вышел до ready: {c:?}"),
            }
            m
        }
    }

    // B1–B3. Старый файл сокета на месте — снимается. Файл данных: нет — не создаётся, есть — не
    // читается. Мутации: `awgm_store::load` → на чужом содержимом выход до ready; создать
    // `AWGM_RUN_DIR`; `ready` до `events`; сокет без chmod — красный.
    #[tokio::test]
    async fn terminal_start_reaches_ready_without_data_file() {
        for data in [None, Some("чужое")] {
            let h = H::new("start").await;
            std::fs::write(h.sock(), b"old").unwrap();
            let file = h.d.join("terminal.json");
            if let Some(text) = data {
                std::fs::write(&file, text).unwrap();
            }
            let m = h.started().await;
            let meta = std::fs::metadata(h.sock()).unwrap();
            assert_eq!((meta.file_type().is_socket(), meta.permissions().mode() & 0o777), (true, 0o600));
            let got: Vec<(String, String)> = h.fake.requests().into_iter().map(|r| (r.method, r.path)).collect();
            assert_eq!(got, [("GET", "/events"), ("POST", "/ready")].map(|(m, p)| (m.to_owned(), p.to_owned())));
            assert_eq!(m.stop().await, exit::OK);
            assert_eq!(std::fs::read_to_string(&file).ok().as_deref(), data);
            assert!(!h.d.join("run").exists());
        }
    }

    // Запрос через прокси не повисает: незнакомый путь — 404 в форме контракта (MODULES.md §0).
    // Мутация: без `fallback` → тело пустое, красный.
    #[tokio::test]
    async fn terminal_unknown_path_404() {
        let h = H::new("404").await;
        let m = h.started().await;
        let mut s = tokio::net::UnixStream::connect(h.sock()).await.unwrap();
        s.write_all(b"GET /api/m/terminal/x HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n").await.unwrap();
        let mut got = String::new();
        s.read_to_string(&mut got).await.unwrap();
        let (head, body) = got.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 404 "), "{head}");
        assert_eq!(serde_json::from_str::<Value>(body).unwrap()["code"], json!("not_found"));
        assert_eq!(m.stop().await, exit::OK);
    }

    // Мутация: на `CoreGone` выходить с 0 → красный.
    #[tokio::test]
    async fn terminal_core_gone_exits_75() {
        let h = H::new("gone").await;
        let m = h.started().await;
        h.fake.refuse_events(true);
        h.fake.drop_events();
        assert_eq!(m.task.await.unwrap(), exit::CORE_GONE);
    }

    // MODULES.md §4, шаг 5. Мутация: любой отказ `ready` → один код → красный.
    #[tokio::test]
    async fn terminal_ready_refused_exit_code() {
        for (status, code, want) in [(409, "version_mismatch", exit::CONFIG), (500, "internal", exit::CORE_GONE)] {
            let h = H::new("refused").await;
            h.fake.rule("POST", "/ready", status, json!({"code": code, "message": "m"}));
            assert_eq!(h.spawn().task.await.unwrap(), want, "{status}");
        }
    }

    // B1, П14. Мутация: `capabilities: ["tunnels.read"]` → красный.
    #[test]
    fn terminal_manifest_declares_nothing() {
        let src = include_bytes!("../manifest.json");
        let m = Manifest::parse(&stamp(src, VERSION).unwrap()).unwrap();
        assert_eq!((m.name.as_str(), m.bin.as_str(), m.schema), (NAME, env!("CARGO_PKG_NAME"), 1));
        assert_eq!(m.capabilities, []);
        assert_eq!(m.executors, []);
        for list in [&m.resources, &m.streams, &m.public] {
            assert_eq!(list, &Vec::<String>::new());
        }
        let [MenuItem { section, id, href, order, .. }] = &m.menu[..] else { panic!("{:?}", m.menu) };
        assert_eq!(section, &Section::Shell(ShellSection::System));
        assert_eq!((id.as_str(), href.as_str(), *order), ("terminal", "/terminal", 800));
        assert_eq!(m.ui.routes, ["/terminal"]);
    }
}
