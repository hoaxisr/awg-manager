//! Модуль `terminal` (BEHAVIOR.md): командная строка роутера на странице панели. Здесь — старт и
//! остановка по MODULES.md §4.

mod log;
mod modes;
mod pty;
mod ring;
mod session;
mod ws;

use std::fmt::Display;
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use awgm_proto::core::{Core, CoreError};
use awgm_proto::env::Env;
use awgm_proto::events::CoreEvent;
use awgm_proto::exit;
use tokio::net::UnixListener;
use tokio::time::{Instant, timeout_at};

use crate::pty::HUP_BOUND;
use crate::session::{Cfg, Hub};
use crate::ws::Net;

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
        let stop = async move {
            term.recv().await;
        };
        let net = Net { ping: ws::PING_EVERY, pong: ws::PONG_BOUND };
        run(|k| std::env::var(k).ok(), stop, Cfg::login(&pty::LOGIN.map(Path::new)), net).await
    });
    std::process::exit(code.into());
}

/// Модуль от чтения окружения до выхода; результат — код выхода (MODULES.md §4). Файла данных у
/// модуля нет, `AWGM_DATA_FILE` и `AWGM_RUN_DIR` не открываются (B2).
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>, cfg: Cfg, net: Net) -> u8 {
    let env = match Env::read(get) {
        Ok(env) => env,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let listener = match bind(&env.module_sock) {
        Ok(l) => l,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let core = Core::from_env(&env, NAME.parse().expect("имя модуля годно"));
    let hub = Hub::spawn(cfg);
    let (app, conns) = ws::router(hub.clone(), net);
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
    // B18: сеанс закрыт, окна получили 1001, запросы в полёте доработаны — всё одним сроком: через 5 с
    // ядро пришлёт SIGKILL. Файл сокета снимает ядро.
    let bound = Instant::now() + HUP_BOUND;
    // Первым — приём: соединение, принятое позже остальных, тоже дождутся.
    let _ = down.send(());
    let drain = async {
        // Ошибка — срок или паника задачи сервера; её текст уже в stderr.
        let _ = timeout_at(bound, server).await;
        conns.drained(bound.saturating_duration_since(Instant::now())).await;
    };
    tokio::join!(hub.shutdown(), drain);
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
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;
    use tokio::sync::{mpsc, oneshot};
    use tokio::task::JoinHandle;

    use crate::pty::tests::{STAY, from_child, line, within};
    use crate::session::tests::{Killed, dead, pair_cfg, sh_cfg};
    use crate::ws::tests::Win;

    const NET: Net = Net { ping: ws::PING_EVERY, pong: ws::PONG_BOUND };

    fn no_login() -> Cfg {
        Cfg::login(&[])
    }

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

        fn spawn(&self, cfg: Cfg) -> Running {
            let env = self.env.clone();
            let (stop, rx) = oneshot::channel::<()>();
            let stopped = async move {
                let _ = rx.await;
            };
            Running { task: tokio::spawn(run(move |k| env.get(k).cloned(), stopped, cfg, NET)), stop }
        }

        /// `run` в своём рантайме на отдельном потоке: рантайм снят сразу после возврата, как процесс
        /// модуля. Возврат — остановка и код.
        fn apart(&self, cfg: Cfg) -> (oneshot::Sender<()>, oneshot::Receiver<u8>) {
            let env = self.env.clone();
            let (stop, rx) = oneshot::channel::<()>();
            let (code, exited) = oneshot::channel();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let stopped = async move {
                    let _ = rx.await;
                };
                let c = rt.block_on(run(move |k| env.get(k).cloned(), stopped, cfg, NET));
                drop(rt);
                let _ = code.send(c);
            });
            (stop, exited)
        }

        /// Канал, в который придёт приём фейком `POST /ready`.
        fn ready(&self) -> mpsc::UnboundedReceiver<()> {
            let (tx, ready) = mpsc::unbounded_channel();
            self.fake.on("POST", "/ready", move |_| {
                let _ = tx.send(());
            });
            ready
        }

        async fn win(&self) -> Win<UnixStream> {
            Win::new(UnixStream::connect(self.sock()).await.unwrap(), "client=client-A").await
        }

        /// `run` до приёма фейком `POST /ready`; модуль вышел раньше — провал с его кодом.
        async fn started(&self, cfg: Cfg) -> Running {
            let mut ready = self.ready();
            let mut m = self.spawn(cfg);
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
            let m = h.started(no_login()).await;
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
        let m = h.started(no_login()).await;
        let mut s = UnixStream::connect(h.sock()).await.unwrap();
        let head = format!("GET /api/m/terminal/x HTTP/1.1\r\nhost: localhost\r\nawgm-core-version: {VERSION}\r\nconnection: close\r\n\r\n");
        s.write_all(head.as_bytes()).await.unwrap();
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
        let m = h.started(no_login()).await;
        h.fake.refuse_events(true);
        h.fake.drop_events();
        assert_eq!(m.task.await.unwrap(), exit::CORE_GONE);
    }

    /// Остановка при работающем сеансе: окно не читает, и его сокет полон, пока программа не вышла, —
    /// закрытие остаётся последним, что держит модуль. Возврат — код выхода.
    async fn stopped_with_session(name: &str, end: impl FnOnce(&H, oneshot::Sender<()>)) -> u8 {
        let h = H::new(name).await;
        let f = h.d.join("f");
        let mut said = from_child(&f);
        // Меньше окна B26, но больше буфера сокета.
        let (cfg, pids) = sh_cfg(&format!("trap 'echo hup >{0}; exit' HUP; head -c 250000 /dev/zero; echo full >{0}; {STAY}", f.display()));
        let _killed = Killed(pids.clone());
        let mut ready = h.ready();
        let (stop, mut exited) = h.apart(cfg);
        within("ready", ready.recv()).await;
        let mut a = h.win().await;
        assert_eq!(line(&mut said).await, "full");
        end(&h, stop);
        assert_eq!(line(&mut said).await, "hup");
        // Окно ещё не читало: выйти модулю рано. Срок — меньше `HUP_BOUND`.
        assert!(tokio::time::timeout(Duration::from_millis(300), &mut exited).await.is_err());
        assert_eq!(a.code().await, 1001);
        let code = within("выход", exited).await.unwrap();
        assert!(dead(pids.only()));
        code
    }

    // I6. Мутации: без `drained`; без `shutdown` → красный.
    #[tokio::test]
    async fn run_delivers_1001_before_return_b18() {
        let code = stopped_with_session("run1001", |_, stop| stop.send(()).unwrap()).await;
        assert_eq!(code, exit::OK);
    }

    // Мутация: закрывать сеанс только по SIGTERM → красный.
    #[tokio::test]
    async fn run_core_gone_closes_session_b18() {
        let mut held = None;
        let code = stopped_with_session("rungone", |h, stop| {
            held = Some(stop);
            h.fake.refuse_events(true);
            h.fake.drop_events();
        });
        assert_eq!(code.await, exit::CORE_GONE);
    }

    // Н2: программа SIGHUP не слышит, окно не читает и на Close не отвечает, запрос не дочитан.
    // Новых соединений нет с начала остановки, а не после выхода программы. Мутации: у соединений срок
    // `PONG_BOUND`; ожидания друг за другом; у сервера срока нет; приём закрыт последним → красный.
    #[tokio::test]
    async fn run_stop_with_silent_client_in_bound() {
        let h = H::new("silent").await;
        let (cfg, mut far, pids) = pair_cfg();
        let _killed = Killed(pids.clone());
        let Running { task, stop } = h.started(cfg).await;
        let _a = h.win().await;
        let _far = far.recv().await;
        let mut half = UnixStream::connect(h.sock()).await.unwrap();
        let head = format!("POST {} HTTP/1.1\r\nhost: t\r\nawgm-core-version: {VERSION}\r\ncontent-length: 100\r\n\r\n{{", ws::CLOSE_PATH);
        half.write_all(head.as_bytes()).await.unwrap();
        let t = Instant::now();
        stop.send(()).unwrap();
        // Повтором: о закрытии слушателя чужому процессу ничто не сообщает. Срок держит `within`.
        let closed = async { while UnixStream::connect(h.sock()).await.is_ok() { tokio::time::sleep(Duration::from_millis(1)).await } };
        within("конец приёма", closed).await;
        assert!(!dead(pids.only()));
        assert_eq!(within("остановка", task).await.unwrap(), exit::OK);
        // Часы настоящие: программу ждёт ядро ОС. Предел — меньше 5 с, после которых ядро шлёт SIGKILL.
        assert!(t.elapsed() < HUP_BOUND + Duration::from_millis(1500), "{:?}", t.elapsed());
        assert!(dead(pids.only()));
    }

    // MODULES.md §4, шаг 5. Мутация: любой отказ `ready` → один код → красный.
    #[tokio::test]
    async fn terminal_ready_refused_exit_code() {
        for (status, code, want) in [(409, "version_mismatch", exit::CONFIG), (500, "internal", exit::CORE_GONE)] {
            let h = H::new("refused").await;
            h.fake.rule("POST", "/ready", status, json!({"code": code, "message": "m"}));
            assert_eq!(h.spawn(no_login()).task.await.unwrap(), want, "{status}");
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
