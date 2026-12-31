mod apiclient;
mod args;
mod auth;
mod backup;
mod bus;
mod cleanup;
mod cli;
mod conn;
mod coresock;
mod data;
#[cfg(feature = "dev")]
mod devmods;
mod diag;
mod grant;
mod guard;
mod halt;
mod http;
mod ingress;
mod journal;
mod listen;
mod log;
mod module;
mod ndms;
mod run;
mod server;
mod settings;
mod sys;
#[cfg(test)]
mod testutil;
mod tunnel;
mod ui;
mod update;

use args::*;
use auth::access::Access;
use auth::shadow::ShadowFiles;
use awgm_store as store;
use cleanup::*;
use halt::*;
use std::collections::BTreeSet;
use std::io::{ErrorKind, Read};
use std::net::{SocketAddr, SocketAddrV4};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use awgm_proto::catalog::Catalog;
use awgm_proto::package::{CATALOG_FILE, DATA_DIR, KMOD_DIR, MODULES_DIR};
use awgm_proto::{CORE_SOCK_FILE, RUN_DIR, SPOOL_DIR};
use cli::{CLI_TOKEN_DESCRIPTION, USAGE};
use conn::{Conns, Limits, NOFILE_NEED, Nofile};
use coresock::CoreSock;
use data::{CORE_SCHEMA, CoreData};
#[cfg(feature = "dev")]
use devmods::dev_modules;
use http::App;
use module::disk;
use module::exclusive::Exclusive;
use module::install::{self, Installer};
use ingress::Ingress;
use module::ports::Ports;
use module::publications::{self, Publications};
#[cfg(feature = "dev")]
use module::Found;
use module::{Boot, Modules, Paths, Registry};
use ndms::bus::BUS_SOCKET;
use ndms::Firmware;
use ndms::facade::{self, NdmsConfig};
use ndms::firmware::{self, COMPONENTS_XML, Release};
use ndms::hooks::{self, NDM_DIR, SpoolLock};
use ndms::token::{self, SysNdmc, TOKEN_DESCRIPTION};
use ndms::transport::RciConfig;
use ndms::write::escape;
use run::{crash, leftovers, notify::{self, Notice}};
use server::Server;
use store::StoreHandle;
use sys::clock::{boot_secs, unix_now};
use sys::exec::{EXEC_TIMEOUT, Runner, SysRunner};
use sys::nginx::Nginx;
use sys::kmod::Kmod;
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::Instant;
use tunnel::guest::Guests;
use tunnel::speed::Speed;
use tunnel::supervisor;
use tunnel::world::World;

/// Версия выпуска — одна на ядро и модули (`awgm-proto`).
pub(crate) use awgm_proto::VERSION;

const CORE_FILE: &str = "core.json";
/// Сессии и отказы роутера — в каталоге сокетов, на tmpfs: перезапуск ядра переживают, флеш не трогают.
const AUTH_FILE: &str = "auth.json";
/// Базы учёток Entware.
const SHADOW: &str = "/opt/etc/shadow";
const PASSWD: &str = "/opt/etc/passwd";

/// `serve` или `cleanup` до конца. Отказ — строка журнала ядра с уровнем; usage и вывод CLI — без
/// него.
fn core(run: impl Future<Output = Result<(), String>>) -> ExitCode {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    match rt.block_on(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log::error(e);
            ExitCode::FAILURE
        }
    }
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
                let restart = http::Restart::default();
                let code = core(serve(a, restart.clone()));
                // Просьба перезапустить — не авария, даже если остановка не всё досохранила: причина уже в журнале.
                return if restart.initialized() { ExitCode::from(run::rule::EXIT_RESTART) } else { code };
            }
            None => Err(USAGE.to_owned()),
        },
        ["cleanup", rest @ ..] => match parse_common(rest) {
            Some(a) => return core(cleanup(a)),
            None => Err(USAGE.to_owned()),
        },
        ["start", rest @ ..] => run::start::run(rest),
        ["supervise", rest @ ..] => run::supervise::run(rest),
        ["stop", rest @ ..] => run::stop::run(rest),
        ["status", rest @ ..] => match run::status::run(rest) {
            Ok(code) => return code,
            Err(e) => Err(e),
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

/// Без каталога первое сохранение core.json упало бы уже после старта. Созданным нами
/// каталогам 0700 ставится явно: `mode` у `DirBuilder` режется umask. Права
/// существующего не меняются.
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
    /// Установленные модули; в dev-сборке — и из `--module`.
    pub modules: Registry,
    /// Каталог модулей прочитан; `false` — чего нет в реестре, может быть на диске.
    pub modules_read: bool,
    /// Каталог модулей: его убирает старт под замком spool.
    pub modules_dir: PathBuf,
    /// Каталог выпуска (`catalog.json`).
    pub catalog: Catalog,
    pub paths: Paths,
    /// `--sys-root`: под ним чужие замки групп взаимоисключения.
    pub root: PathBuf,
    /// `starting.lock`: отпускается, когда ядро готово.
    pub starting: Option<std::fs::File>,
    pub restart: http::Restart,
}

