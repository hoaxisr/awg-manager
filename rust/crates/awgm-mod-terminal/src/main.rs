//! Модуль `terminal` (BEHAVIOR.md): командная строка роутера на странице панели. Здесь — старт и
//! остановка по MODULES.md §4.

mod modes;
mod pty;
mod ring;
mod session;
mod ws;

use std::convert::Infallible;
use std::future::Future;
use std::path::Path;

use awgm_proto::exit;
use awgm_proto::module::{Module, until};
use awgm_proto::start::{self, hold};
use tokio::time::{Instant, timeout_at};

use crate::pty::HUP_BOUND;
use crate::session::{Cfg, Hub};
use crate::ws::Net;

const NAME: &str = "terminal";

fn main() {
    let net = Net { ping: ws::PING_EVERY, pong: ws::PONG_BOUND };
    // Хук удаления: вне своих каталогов модуль ничего не создаёт — снимать нечего.
    start::main(async { exit::OK }, |get, stop| run(get, stop, Cfg::login(&pty::LOGIN.map(Path::new)), net))
}

/// Модуль от чтения окружения до выхода; результат — код выхода (MODULES.md §4). Файла данных у
/// модуля нет, `AWGM_DATA_FILE` и `AWGM_RUN_DIR` не открываются (B2).
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>, cfg: Cfg, net: Net) -> u8 {
    let module = match Module::open(NAME, get, |_| Ok::<_, Infallible>(())) {
        Ok((module, ())) => module,
        Err(code) => return code,
    };
    let core = module.core.clone();
    let hub = Hub::spawn(cfg);
    let (app, conns) = ws::router(hub.clone(), net);
    let server = module.serve(app);
    let code = until(stop, hold(core)).await;
    // B18: сеанс закрыт, окна получили 1001, запросы в полёте доработаны — всё одним сроком: через 5 с
    // ядро пришлёт SIGKILL. Файл сокета снимает ядро.
    let bound = Instant::now() + HUP_BOUND;
    // Первым — приём: соединение, принятое позже остальных, тоже дождутся.
    let closed = server.close();
    let drain = async {
        let _ = timeout_at(bound, closed).await;
        conns.drained(bound.saturating_duration_since(Instant::now())).await;
    };
    tokio::join!(hub.shutdown(), drain);
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_devkit::rig::{Rig, Running, Stop, Vars};
    use awgm_devkit::wired::{foreign_core, refuses_connections, wired};
    use awgm_devkit::within;
    use awgm_proto::VERSION;
    use awgm_proto::manifest::{Manifest, MenuItem, Section, ShellSection, stamp};
    use std::time::Duration;
    use tokio::io::AsyncWriteExt;
    use tokio::net::UnixStream;
    use tokio::sync::oneshot;

    use crate::pty::tests::{STAY, from_child, line};
    use crate::session::tests::{Killed, dead, pair_cfg, sh_cfg};
    use crate::ws::tests::Win;

    const NET: Net = Net { ping: ws::PING_EVERY, pong: ws::PONG_BOUND };

    async fn rig(name: &str) -> Rig {
        Rig::new(name, NAME).await
    }

    fn no_login(get: Vars, stop: Stop) -> impl Future<Output = u8> + Send {
        run(get, stop, Cfg::login(&[]), NET)
    }

    /// `run` в своём рантайме на отдельном потоке: рантайм снят сразу после возврата, как процесс
    /// модуля. Возврат — остановка и код.
    fn apart(h: &Rig, cfg: Cfg) -> (oneshot::Sender<()>, oneshot::Receiver<u8>) {
        let env = h.env.clone();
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

    async fn win(h: &Rig) -> Win<UnixStream> {
        Win::new(UnixStream::connect(h.sock()).await.unwrap(), "client=client-A").await
    }

    // B1: каркас подключён.
    #[tokio::test]
    async fn terminal_is_wired() {
        wired(async || rig("wired").await, no_login, ws::CLOSE_PATH).await;
    }

    // Мутация: `ws::router` без `routes::same_version` → красный.
    #[tokio::test]
    async fn terminal_refuses_a_foreign_core() {
        let close = ("POST", ws::CLOSE_PATH, r#"{"sid":"a","client":"client-A"}"#);
        let h = rig("foreign").await;
        foreign_core(&h, h.started(no_login).await, ws::CLOSE_PATH, &[close]).await;
    }

    // B2. Файл данных модулю не нужен: чужой не читается, каталог `AWGM_RUN_DIR` не создаётся.
    // Мутации: `awgm_store::load` → выход до ready; создать `AWGM_RUN_DIR` → красный.
    #[tokio::test]
    async fn terminal_does_not_read_a_data_file() {
        let h = rig("start").await;
        std::fs::write(h.data(), "чужое").unwrap();
        let m = h.started(no_login).await;
        assert_eq!(h.requests(), ["GET /events", "POST /ready"]);
        assert_eq!(m.stop().await, exit::OK);
        assert_eq!(std::fs::read_to_string(h.data()).unwrap(), "чужое");
        assert!(!h.d.join("run").exists());
    }

    /// Остановка при работающем сеансе: окно не читает, и его сокет полон, пока программа не вышла, —
    /// закрытие остаётся последним, что держит модуль. Возврат — код выхода.
    async fn stopped_with_session(name: &str, end: impl FnOnce(&Rig, oneshot::Sender<()>)) -> u8 {
        let h = rig(name).await;
        let f = h.d.join("f");
        let mut said = from_child(&f);
        // Меньше окна B26, но больше буфера сокета.
        let (cfg, pids) = sh_cfg(&format!("trap 'echo hup >{0}; exit' HUP; head -c 250000 /dev/zero; echo full >{0}; {STAY}", f.display()));
        let _killed = Killed(pids.clone());
        let mut ready = h.hits("POST", "/ready");
        let (stop, mut exited) = apart(&h, cfg);
        within("ready", ready.recv()).await;
        let mut a = win(&h).await;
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
            h.lose_core();
        });
        assert_eq!(code.await, exit::CORE_GONE);
    }

    // Н2: программа SIGHUP не слышит, окно не читает и на Close не отвечает, запрос не дочитан.
    // Новых соединений нет с начала остановки, а не после выхода программы. Мутации: у соединений срок
    // `PONG_BOUND`; ожидания друг за другом; у сервера срока нет; приём закрыт последним → красный.
    #[tokio::test]
    async fn run_stop_with_silent_client_in_bound() {
        let h = rig("silent").await;
        let (cfg, mut far, pids) = pair_cfg();
        let _killed = Killed(pids.clone());
        let Running { task, stop } = h.started(|get, stop| run(get, stop, cfg, NET)).await;
        let _a = win(&h).await;
        let _far = far.recv().await;
        let mut half = UnixStream::connect(h.sock()).await.unwrap();
        let head = format!("POST {} HTTP/1.1\r\nhost: t\r\nawgm-core-version: {VERSION}\r\ncontent-length: 100\r\n\r\n{{", ws::CLOSE_PATH);
        half.write_all(head.as_bytes()).await.unwrap();
        let t = Instant::now();
        stop.send(()).unwrap();
        refuses_connections(&h).await;
        assert!(!dead(pids.only()));
        assert_eq!(within("остановка", task).await.unwrap(), exit::OK);
        // Часы настоящие: программу ждёт ядро ОС. Через 5 с ядро панели шлёт SIGKILL.
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        assert!(dead(pids.only()));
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
        assert_eq!((id.as_str(), href.as_str(), *order), ("terminal", "/terminal", 50));
        assert_eq!(m.ui.routes, ["/terminal"]);
    }
}
