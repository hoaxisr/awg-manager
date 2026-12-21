mod apiclient;
mod bus;
mod cli;
mod coresock;
mod data;
mod grant;
mod http;
mod log;
mod module;
mod ndms;
mod sys;
#[cfg(test)]
mod testutil;
mod tunnel;

use awgm_store as store;
use std::future::IntoFuture;
use std::io::Read;
use std::net::SocketAddr;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cli::USAGE;
use data::{CORE_SCHEMA, CoreData};
use ndms::bus::BUS_SOCKET;
use ndms::facade::{self, NdmsConfig};
use ndms::firmware::{self, COMPONENTS_XML, Release};
use ndms::hooks::{NDM_DIR, SPOOL_DIR};
use ndms::token::SysNdmc;
use ndms::transport::RciConfig;
use store::StoreHandle;
use sys::exec::{EXEC_TIMEOUT, SysRunner};
use sys::kmod::Kmod;
use sys::wgnl::Netlink;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;
use tunnel::route::SysResolve;
use tunnel::supervisor;
use tunnel::world::World;

/// Версия выпуска — одна на ядро и модули (`awgm-proto`).
pub(crate) use awgm_proto::VERSION;

/// Каталог данных по умолчанию — общий с Go 2.x (global-constraints): на стенде — `--data-dir`.
const DATA_DIR: &str = "/opt/etc/awg-manager";
const CORE_FILE: &str = "core.json";

struct ServeArgs<'a> {
    listen: &'a str,
    data_dir: PathBuf,
    rci: Option<&'a str>,
    sys_root: PathBuf,
}

/// Флаги `serve` парами, каждый не больше раза; `--listen` обязателен.
fn parse_serve<'a>(args: &[&'a str]) -> Option<ServeArgs<'a>> {
    let (mut listen, mut data_dir, mut rci, mut sys_root) = (None, None, None, None);
    let mut it = args.iter();
    while let Some(&flag) = it.next() {
        let v = *it.next()?;
        match flag {
            "--listen" if listen.is_none() => listen = Some(v),
            "--data-dir" if data_dir.is_none() => data_dir = Some(PathBuf::from(v)),
            "--rci" if rci.is_none() => rci = Some(v),
            "--sys-root" if sys_root.is_none() => sys_root = Some(PathBuf::from(v)),
            _ => return None,
        }
    }
    Some(ServeArgs {
        listen: listen?,
        data_dir: data_dir.unwrap_or_else(|| PathBuf::from(DATA_DIR)),
        rci,
        sys_root: sys_root.unwrap_or_else(|| PathBuf::from("/")),
    })
}