/// Канал NDMS под `--sys-root`. Токен — только ядру и только на ≥ 5.02 (Р1, решает `Token` по
/// версии).
fn ndms_config(root: &Path, rci: Option<SocketAddr>, firmware: Option<Firmware>, spool: Arc<SpoolLock>) -> NdmsConfig {
    let router = RciConfig::router();
    NdmsConfig {
        rci: RciConfig {
            addr: rci.unwrap_or(router.addr),
            firmware,
            ndmc: Some(Arc::new(SysNdmc)),
            scgi_socket: under(root, &router.scgi_socket),
            ..router
        },
        bus_socket: under(root, BUS_SOCKET),
        spool,
        ndm_dir: under(root, NDM_DIR),
        sysfs: under(root, "/sys/class/net"),
        uptime: ndms::save::read_uptime,
    }
}

/// Первое действие `serve` и `cleanup`: `core.json` и каталог модулей может вести другой процесс.
fn lock_core(root: &Path) -> Result<Arc<SpoolLock>, String> {
    SpoolLock::take(under(root, SPOOL_DIR)).map(Arc::new).map_err(|e| format!("замок: {e}"))
}

fn load_core(data_dir: &Path) -> Result<StoreHandle<CoreData>, String> {
    store::load(data_dir.join(CORE_FILE), CORE_SCHEMA, |m| log::warn(m)).map_err(|e| e.to_string())
}

/// `awgm-fetch` — рядом с бинарём ядра (П11).
fn fetch_bin() -> Result<PathBuf, String> {
    Ok(std::env::current_exe().map_err(|e| format!("путь бинаря ядра: {e}"))?.with_file_name("awgm-fetch"))
}

async fn serve(a: ServeArgs<'_>, restart: http::Restart) -> Result<(), String> {
    // Отказ — до любых действий.
    let fixed = a
        .listen
        .map(|v| v.parse::<SocketAddrV4>().ok().filter(|a| !a.ip().is_unspecified()).ok_or_else(|| format!("--listen {v}: нужен IPv4-адрес с портом, не 0.0.0.0")))
        .transpose()?;
    let rci_addr = a.rci.map(|v| v.parse::<SocketAddr>().map_err(|e| format!("--rci {v}: {e}"))).transpose()?;
    let root = &a.sys_root;
    let run = under(root, RUN_DIR);
    let lock = lock_core(root)?;
    // До конца процесса: по нему ядро находят `start` и остановка.
    let (_held, starting) = run::hold_core(&run)?;
    #[cfg(feature = "dev")]
    let flags = dev_modules(&a.modules, &run)?;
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
    let store = load_core(&a.data_dir)?;
    let modules_dir = under(root, MODULES_DIR);
    let (found, unread) = match disk::find(&modules_dir) {
        Ok(f) => (f, None),
        Err(e) => (Vec::new(), Some(e)),
    };
    #[cfg(feature = "dev")]
    let found = found.into_iter().chain(flags.into_iter().map(Found::Ok)).collect();
    let modules = Registry::new(found)?;
    let catalog = disk::load_catalog(&under(root, CATALOG_FILE));
    let fetch = fetch_bin()?;
    create_data_dir(&a.data_dir)?;
    let mut rand = std::fs::File::open("/dev/urandom").map_err(|e| format!("/dev/urandom: {e}"))?;
    // Номер экземпляра ядра (`connected`): модуль по нему видит рестарт ядра.
    let mut instance = [0u8; 8];
    rand.read_exact(&mut instance).map_err(|e| format!("/dev/urandom: {e}"))?;
    let instance_id: String = instance.iter().map(|b| format!("{b:02x}")).collect();
    let env = TunnelEnv {
        store,
        proc: under(root, "/proc"),
        kmod: Kmod::new(under(root, KMOD_DIR), under(root, "/sys/module"), under(root, "/proc"), release.as_ref().map(|r| r.model.clone())),
        release,
        rand: Box::new(rand),
        bus: bus::Bus::new(instance_id),
        modules,
        modules_read: unread.is_none(),
        modules_dir: modules_dir.clone(),
        catalog,
        paths: Paths { run, data: a.data_dir.join("modules"), fetch },
        root: root.clone(),
        starting: Some(starting),
        restart: restart.clone(),
    };
    let cfg = ndms_config(root, rci_addr, fw, lock);
    // Обработчики — до старта канала: сигнал во время старта не убивает процесс мимо shutdown.
    let mut term = signal(SignalKind::terminate()).map_err(|e| format!("SIGTERM: {e}"))?;
    let mut int = signal(SignalKind::interrupt()).map_err(|e| format!("SIGINT: {e}"))?;
    // Порт — до канала: занятый порт не должен ставить скрипты хуков и трогать NDMS.
    let first = listen::first(fixed, &env.store)?;
    // После отказов старта: их строка — первая и единственная.
    if root != Path::new("/") {
        log::warn(format_args!("тестовый режим: системные пути под --sys-root {}", root.display()));
    }
    #[cfg(feature = "dev")]
    log::warn(format_args!("сборка dev ({DEV_MARKER}): неподписанные модули разрешены"));
    if unknown_release {
        log::warn(format_args!("версия прошивки не прочитана ({}): nativewg и модуль ядра недоступны", components.display()));
    }
    if let Nofile::Short { have } = conn::ensure_nofile(NOFILE_NEED) {
        log::warn(format_args!("дескрипторов процессу доступно {have}, нужно {NOFILE_NEED}: часть соединений может ждать"));
    }
    if let Some(e) = unread {
        log::error(format_args!("каталог модулей {}: {e}; ядро работает без его модулей", modules_dir.display()));
    }
    let stop = async move {
        let code = tokio::select! {
            _ = term.recv() => 0,
            _ = int.recv() => 0,
            _ = restart.wait() => run::rule::EXIT_RESTART,
        };
        notify::send(Notice::Stopping { code });
    };
    serve_with(first, cfg, env, stop).await
}