/// Системный путь под `--sys-root` (на роутере — `/`, путь не меняется).
fn under(root: &Path, abs: impl AsRef<Path>) -> PathBuf {
    let abs = abs.as_ref();
    root.join(abs.strip_prefix("/").unwrap_or(abs))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let r = match args.as_slice() {
        ["--version"] => {
            println!("{VERSION}");
            Ok(())
        }
        ["serve", rest @ ..] => match parse_serve(rest) {
            Some(a) => {
                let r = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("tokio runtime")
                    .block_on(serve(a));
                // Отказ serve — строка журнала ядра с уровнем; usage и вывод CLI — без него.
                if let Err(e) = r {
                    log::error(e);
                    return ExitCode::FAILURE;
                }
                Ok(())
            }
            None => Err(USAGE.to_owned()),
        },
        ["ndms", rest @ ..] => cli::run(rest),
        ["api", rest @ ..] => apiclient::run(rest),
        _ => Err(USAGE.to_owned()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // Текст usage и отказы CLI стенда — как есть, без уровня журнала.
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// Срок дренажа HTTP после сигнала: долгое соединение (будущий SSE) не должно съесть время
/// сохранения. Остановка целиком: HTTP_DRAIN_BOUND 10 с + TUNNELS_STOP_BOUND 15 с +
/// SHUTDOWN_FLUSH_BOUND 60 с = 85 с < STOP_WAIT 90 с init-скрипта (Go 2.x, entware/files/etc/init.d/S99awg-manager), после
/// которого SIGKILL: сохранение успевает закончиться или упасть по своей границе. Сигнал во
/// время старта канала (первый список ждёт до 45 + 30 с) старт бросает сразу — время старта
/// в эту сумму не входит.
const HTTP_DRAIN_BOUND: Duration = Duration::from_secs(10);

/// `fut` до конца, но после `fired` — не дольше `bound`; `None` — граница вышла.
async fn bounded_after<F: Future>(fut: F, fired: oneshot::Receiver<()>, bound: Duration) -> Option<F::Output> {
    tokio::pin!(fut);
    tokio::select! {
        r = &mut fut => return Some(r),
        // Отправитель брошен без сигнала — только вместе с концом `fut`: ниже он сразу готов.
        _ = fired => {}
    }
    tokio::time::timeout(bound, fut).await.ok()
}

/// Без каталога первое сохранение core.json упало бы уже после старта. Созданным нами
/// каталогам 0700 ставится явно: `mode` у `DirBuilder` режется umask. Существующий не
/// трогается — его делит Go 2.x.
pub(crate) fn create_data_dir(dir: &Path) -> Result<(), String> {
    let err = |e: std::io::Error| format!("каталог данных {}: {e}", dir.display());
    let missing: Vec<&Path> =
        dir.ancestors().take_while(|p| !p.as_os_str().is_empty() && std::fs::symlink_metadata(p).is_err()).collect();
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(err)?;
    for p in missing {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700)).map_err(err)?;
    }
    Ok(())
}

/// Окружение туннелей, кроме канала NDMS (его даёт старт канала в `serve_with`).
pub(crate) struct TunnelEnv {
    pub store: StoreHandle<CoreData>,
    pub proc: PathBuf,
    pub kmod: Kmod,
    pub release: Option<Release>,
    /// Источник id туннелей (`/dev/urandom`).
    pub rand: Box<dyn Read + Send>,
    pub bus: bus::Bus,
}

async fn serve(a: ServeArgs<'_>) -> Result<(), String> {
    // Р2: API без авторизации — только loopback; отказ до любых действий.
    let listen: SocketAddr = a.listen.parse().map_err(|e| format!("--listen {}: {e}", a.listen))?;
    if !listen.ip().is_loopback() {
        return Err(format!("--listen {listen}: API без авторизации — только loopback (127.0.0.1, ::1)"));
    }
    let rci_addr = a.rci.map(|v| v.parse::<SocketAddr>().map_err(|e| format!("--rci {v}: {e}"))).transpose()?;
    let root = &a.sys_root;
    let components = under(root, COMPONENTS_XML);
    // Q6: < 5.0 — отказ до NDMS. Выпуск не прочитался (нет файла, модели, стадии) — старт:
    // отказывать нечем, а без версии nativewg отказывает сам (Unsupported), модуль ядра не
    // грузится (UnknownModel) — kernel-туннели получат причину, ничего не уйдёт в систему.
    // Версия — отдельно от выпуска целиком: 4.x без модели или стадии тоже отказ.
    let fw = firmware::read(&components);
    if fw.is_some_and(|f| !f.supported()) {
        return Err("KeeneticOS < 5.0 не поддерживается".to_owned());
    }
    let release = firmware::read_release(&components);
    let unknown_release = release.is_none();
    // Чтение core.json и components.xml — блокирующее, но до того, как рантайм занят
    // работой: задач ещё нет, ждать некому.
    // Битый или чужой файл — отказ старта до NDMS, файл не трогаем (ADR-0011).
    let store = store::load::<CoreData>(a.data_dir.join(CORE_FILE), CORE_SCHEMA, |m| log::warn(m)).map_err(|e| e.to_string())?;
    create_data_dir(&a.data_dir)?;
    let mut rand = std::fs::File::open("/dev/urandom").map_err(|e| format!("/dev/urandom: {e}"))?;
    // Номер экземпляра ядра (`connected`): модуль по нему видит рестарт ядра.
    let mut instance = [0u8; 8];
    rand.read_exact(&mut instance).map_err(|e| format!("/dev/urandom: {e}"))?;
    let instance_id: String = instance.iter().map(|b| format!("{b:02x}")).collect();
    // Токен — только ядру и только на ≥ 5.02 (Р1, решает Token по версии).
    let router = RciConfig::router();
    let mut rci = RciConfig {
        firmware: fw,
        ndmc: Some(Arc::new(SysNdmc)),
        scgi_socket: under(root, &router.scgi_socket),
        ..router
    };
    if let Some(addr) = rci_addr {
        rci.addr = addr;
    }
    let env = TunnelEnv {
        store,
        proc: under(root, "/proc"),
        kmod: Kmod::new(a.data_dir.join("modules"), under(root, "/sys/module"), release.as_ref().map(|r| r.model.clone())),
        release,
        rand: Box::new(rand),
        bus: bus::Bus::new(instance_id),
    };
    let cfg = NdmsConfig {
        rci,
        bus_socket: under(root, BUS_SOCKET),
        spool_dir: under(root, SPOOL_DIR),
        ndm_dir: under(root, NDM_DIR),
        sysfs: under(root, "/sys/class/net"),
        ..NdmsConfig::router()
    };
    // Обработчики — до старта канала: сигнал во время старта не убивает процесс мимо shutdown.
    let mut term = signal(SignalKind::terminate()).map_err(|e| format!("SIGTERM: {e}"))?;
    let mut int = signal(SignalKind::interrupt()).map_err(|e| format!("SIGINT: {e}"))?;
    // Порт — до канала: занятый порт не должен ставить скрипты хуков и трогать NDMS.
    let l = tokio::net::TcpListener::bind(listen).await.map_err(|e| format!("listen {listen}: {e}"))?;
    // После отказов старта: их строка — первая и единственная.
    if root != Path::new("/") {
        log::warn(format_args!("тестовый режим: системные пути под --sys-root {}", root.display()));
    }
    if unknown_release {
        log::warn(format_args!("версия прошивки не прочитана ({}): nativewg и модуль ядра недоступны", components.display()));
    }
    let stop = async move {
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
    };
    serve_with(l, cfg, env, stop).await
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Канал NDMS, туннели и HTTP до `stop` или до конца читателя хуков. Порядок: старт канала
/// (`stop` во время старта бросает его: Drop читателя снимает spool) → туннели → HTTP →
/// дренаж с границей → остановка туннелей (B23: идущие шаги дожидаются, команд нет) →
/// сохранение несохранённого и снятие spool. Конец читателя — та же остановка, но код ≠ 0:
/// без хуков карта молча устаревает (Р6).
pub(crate) async fn serve_with(
    l: tokio::net::TcpListener,
    cfg: NdmsConfig,
    env: TunnelEnv,
    stop: impl Future<Output = ()> + Send + 'static,
) -> Result<(), String> {
    let addr = l.local_addr().map_err(|e| format!("listen: {e}"))?;
    let mut stop = Box::pin(stop);
    let sysfs = cfg.sysfs.clone();
    let (running, hooks) = tokio::select! {
        r = facade::start(cfg) => r.map_err(|e| e.to_string())?,
        () = &mut stop => {
            log::info("остановка во время старта канала NDMS: старт брошен");
            return Ok(());
        }
    };
    let w = World {
        ndms: running.ndms.clone(),
        store: env.store,
        run: Arc::new(SysRunner { timeout: EXEC_TIMEOUT }),
        dns: Arc::new(SysResolve),
        wg: Arc::new(Netlink),
        kmod: Arc::new(env.kmod),
        sysfs,
        proc: env.proc,
        release: env.release,
        bus: env.bus,
    };
    // Задача кончается вместе с хранилищем: держит только приёмник снимков.
    tunnel::events::spawn(w.store.subscribe(), w.bus.clone());
    let tunnels = supervisor::spawn(w, hooks, env.rand, unix_now);
    let reader_end = running.reader_end();
    let (fired_tx, fired) = oneshot::channel();
    let (died_tx, mut died) = oneshot::channel();
    log::info(format_args!("HTTP: {addr}"));
    let server = axum::serve(l, http::router(tunnels.clone())).with_graceful_shutdown(async move {
        tokio::select! {
            () = stop => {}
            () = reader_end => {
                log::error("хуки ndm: читатель spool остановился — остановка ядра");
                let _ = died_tx.send(());
            }
        }
        let _ = fired_tx.send(());
    });
    let served = match bounded_after(server.into_future(), fired, HTTP_DRAIN_BOUND).await {
        Some(r) => r.map_err(|e| format!("serve {addr}: {e}")),
        None => {
            log::warn(format_args!("остановка: HTTP-соединения не закрылись за {HTTP_DRAIN_BOUND:?} — сохранение их не ждёт"));
            Ok(())
        }
    };
    tunnels.shutdown().await;
    // Причину (граница или отказ полёта) уже напечатали фасад и координатор сохранения —
    // здесь только итог для кода выхода, без повтора текста.
    let saved = running
        .shutdown()
        .await
        .map_err(|_| "остановка: конфигурация NDMS могла не попасть во флеш (причина — выше)".to_owned());
    let hooks = match died.try_recv() {
        Ok(()) => Err("остановка: читатель spool хуков ndm остановился (причина — выше)".to_owned()),
        Err(_) => Ok(()),
    };
    served.and(saved).and(hooks)
}

/// Окружение туннелей в каталоге теста: пустой `core.json`, модуля ядра нет, версия неизвестна.
#[cfg(test)]
pub(crate) fn test_env(dir: &Path) -> TunnelEnv {
    TunnelEnv {
        store: store::load::<CoreData>(dir.join(CORE_FILE), CORE_SCHEMA, |m| log::warn(m)).unwrap(),
        proc: dir.join("proc"),
        kmod: Kmod::new(dir.join("modules"), dir.join("sys_module"), None),
        release: None,
        rand: Box::new(std::fs::File::open("/dev/urandom").unwrap()),
        bus: bus::Bus::new("test".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::Instant;

    /// Метки `dead_code` (`expect`/`allow`) в коде: файл и строка за меткой.
    fn dead_code_markers(files: &[(String, String)]) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (rel, code) in files {
            let lines: Vec<&str> = code.lines().collect();
            for (i, l) in lines.iter().enumerate() {
                if l.contains("expect(dead_code") || l.contains("allow(dead_code") {
                    out.push((rel.clone(), lines.get(i + 1).map_or(String::new(), |n| n.trim().to_owned())));
                }
            }
        }
        out
    }

    // Всё P3 подключено к `serve`: метки — у `Saver::status` (потребитель — P4), у входов
    // сервера core.sock (`bind`, `router`, `serve`) и надзора модулей (`spawn`, `ModuleInfo`,
    // `list`, `state`, `sock`, `start`, `reset`, `shutdown`) — подключаются к `serve` в
    // задаче 10. Мутация: вернуть метку на `tunnel/mod.rs` → красный.
    #[test]
    fn p3_no_dead_code_markers_left() {
        let planted = [("x.rs".to_owned(), "#[allow(dead_code)]\nfn f() {}\n#![cfg_attr(not(test), expect(dead_code))]\n".to_owned())];
        assert_eq!(dead_code_markers(&planted), [("x.rs".to_owned(), "fn f() {}".to_owned()), ("x.rs".to_owned(), String::new())]);
        let mut found = dead_code_markers(&crate::testutil::prod_sources());
        found.sort();
        let mut want = [
            ("coresock.rs", "pub fn bind("),
            ("coresock.rs", "pub fn router("),
            ("coresock.rs", "pub async fn serve("),
            ("module/mod.rs", "pub struct ModuleInfo {"),
            ("module/mod.rs", "pub fn spawn("),
            ("module/mod.rs", "pub fn list("),
            ("module/mod.rs", "pub fn state("),
            ("module/mod.rs", "pub fn sock("),
            ("module/mod.rs", "pub async fn start("),
            ("module/mod.rs", "pub async fn reset("),
            ("module/mod.rs", "pub async fn shutdown("),
            ("ndms/save.rs", "pub fn status("),
        ];
        want.sort();
        assert_eq!(found.len(), want.len(), "{found:?}");
        for ((file, next), (wf, wn)) in found.iter().zip(want) {
            assert!(file == wf && next.starts_with(wn), "{found:?}");
        }
    }

    #[test]
    fn serve_sys_root_prefixes_system_paths() {
        assert_eq!(under(Path::new("/"), COMPONENTS_XML), PathBuf::from("/etc/components.xml"));
        assert_eq!(under(Path::new("/r"), SPOOL_DIR), PathBuf::from("/r/var/run/awgm-core/hooks"));
    }

    // storage B1 (Go AtomicWrite…Parent…): каталог данных и недостающие родители — 0700.
    #[test]
    fn data_dir_created_0700() {
        use std::os::unix::fs::PermissionsExt;
        let t = crate::testutil::TmpDir::new("datadir");
        let d = t.join("a/b");
        create_data_dir(&d).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o7777;
        for p in [t.join("a"), d.clone()] {
            assert_eq!(mode(&p), 0o700, "{p:?}");
        }
        create_data_dir(&d).unwrap();
        // Существующий каталог (2.x делит его с ядром) и родитель над созданным не трогаются.
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&*t, std::fs::Permissions::from_mode(0o751)).unwrap();
        create_data_dir(&d).unwrap();
        create_data_dir(&t.join("c")).unwrap();
        assert_eq!(mode(&d), 0o755);
        assert_eq!(mode(&t), 0o751);
        assert_eq!(mode(&t.join("c")), 0o700);
    }

    // На месте родителя файл — отказ старта с путём, а не паника или молчание.
    #[test]
    fn data_dir_parent_is_file_errors_with_path() {
        let t = crate::testutil::TmpDir::new("datadir-file");
        std::fs::write(t.join("f"), b"").unwrap();
        let d = t.join("f/data");
        let e = create_data_dir(&d).unwrap_err();
        assert!(e.contains(&d.display().to_string()), "{e}");
    }

    // Мутация: без границы после сигнала → внешний timeout, красный.
    #[tokio::test(start_paused = true)]
    async fn serve_drain_bounded_after_signal() {
        let (tx, fired) = oneshot::channel();
        tx.send(()).unwrap();
        let t = Instant::now();
        let r = tokio::time::timeout(HTTP_DRAIN_BOUND * 2, bounded_after(std::future::pending::<()>(), fired, HTTP_DRAIN_BOUND))
            .await
            .expect("дренаж без границы");
        assert_eq!(r, None);
        assert_eq!(t.elapsed(), HTTP_DRAIN_BOUND);
    }

    // Без сигнала граница не действует: сервер работает сколько угодно.
    #[tokio::test(start_paused = true)]
    async fn serve_no_bound_before_signal() {
        let (_tx, fired) = oneshot::channel::<()>();
        let long = HTTP_DRAIN_BOUND * 10;
        let r = bounded_after(tokio::time::sleep(long), fired, HTTP_DRAIN_BOUND).await;
        assert_eq!(r, Some(()));
    }

    // Дренаж, закончившийся до границы, отдаёт итог сервера.
    #[tokio::test(start_paused = true)]
    async fn serve_drain_finishing_in_time_returns_result() {
        let (tx, fired) = oneshot::channel();
        tx.send(()).unwrap();
        let r = bounded_after(async { tokio::time::sleep(HTTP_DRAIN_BOUND / 2).await; 7 }, fired, HTTP_DRAIN_BOUND).await;
        assert_eq!(r, Some(7));
    }
}