/// HTTP, канал NDMS, туннели, `core.sock` и модули до `stop` или до конца читателя хуков.
/// Порядок: HTTP сразу (до готовности — только `/api/health`, R001) → старт канала (`stop` во
/// время старта бросает его: Drop читателя снимает spool) → HTTP на адресах интерфейсов → туннели → `core.sock` → модули →
/// полный API. Остановка — `halt` → остановка туннелей (B23: идущие шаги дожидаются, команд
/// нет) → сохранение несохранённого и снятие spool. Конец читателя — та же остановка, но
/// код ≠ 0: без хуков карта молча устаревает (Р6).
pub(crate) async fn serve_with(
    first: listen::First,
    cfg: NdmsConfig,
    env: TunnelEnv,
    stop: impl Future<Output = ()> + Send + 'static,
) -> Result<(), String> {
    // Отпускается последним.
    let _lock = cfg.spool.clone();
    let what = format!("HTTP {}", first.addr());
    let (port, fixed) = (first.addr().port(), first.fixed());
    let mut stop = Box::pin(stop);
    let (gated, gate) = http::gated(ui::Ui::new(&env.root));
    let closing = gate.clone();
    let conns = Conns::new(gated, Limits::PANEL);
    let listen = listen::spawn(first, env.store.clone(), conns.clone(), env.bus.clone(), env.paths.run.join(run::LISTEN_FILE));
    let listeners = listen.clone();
    let http = Server::spawn(|rx| async move {
        let _ = rx.await;
        closing.close();
        listeners.shutdown().await;
        conns.drain().await;
        Ok(())
    });
    let files = ShadowFiles { shadow: under(&env.root, SHADOW), passwd: under(&env.root, PASSWD) };
    // До старта канала (он ждёт NDMS до 75 с): служба вне AWGM стартует вместе с роутером и за
    // это время заняла бы замок.
    let exclusive = Exclusive::new(env.store.clone(), env.bus.clone(), env.root.clone(), env.modules.clone());
    exclusive.start().await;
    notify::send(Notice::Locked { port });
    let (sysfs, ndm) = (cfg.sysfs.clone(), cfg.ndm_dir.clone());
    let started = tokio::select! {
        r = facade::start(cfg) => r.map_err(|e| e.to_string()),
        () = &mut stop => {
            log::info("остановка во время старта канала NDMS: старт брошен");
            return http.stop_logged(Instant::now() + HTTP_DRAIN_BOUND, &what).await;
        }
    };
    let (running, hooks) = match started {
        Ok(r) => r,
        Err(e) => {
            notify::send(Notice::Stopping { code: 1 });
            let _ = http.stop_logged(Instant::now() + HTTP_DRAIN_BOUND, &what).await;
            return Err(e);
        }
    };
    listen.attach(running.ndms.ifaces().clone()).await;
    // Каталог модулей не прочитан — модуль, которого не видно, может быть установлен: его право не
    // трогаем, мусор не убираем. Уборка — до запуска модулей.
    if env.modules_read {
        exclusive.forget_absent().await;
        let dir = env.modules_dir.clone();
        if let Err(e) = tokio::task::spawn_blocking(move || disk::sweep(&dir)).await {
            log::error(format_args!("уборка каталога модулей: {e}"));
        }
    }
    let system = Arc::new(http::System { release: env.release.clone(), started: unix_now(), crash: crash::read(&env.paths.run) });
    let bus = env.bus.clone();
    let speed = Speed::new(&env.root, bus.clone());
    let w = World::system(running.ndms.clone(), env.store, env.kmod, (sysfs, env.proc), env.release, env.bus, speed);
    // Задача кончается вместе с хранилищем: держит только приёмник снимков.
    tunnel::events::spawn(w.store.subscribe(), w.bus.clone());
    tokio::spawn(journal::journal().stream(w.bus.clone()));
    let (ndms, store, proc) = (w.ndms.clone(), w.store.clone(), w.proc.clone());
    let saver = ndms.saver().clone();
    tokio::spawn(http::save_stream(saver.status(), bus.clone()));
    let access = Access::open(env.paths.run.join(AUTH_FILE), files, ndms.clone(), store.clone(), bus.clone(), boot_secs);
    let tunnels = supervisor::spawn(w.clone(), hooks, env.rand, unix_now);
    let reader_end = running.reader_end();
    let cs_path = env.paths.run.join(CORE_SOCK_FILE);
    let mut died = false;
    // `bind` снимает оставшийся файл сокета — только под замком: второе ядро откажет
    // на нём, не тронув сокет работающего.
    let (served, settled) = match coresock::bind(&env.paths.run) {
        Err(e) => {
            notify::send(Notice::Stopping { code: 1 });
            let _ = http.stop_logged(Instant::now() + HTTP_DRAIN_BOUND, &what).await;
            (Err(e), access.settle())
        }
        Ok(cl) => {
            let icfg = install::Cfg { modules: env.modules_dir, ndm, data: env.paths.data.clone(), catalog: Arc::new(env.catalog), fetch: env.paths.fetch.clone(), space: disk::free_space };
            let updates = update::spawn(env.root.clone(), env.paths.fetch.clone(), bus.clone(), tunnels.wan_ups(), unix_now);
            let run = env.paths.run.clone();
            let modules = module::spawn(env.modules, env.paths, bus.clone(), Some(tunnels.clone()), Boot::Run);
            let ports = Ports::new(store.clone(), bus.clone(), ndms.clone(), modules.clone(), proc.clone(), tunnels.wans());
            let ports_task = ports.start(env.modules_read);
            let ingress = Ingress::new(ingress::ADDR, ingress::MAX_CONNS, modules.clone());
            let (run_dir, running_modules) = (run.clone(), modules.clone());
            let procs = move || sys::memory::Procs {
                supervisor: run::supervised(&run_dir).unwrap_or(false).then(|| std::os::unix::process::parent_id() as i32),
                modules: running_modules.pids(),
            };
            let stats = sys::stats::spawn(proc.clone(), under(&env.root, sys::stats::THERMAL), bus.clone(), ndms.ifaces().clone(), procs);
            let guests = Guests::new(w.clone(), modules.clone());
            let guests_task = guests.start(tunnels.wans());
            let traffic = tunnel::traffic::spawn(w, guests.clone(), unix_now);
            let nginx = Nginx::new(env.root, run.clone(), Arc::new(SysRunner { timeout: EXEC_TIMEOUT }));
            let publications = Publications::new(store.clone(), bus.clone(), ndms.clone(), modules.clone(), publications::Cfg { proc, ingress: ingress.clone(), nginx, fixed });
            let publications_task = publications.start(env.modules_read);
            let installer = install::spawn(install::Ctx { cfg: icfg, modules: modules.clone(), exclusive: exclusive.clone(), ports: ports.clone(), publications: publications.clone(), guests: guests.clone(), ndms: ndms.clone(), bus: bus.clone() }, tunnels.wan_ups());
            let r = coresock::router(CoreSock { tunnels: Some(tunnels.clone()), guests: Some(guests.clone()), ndms, store, bus: bus.clone(), modules: modules.clone(), exclusive: exclusive.clone(), ports: ports.clone(), publications: publications.clone() });
            // Подключения модулей до `serve` ждут в очереди `listen`.
            let cs = Server::spawn(|rx| {
                coresock::serve(cl, r, async move {
                    let _ = rx.await;
                })
            });
            let app = App { system, stats: stats.clone(), traffic: traffic.clone(), journal: journal::journal(), saver, diag: Default::default(), backup: Default::default(), tunnels: tunnels.clone(), guests, modules: modules.clone(), exclusive, ports, publications, bus: bus.clone(), installer: installer.clone(), access: access.clone(), listen: listen.clone(), restart: env.restart, updates: updates.clone(), run: run.into() };
            // Раньше ответа панели: кому она ответила, тот вправе считать ядро готовым и не ждать в `status`.
            drop(env.starting);
            notify::send(Notice::Ready);
            gate.open(http::router(app), access.auth.clone(), modules.clone());
            log::info(format_args!("ядро готово, версия {VERSION}"));
            tokio::select! {
                () = &mut stop => {}
                () = reader_end => {
                    log::error("хуки ndm: читатель spool остановился — остановка ядра");
                    notify::send(Notice::Stopping { code: 1 });
                    died = true;
                }
            }
            let settled = access.settle();
            let (served, ()) = tokio::join!(halt(&bus, (http, &what), installer, modules, cs, &cs_path), updates.shutdown());
            ports_task.abort();
            publications_task.abort();
            guests_task.abort();
            ingress.shutdown();
            stats.shutdown();
            traffic.shutdown();
            (served, settled)
        }
    };
    tunnels.shutdown().await;
    // Причину (граница или отказ полёта) уже напечатали фасад и координатор сохранения —
    // здесь только итог для кода выхода, без повтора текста.
    let saved = running
        .shutdown()
        .await
        .map_err(|_| "остановка: конфигурация NDMS могла не попасть во флеш (причина — выше)".to_owned());
    settled.await;
    let hooks = if died { Err("остановка: читатель spool хуков ndm остановился (причина — выше)".to_owned()) } else { Ok(()) };
    served.and(saved).and(hooks)
}

/// Файловый шаг — вне потока рантайма.
async fn blocking(f: impl FnOnce() -> std::io::Result<()> + Send + 'static) -> std::io::Result<()> {
    tokio::task::spawn_blocking(f).await.unwrap_or_else(|e| Err(e.into()))
}

/// Окружение туннелей в каталоге теста: пустой `core.json`, модуля ядра нет, версия неизвестна.
#[cfg(test)]
pub(crate) fn test_env(dir: &Path) -> TunnelEnv {
    TunnelEnv {
        store: store::load::<CoreData>(dir.join(CORE_FILE), CORE_SCHEMA, |m| log::warn(m)).unwrap(),
        proc: dir.join("proc"),
        kmod: Kmod::new(dir.join("kmod"), dir.join("sys_module"), dir.join("proc"), None),
        release: None,
        rand: Box::new(std::fs::File::open("/dev/urandom").unwrap()),
        bus: bus::Bus::new("test".into()),
        modules: Registry::of(Vec::new()),
        modules_read: true,
        modules_dir: dir.join("modules_dir"),
        catalog: disk::empty_catalog(),
        paths: Paths { run: dir.join("run"), data: dir.join("modules"), fetch: dir.join("awgm-fetch") },
        root: dir.join("root"),
        starting: None,
        restart: Default::default(),
    }
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
