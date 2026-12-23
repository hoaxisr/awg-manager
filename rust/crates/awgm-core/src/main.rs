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
use std::io::Read;
use std::net::SocketAddr;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use awgm_proto::catalog::Catalog;
use awgm_proto::{CORE_SOCK_FILE, RUN_DIR, SPOOL_DIR};
use cli::USAGE;
use coresock::CoreSock;
use data::{CORE_SCHEMA, CoreData};
use http::App;
use module::disk::{self, CATALOG_FILE, MODULES_DIR};
use module::exclusive::Exclusive;
use module::install::{self, Installer};
#[cfg(feature = "dev")]
use module::{Found, Installed, Source};
use module::{Modules, Paths, Registry};
use ndms::bus::BUS_SOCKET;
use ndms::facade::{self, NdmsConfig};
use ndms::firmware::{self, COMPONENTS_XML, Release};
use ndms::hooks::NDM_DIR;
use ndms::token::SysNdmc;
use ndms::transport::RciConfig;
use store::StoreHandle;
use sys::exec::{EXEC_TIMEOUT, SysRunner};
use sys::kmod::Kmod;
use sys::wgnl::Netlink;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;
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
    /// `--module <имя>=<каталог>` по порядку флагов (только dev).
    #[cfg(feature = "dev")]
    modules: Vec<&'a str>,
}

/// Флаги `serve` парами, каждый не больше раза (`--module` dev-сборки — сколько угодно);
/// `--listen` обязателен.
fn parse_serve<'a>(args: &[&'a str]) -> Option<ServeArgs<'a>> {
    let (mut listen, mut data_dir, mut rci, mut sys_root) = (None, None, None, None);
    #[cfg(feature = "dev")]
    let mut modules = Vec::new();
    let mut it = args.iter();
    while let Some(&flag) = it.next() {
        let v = *it.next()?;
        match flag {
            "--listen" if listen.is_none() => listen = Some(v),
            "--data-dir" if data_dir.is_none() => data_dir = Some(PathBuf::from(v)),
            "--rci" if rci.is_none() => rci = Some(v),
            "--sys-root" if sys_root.is_none() => sys_root = Some(PathBuf::from(v)),
            #[cfg(feature = "dev")]
            "--module" => modules.push(v),
            _ => return None,
        }
    }
    Some(ServeArgs {
        listen: listen?,
        data_dir: data_dir.unwrap_or_else(|| PathBuf::from(DATA_DIR)),
        rci,
        sys_root: sys_root.unwrap_or_else(|| PathBuf::from("/")),
        #[cfg(feature = "dev")]
        modules,
    })
}

/// Метка dev-сборки: её строку `scripts/rust-dev-gate.sh` ищет в бинаре и не пускает такой
/// бинарь в выпуск. Печатается при старте `serve` — оптимизатор строку не выбросит.
#[cfg(feature = "dev")]
const DEV_MARKER: &str = "AWGM-DEV-UNSIGNED-MODULES";

/// `--module <имя>=<каталог>` dev-сборки: модуль из распакованного каталога, без архива и
/// подписи. `run` — каталог сокетов под `--sys-root`: путь сокета проверяется заранее, а не
/// при запуске процесса модуля.
#[cfg(feature = "dev")]
fn load_dev_module(spec: &str, run: &Path) -> Result<Installed, String> {
    let fail = |why: String| format!("--module {spec}: {why}");
    let (name, dir) = spec.split_once('=').ok_or_else(|| fail("нужно <имя>=<каталог>".to_owned()))?;
    let name: awgm_proto::name::ModuleName = name.parse().map_err(fail)?;
    // Канонический путь: `bin` проверяется и запускается один и тот же (относительный `bin`
    // без каталога `Command` искал бы в PATH), `AWGM_MODULE_DIR` не зависит от cwd.
    let dir = std::fs::canonicalize(dir).map_err(|e| fail(format!("каталог {dir:?}: {e}")))?;
    let mf = dir.join("manifest.json");
    let bytes = std::fs::read(&mf).map_err(|e| fail(format!("{}: {e}", mf.display())))?;
    let manifest = awgm_proto::manifest::Manifest::parse(&bytes).map_err(|e| fail(format!("{}: {e}", mf.display())))?;
    if manifest.name != name {
        return Err(fail(format!("в {} имя {}, а не {name}", mf.display(), manifest.name)));
    }
    let bin = dir.join(&manifest.bin);
    let meta = std::fs::metadata(&bin).map_err(|e| fail(format!("{}: {e}", bin.display())))?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return Err(fail(format!("{} — не исполняемый файл", bin.display())));
    }
    awgm_proto::check_sock_len(&module::sock_path(run, &name)).map_err(fail)?;
    Ok(Installed { manifest: Arc::new(manifest), dir, source: Source::Flag })
}

/// Все `--module`: одно имя дважды — отказ (у двух модулей был бы один сокет).
#[cfg(feature = "dev")]
fn dev_modules(specs: &[&str], run: &Path) -> Result<Vec<Installed>, String> {
    let mut out: Vec<Installed> = Vec::new();
    for spec in specs {
        let i = load_dev_module(spec, run)?;
        if out.iter().any(|o| o.manifest.name == i.manifest.name) {
            return Err(format!("--module {spec}: модуль {} задан дважды", i.manifest.name));
        }
        out.push(i);
    }
    Ok(out)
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

/// Срок дренажа HTTP после сигнала: зависшее соединение не должно съесть время сохранения
/// (потоки событий кончаются раньше — по закрытию шины). Остановка целиком:
/// HTTP_DRAIN_BOUND 10 с + TUNNELS_STOP_BOUND 15 с + SHUTDOWN_FLUSH_BOUND 60 с = 85 с <
/// STOP_WAIT 90 с init-скрипта (Go 2.x, entware/files/etc/init.d/S99awg-manager), после
/// которого SIGKILL: сохранение успевает закончиться или упасть по своей границе. Сигнал во
/// время старта канала (первый список ждёт до 45 + 30 с) старт бросает сразу — время старта
/// в эту сумму не входит. П10: остановка модулей идёт одновременно с дренажем и в том же окне:
/// через `STOP_BOUND` 5 с — SIGKILL, не вышедших и после него (процесс завис в ядре ОС) не ждём
/// дольше `MODULES_DOWN_BOUND`. Сервер `core.sock` останавливается после них — тоже в окне от
/// сигнала: сумма не растёт.
const HTTP_DRAIN_BOUND: Duration = Duration::from_secs(10);

/// Срок модулей от сигнала: остаток окна `HTTP_DRAIN_BOUND` — серверу `core.sock`, чтобы он
/// успел закрыть простаивающие соединения и предупреждал только о незакрытых.
const MODULES_DOWN_BOUND: Duration = Duration::from_secs(9);

/// Сервер в своей задаче: HTTP отвечает и во время старта канала (R001), `core.sock` — пока
/// останавливаются модули.
struct Server {
    task: JoinHandle<std::io::Result<()>>,
    stop: oneshot::Sender<()>,
}

impl Server {
    fn spawn<F>(run: impl FnOnce(oneshot::Receiver<()>) -> F) -> Server
    where
        F: Future<Output = std::io::Result<()>> + Send + 'static,
    {
        let (stop, rx) = oneshot::channel();
        Server { task: tokio::spawn(run(rx)), stop }
    }

    /// Плавная остановка: новых соединений нет, простаивающие закрываются, идущие
    /// дожидаются — до `deadline`; не успели — задача снимается вместе с ними. `None` —
    /// граница вышла.
    async fn stop(self, deadline: Instant) -> Option<std::io::Result<()>> {
        let _ = self.stop.send(());
        let abort = self.task.abort_handle();
        match tokio::time::timeout_at(deadline, self.task).await {
            Ok(r) => Some(r.unwrap_or_else(|e| Err(std::io::Error::other(e)))),
            Err(_) => {
                abort.abort();
                None
            }
        }
    }

    /// `stop` с итогом для кода выхода: граница вышла — предупреждение, не отказ.
    async fn stop_logged(self, deadline: Instant, what: &str) -> Result<(), String> {
        match self.stop(deadline).await {
            Some(r) => r.map_err(|e| format!("{what}: {e}")),
            None => {
                log::warn(format_args!("остановка: соединения {what} не закрылись за {HTTP_DRAIN_BOUND:?} — их не ждём"));
                Ok(())
            }
        }
    }
}

/// Остановка серверов, установщика и модулей по причине (сигнал, конец читателя spool).
/// Установщику и модулям — команда сразу обоим и общее окно: идущий хук удаления снимает
/// владелец модуля. Затем закрытие шины: потоки событий (панель, модули) кончаются по ней, и
/// плавная остановка не ждёт их до границы. Дренаж HTTP — одновременно с остановкой модулей и,
/// после них, `core.sock` (П10): всё в одном окне `HTTP_DRAIN_BOUND` от причины; затем — снятие
/// файла `core.sock`. Модуль, не вышедший за `MODULES_DOWN_BOUND`, остановку туннелей и сохранение конфигурации не держит.
async fn halt(bus: &bus::Bus, http: (Server, &str), installer: Installer, modules: Modules, cs: Server, cs_path: &Path) -> Result<(), String> {
    let now = Instant::now();
    let deadline = now + HTTP_DRAIN_BOUND;
    // `Shutdown` владельцам — до закрытия шины (см. `Modules::shutdown`).
    let (installer_down, modules_down) = (installer.shutdown(), modules.shutdown());
    bus.close();
    let modules_then_cs = async {
        let bound = now + MODULES_DOWN_BOUND;
        let (i, m) = tokio::join!(tokio::time::timeout_at(bound, installer_down), tokio::time::timeout_at(bound, modules_down));
        if i.is_err() {
            log::warn(format_args!("остановка: операция над модулем не закончилась за {MODULES_DOWN_BOUND:?} — её не ждём"));
        }
        if m.is_err() {
            log::warn(format_args!("остановка: модули не вышли за {MODULES_DOWN_BOUND:?} — их не ждём"));
        }
        cs.stop_logged(deadline, &format!("core.sock {}", cs_path.display())).await
    };
    let (served, cs) = tokio::join!(http.0.stop_logged(deadline, http.1), modules_then_cs);
    if let Err(e) = std::fs::remove_file(cs_path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log::warn(format_args!("остановка: {}: {e}", cs_path.display()));
    }
    served.and(cs)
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
    /// Установленные модули; в dev-сборке — и из `--module`.
    pub modules: Registry,
    /// Каталог модулей прочитан; `false` — чего нет в реестре, может быть на диске.
    pub modules_read: bool,
    /// Каталог модулей: его убирает старт под замком spool.
    pub modules_dir: PathBuf,
    /// Каталог выпуска (`catalog.json`).
    pub catalog: Catalog,
    /// `awgm-fetch` — рядом с бинарём ядра (П11).
    pub fetch: PathBuf,
    pub paths: Paths,
    /// `--sys-root`: под ним чужие замки групп взаимоисключения.
    pub root: PathBuf,
}

async fn serve(a: ServeArgs<'_>) -> Result<(), String> {
    // Р2: API без авторизации — только loopback; отказ до любых действий.
    let listen: SocketAddr = a.listen.parse().map_err(|e| format!("--listen {}: {e}", a.listen))?;
    if !listen.ip().is_loopback() {
        return Err(format!("--listen {listen}: API без авторизации — только loopback (127.0.0.1, ::1)"));
    }
    let rci_addr = a.rci.map(|v| v.parse::<SocketAddr>().map_err(|e| format!("--rci {v}: {e}"))).transpose()?;
    let root = &a.sys_root;
    let run = under(root, RUN_DIR);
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
    let store = store::load::<CoreData>(a.data_dir.join(CORE_FILE), CORE_SCHEMA, |m| log::warn(m)).map_err(|e| e.to_string())?;
    // До замка spool диск только читается: установку может вести другое ядро.
    let modules_dir = under(root, MODULES_DIR);
    let (found, unread) = match disk::find(&modules_dir) {
        Ok(f) => (f, None),
        Err(e) => (Vec::new(), Some(e)),
    };
    #[cfg(feature = "dev")]
    let found = found.into_iter().chain(flags.into_iter().map(Found::Ok)).collect();
    let modules = Registry::new(found)?;
    let catalog = disk::load_catalog(&under(root, CATALOG_FILE));
    let fetch = std::env::current_exe().map_err(|e| format!("путь бинаря ядра: {e}"))?.with_file_name("awgm-fetch");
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
        modules,
        modules_read: unread.is_none(),
        modules_dir: modules_dir.clone(),
        catalog,
        fetch,
        paths: Paths { run, data: a.data_dir.join("modules") },
        root: root.clone(),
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
    #[cfg(feature = "dev")]
    log::warn(format_args!("сборка dev ({DEV_MARKER}): неподписанные модули разрешены"));
    if unknown_release {
        log::warn(format_args!("версия прошивки не прочитана ({}): nativewg и модуль ядра недоступны", components.display()));
    }
    if let Some(e) = unread {
        log::error(format_args!("каталог модулей {}: {e}; ядро работает без его модулей", modules_dir.display()));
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

/// HTTP, канал NDMS, туннели, `core.sock` и модули до `stop` или до конца читателя хуков.
/// Порядок: HTTP сразу (до готовности — только `/api/health`, R001) → старт канала (`stop` во
/// время старта бросает его: Drop читателя снимает spool) → туннели → `core.sock` → модули →
/// полный API. Остановка — `halt` → остановка туннелей (B23: идущие шаги дожидаются, команд
/// нет) → сохранение несохранённого и снятие spool. Конец читателя — та же остановка, но
/// код ≠ 0: без хуков карта молча устаревает (Р6).
pub(crate) async fn serve_with(
    l: tokio::net::TcpListener,
    cfg: NdmsConfig,
    env: TunnelEnv,
    stop: impl Future<Output = ()> + Send + 'static,
) -> Result<(), String> {
    let addr = l.local_addr().map_err(|e| format!("listen: {e}"))?;
    let what = format!("HTTP {addr}");
    let mut stop = Box::pin(stop);
    let (gated, gate) = http::gated();
    let http = Server::spawn(|rx| async move {
        axum::serve(l, gated)
            .with_graceful_shutdown(async move {
                let _ = rx.await;
            })
            .await
    });
    log::info(format_args!("HTTP: {addr}"));
    // До старта канала (он ждёт NDMS до 75 с): служба вне AWGM стартует вместе с роутером и за
    // это время заняла бы замок.
    let exclusive = Exclusive::new(env.store.clone(), env.bus.clone(), env.root, env.modules.clone());
    exclusive.start().await;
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
            let _ = http.stop_logged(Instant::now() + HTTP_DRAIN_BOUND, &what).await;
            return Err(e);
        }
    };
    // Замок spool взят: `core.json` и каталог модулей больше никто не ведёт. Каталог модулей не
    // прочитан — модуль, которого не видно, может быть установлен: его право не трогаем, мусор
    // не убираем. Уборка — до запуска модулей.
    if env.modules_read {
        exclusive.forget_absent().await;
        let dir = env.modules_dir.clone();
        if let Err(e) = tokio::task::spawn_blocking(move || disk::sweep(&dir)).await {
            log::error(format_args!("уборка каталога модулей: {e}"));
        }
    }
    let bus = env.bus.clone();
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
    let (ndms, store) = (w.ndms.clone(), w.store.clone());
    let tunnels = supervisor::spawn(w, hooks, env.rand, unix_now);
    let reader_end = running.reader_end();
    let cs_path = env.paths.run.join(CORE_SOCK_FILE);
    let mut died = false;
    // `bind` снимает оставшийся файл сокета — только под замком spool (взят в `facade::start`):
    // второе ядро откажет на замке, не тронув сокет работающего.
    let served = match coresock::bind(&env.paths.run) {
        Err(e) => {
            let _ = http.stop_logged(Instant::now() + HTTP_DRAIN_BOUND, &what).await;
            Err(e)
        }
        Ok(cl) => {
            let icfg = install::Cfg { modules: env.modules_dir, ndm, data: env.paths.data.clone(), catalog: Arc::new(env.catalog), fetch: env.fetch, space: disk::free_space };
            let modules = module::spawn(env.modules, env.paths, bus.clone(), tunnels.clone());
            let installer = install::spawn(install::Ctx { cfg: icfg, modules: modules.clone(), exclusive: exclusive.clone(), ndms: ndms.clone(), bus: bus.clone() }, tunnels.wan_ups());
            let r = coresock::router(CoreSock { tunnels: tunnels.clone(), ndms, store, bus: bus.clone(), modules: modules.clone(), exclusive: exclusive.clone() });
            // Подключения модулей до `serve` ждут в очереди `listen`.
            let cs = Server::spawn(|rx| {
                coresock::serve(cl, r, async move {
                    let _ = rx.await;
                })
            });
            gate.open(http::router(App { tunnels: tunnels.clone(), modules: modules.clone(), exclusive, bus: bus.clone(), installer: installer.clone() }));
            log::info("ядро готово");
            tokio::select! {
                () = &mut stop => {}
                () = reader_end => {
                    log::error("хуки ndm: читатель spool остановился — остановка ядра");
                    died = true;
                }
            }
            halt(&bus, (http, &what), installer, modules, cs, &cs_path).await
        }
    };
    tunnels.shutdown().await;
    // Причину (граница или отказ полёта) уже напечатали фасад и координатор сохранения —
    // здесь только итог для кода выхода, без повтора текста.
    let saved = running
        .shutdown()
        .await
        .map_err(|_| "остановка: конфигурация NDMS могла не попасть во флеш (причина — выше)".to_owned());
    let hooks = if died { Err("остановка: читатель spool хуков ndm остановился (причина — выше)".to_owned()) } else { Ok(()) };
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
        modules: Registry::of(Vec::new()),
        modules_read: true,
        modules_dir: dir.join("modules_dir"),
        catalog: disk::empty_catalog(),
        fetch: dir.join("awgm-fetch"),
        paths: Paths { run: dir.join("run"), data: dir.join("modules") },
        root: dir.join("root"),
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

    // Всё P3, надзор модулей и установщик подключены к `serve`: метка — только у `Saver::status`
    // (потребитель — статус сохранения в UI, P4). Мутация: вернуть метку на `coresock::bind` → красный.
    #[test]
    fn p3_no_dead_code_markers_left() {
        let planted = [("x.rs".to_owned(), "#[allow(dead_code)]\nfn f() {}\n#![cfg_attr(not(test), expect(dead_code))]\n".to_owned())];
        assert_eq!(dead_code_markers(&planted), [("x.rs".to_owned(), "fn f() {}".to_owned()), ("x.rs".to_owned(), String::new())]);
        let found = dead_code_markers(&crate::testutil::prod_sources());
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].0 == "ndms/save.rs" && found[0].1.starts_with("pub fn status("), "{found:?}");
    }

    // Без feature `dev` маркер dev-сборки живёт только в элементах под
    // `#[cfg(feature = "dev")]`: в выпуск он не попадает. Мутация: снять cfg у `DEV_MARKER`
    // → красный (и сборка выпуска ломается на `--module`).
    #[cfg(not(feature = "dev"))]
    #[test]
    fn release_sources_have_no_marker_outside_cfg() {
        /// Строки с маркером вне элементов под `#[cfg(feature = "dev")]`: (файл, номер строки).
        /// Элемент — строки за cfg до баланса скобок и конца на `;`, `,` или `}`; строки
        /// следующих атрибутов (`#[…]`) так не кончаются и входят в элемент. Страж по тексту:
        /// скобки внутри строковых литералов он тоже считает.
        fn outside(files: &[(String, String)]) -> Vec<(String, usize)> {
            let mut out = Vec::new();
            for (rel, code) in files {
                let lines: Vec<&str> = code.lines().collect();
                let mut i = 0;
                while i < lines.len() {
                    if lines[i].trim() == "#[cfg(feature = \"dev\")]" {
                        i += 1;
                        let mut depth = 0i32;
                        while i < lines.len() {
                            let l = lines[i];
                            i += 1;
                            for c in l.chars() {
                                match c {
                                    '(' | '[' | '{' => depth += 1,
                                    ')' | ']' | '}' => depth -= 1,
                                    _ => {}
                                }
                            }
                            if depth <= 0 && l.trim_end().ends_with([';', ',', '}']) {
                                break;
                            }
                        }
                        continue;
                    }
                    if lines[i].contains("AWGM-DEV-UNSIGNED-MODULES") {
                        out.push((rel.clone(), i + 1));
                    }
                    i += 1;
                }
            }
            out
        }
        let m = "\"AWGM-DEV-UNSIGNED-MODULES\"";
        let cfg = "#[cfg(feature = \"dev\")]";
        let planted = [(
            "x.rs".to_owned(),
            [
                format!("const A: &str = {m};"),
                cfg.to_owned(),
                format!("const B: &str = {m};"),
                cfg.to_owned(),
                "fn f() {".to_owned(),
                format!("    g({m});"),
                "}".to_owned(),
                cfg.to_owned(),
                "#[inline]".to_owned(),
                format!("fn h() -> &'static str {{ {m} }}"),
                cfg.to_owned(),
                "log(format_args!(".to_owned(),
                format!("    {m},"),
                "));".to_owned(),
                cfg.to_owned(),
                "const L: &[&str] = &[".to_owned(),
                "    \"x\",".to_owned(),
                format!("    {m},"),
                "];".to_owned(),
                format!("const C: &str = {m};"),
            ]
            .join("\n"),
        )];
        assert_eq!(outside(&planted), [("x.rs".to_owned(), 1), ("x.rs".to_owned(), 20)]);
        let src = crate::testutil::prod_sources();
        assert!(src.iter().any(|(_, c)| c.contains("AWGM-DEV-UNSIGNED-MODULES")), "сканер не видит маркер");
        assert_eq!(outside(&src), []);
    }

    /// Каталог модуля для `--module`: манифест с именем `name`, `bin` с правами `mode`.
    #[cfg(feature = "dev")]
    fn dev_dir(t: &Path, dir: &str, name: &str, mode: u32) -> String {
        let d = t.join(dir);
        std::fs::create_dir_all(&d).unwrap();
        let mut m = crate::grant::manifest(&[]);
        m.name = name.parse().unwrap();
        std::fs::write(d.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
        let bin = d.join(&m.bin);
        std::fs::write(&bin, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(mode)).unwrap();
        d.display().to_string()
    }

    // Каждая проверка `--module` отказывает с понятным текстом; сокет — ровно на границе
    // `sun_path`; каталог — канонический. Мутации: без проверки имени, `manifest.name`,
    // `is_file`, бита x; `>` вместо `>=` у длины сокета; без `canonicalize` → красный.
    #[cfg(feature = "dev")]
    #[test]
    fn dev_module_spec_checked() {
        let t = crate::testutil::TmpDir::new("devmod");
        let run = t.join("run");
        let ok = dev_dir(&t, "ok", "hello", 0o755);
        let err = |spec: &str, run: &Path| load_dev_module(spec, run).err().unwrap_or_else(|| panic!("{spec}: принят"));
        let e = err(&ok, &run);
        assert!(e.contains("<имя>=<каталог>"), "{e}");
        let e = err(&format!("Hello={ok}"), &run);
        assert!(e.contains("имя модуля \"Hello\""), "{e}");
        let none = t.join("none");
        let e = err(&format!("hello={}", none.display()), &run);
        assert!(e.contains(&format!("каталог {:?}", none.display().to_string())), "{e}");
        let empty = t.join("empty");
        std::fs::create_dir(&empty).unwrap();
        let e = err(&format!("hello={}", empty.display()), &run);
        assert!(e.contains(&empty.join("manifest.json").display().to_string()), "{e}");
        let e = err(&format!("other={ok}"), &run);
        assert!(e.contains("имя hello, а не other"), "{e}");
        let noexec = dev_dir(&t, "noexec", "hello", 0o644);
        let e = err(&format!("hello={noexec}"), &run);
        assert!(e.contains("не исполняемый"), "{e}");
        let bindir = dev_dir(&t, "bindir", "hello", 0o755);
        let bin = Path::new(&bindir).join("awgm-mod-hello");
        std::fs::remove_file(&bin).unwrap();
        std::fs::create_dir(&bin).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let e = err(&format!("hello={bindir}"), &run);
        assert!(e.contains("не исполняемый"), "{e}");
        // Пустой каталог — не cwd: отказ, а не `./manifest.json` и `bin` из PATH.
        let e = err("hello=", &run);
        assert!(e.contains("каталог \"\""), "{e}");
        let nobin = dev_dir(&t, "nobin", "hello", 0o755);
        let bin = Path::new(&nobin).join("awgm-mod-hello");
        std::fs::remove_file(&bin).unwrap();
        let e = err(&format!("hello={nobin}"), &run);
        assert!(e.contains(&bin.display().to_string()), "{e}");
        // `<run>/mod-hello.sock`: 108 байт — отказ с длиной, 107 — годен.
        let at = |len: usize| t.join("r".repeat(len - t.as_os_str().len() - "/".len() - "/mod-hello.sock".len()));
        let e = err(&format!("hello={ok}"), &at(108));
        assert!(e.contains("108 байт"), "{e}");
        load_dev_module(&format!("hello={ok}"), &at(107)).unwrap();
        let canon = std::fs::canonicalize(&ok).unwrap();
        let i = load_dev_module(&format!("hello={ok}"), &run).unwrap();
        assert_eq!((i.manifest.name.as_str(), &i.dir), ("hello", &canon));
        // Относительный каталог (от cwd теста) становится абсолютным.
        let up = "../".repeat(std::env::current_dir().unwrap().components().count() - 1);
        let rel = format!("{up}{}", canon.strip_prefix("/").unwrap().display());
        assert!(Path::new(&rel).is_relative());
        let i = load_dev_module(&format!("hello={rel}"), &run).unwrap();
        assert_eq!(i.dir, canon);
    }

    // `--module` повторяется: два флага — два модуля по порядку; одно имя дважды — отказ.
    // Мутации: `parse_serve` с одним `--module`; без проверки повтора → красный.
    #[cfg(feature = "dev")]
    #[test]
    fn dev_module_flag_repeats() {
        let t = crate::testutil::TmpDir::new("devmods");
        let run = t.join("run");
        let (a, b) = (format!("hello={}", dev_dir(&t, "a", "hello", 0o755)), format!("other={}", dev_dir(&t, "b", "other", 0o755)));
        let args = parse_serve(&["--listen", "127.0.0.1:0", "--module", &a, "--module", &b]).unwrap();
        let names: Vec<String> = dev_modules(&args.modules, &run).unwrap().iter().map(|i| i.manifest.name.to_string()).collect();
        assert_eq!(names, ["hello", "other"]);
        let args = parse_serve(&["--module", &a, "--listen", "127.0.0.1:0", "--module", &a]).unwrap();
        let e = dev_modules(&args.modules, &run).expect_err("повтор принят");
        assert!(e.contains("hello") && e.contains("дважды"), "{e}");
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

    /// Сервер с одним запросом в полёте, который не кончается.
    async fn hung_core_sock(t: &crate::testutil::TmpDir) -> (Server, PathBuf, tokio::net::UnixStream) {
        use tokio::io::AsyncWriteExt;
        let run = t.join("run");
        let l = coresock::bind(&run).unwrap();
        let (entered, mut in_flight) = tokio::sync::mpsc::unbounded_channel();
        let hang = axum::routing::get(move || async move {
            let _ = entered.send(());
            std::future::pending::<()>().await
        });
        let r = axum::Router::new().route("/x", hang);
        let cs = Server::spawn(|rx| coresock::serve(l, r, async move {
            let _ = rx.await;
        }));
        let path = run.join(CORE_SOCK_FILE);
        let mut c = tokio::net::UnixStream::connect(&path).await.unwrap();
        c.write_all(b"GET /x HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
        // Соединение принято, запрос в обработчике: иначе остановка его не застала бы.
        in_flight.recv().await.unwrap();
        (cs, path, c)
    }

    fn http_server(l: tokio::net::TcpListener, r: axum::Router) -> Server {
        Server::spawn(|rx| async move {
            axum::serve(l, r)
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await
        })
    }

    // Незаконченный запрос core.sock держит остановку не дольше HTTP_DRAIN_BOUND от
    // сигнала, файл сокета снят. Мутация: `core.sock` без границы (`task.await`) → внешний
    // срок, красный; без `remove_file` → файл остался, красный.
    #[tokio::test(start_paused = true)]
    async fn serve_core_sock_stop_bounded() {
        let t = crate::testutil::TmpDir::new("halt-bound");
        let (cs, path, _c) = hung_core_sock(&t).await;
        let http = http_server(tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap(), axum::Router::new());
        let (bus, modules) = (bus::Bus::new("x".into()), Modules::fixed(Vec::new()));
        let t0 = Instant::now();
        let r = tokio::time::timeout(HTTP_DRAIN_BOUND * 2, halt(&bus, (http, "HTTP"), Installer::idle(disk::empty_catalog()), modules, cs, &path)).await.expect("остановка без границы");
        assert_eq!(r, Ok(()));
        assert_eq!(t0.elapsed(), HTTP_DRAIN_BOUND);
        assert!(!path.exists(), "core.sock остался");
    }

    // Процесс модуля пережил SIGKILL: его владелец не кончается, а остановка идёт дальше — по
    // границе и с предупреждением — только о модулях: соединений у `core.sock` нет. Мутации:
    // ждать модули без `timeout_at` → внешний срок; ждать их всё окно → ложное предупреждение о
    // `core.sock` — красный.
    #[tokio::test(start_paused = true)]
    async fn serve_halt_does_not_wait_stuck_module() {
        let t = crate::testutil::TmpDir::new("halt-stuck");
        let run = t.join("run");
        let cl = coresock::bind(&run).unwrap();
        let path = run.join(CORE_SOCK_FILE);
        let cs = Server::spawn(|rx| coresock::serve(cl, axum::Router::new(), async move {
            let _ = rx.await;
        }));
        let http = http_server(tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap(), axum::Router::new());
        log::take_lines();
        let t0 = Instant::now();
        let b = bus::Bus::new("x".into());
        let halted = halt(&b, (http, "HTTP"), Installer::idle(disk::empty_catalog()), Modules::stuck(), cs, &path);
        assert!(tokio::time::timeout(HTTP_DRAIN_BOUND * 2, halted).await.expect("остановка ждёт модуль").is_ok());
        assert_eq!(t0.elapsed(), MODULES_DOWN_BOUND);
        let warns: Vec<String> = log::take_lines().into_iter().filter(|l| l.starts_with("W ")).collect();
        assert!(matches!(&warns[..], [w] if w.contains("модули не вышли")), "{warns:?}");
        assert!(!path.exists(), "core.sock остался");
    }

    // HTTP занял всё окно, у `core.sock` соединений нет: предупреждение — только об HTTP.
    // Мутация: останавливать `core.sock` после дренажа HTTP → и о `core.sock`, красный.
    #[tokio::test(start_paused = true)]
    async fn serve_halt_hung_http_does_not_blame_core_sock() {
        let t = crate::testutil::TmpDir::new("halt-http");
        let run = t.join("run");
        let cl = coresock::bind(&run).unwrap();
        let cs = Server::spawn(|rx| coresock::serve(cl, axum::Router::new(), async move {
            let _ = rx.await;
        }));
        let http = Server::spawn(|_| std::future::pending());
        log::take_lines();
        let b = bus::Bus::new("x".into());
        assert_eq!(halt(&b, (http, "HTTP"), Installer::idle(disk::empty_catalog()), Modules::fixed(Vec::new()), cs, &run.join(CORE_SOCK_FILE)).await, Ok(()));
        let warns: Vec<String> = log::take_lines().into_iter().filter(|l| l.starts_with("W ")).collect();
        assert!(matches!(&warns[..], [w] if w.contains("соединения HTTP")), "{warns:?}");
    }

    // Потоки событий (панель и модуль) кончаются по закрытию шины, а не по границе. Мутация:
    // без `bus.close()` в `halt` → остановка ждёт HTTP_DRAIN_BOUND, красный.
    #[tokio::test(start_paused = true)]
    async fn serve_halt_closes_event_streams() {
        use http_body_util::BodyExt;
        let t = crate::testutil::TmpDir::new("halt-sse");
        let bus = bus::Bus::new("x".into());
        let panel = bus.subscribe(bus::SubKind::Panel).unwrap();
        let module = bus.subscribe(bus::SubKind::Module).unwrap();
        // Поток каждого — до конца подписки, как SSE `/api/events` и `/events` на core.sock.
        let sse = |s: bus::Sub| {
            struct Frames(bus::Sub);
            impl futures_core::Stream for Frames {
                type Item = Result<axum::response::sse::Event, std::convert::Infallible>;
                fn poll_next(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<Self::Item>> {
                    std::pin::Pin::new(&mut self.0).poll_next(cx).map(|e| e.map(|_| Ok(axum::response::sse::Event::default().data("x"))))
                }
            }
            let s = Arc::new(std::sync::Mutex::new(Some(s)));
            axum::Router::new().route("/e", axum::routing::get(move || {
                let f = Frames(s.lock().unwrap().take().unwrap());
                async move { axum::response::sse::Sse::new(f) }
            }))
        };
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let http = http_server(l, sse(panel));
        let run = t.join("run");
        let cl = coresock::bind(&run).unwrap();
        let path = run.join(CORE_SOCK_FILE);
        let cs = Server::spawn(|rx| coresock::serve(cl, sse(module), async move {
            let _ = rx.await;
        }));
        // Оба потока открыты: заголовки ответа получены.
        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (mut tx1, c1) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(tcp)).await.unwrap();
        tokio::spawn(c1);
        let unix = tokio::net::UnixStream::connect(&path).await.unwrap();
        let (mut tx2, c2) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(unix)).await.unwrap();
        tokio::spawn(c2);
        let req = || axum::http::Request::builder().uri("/e").header("host", "x").body(http_body_util::Empty::<axum::body::Bytes>::new()).unwrap();
        let r1 = tx1.send_request(req()).await.unwrap();
        let r2 = tx2.send_request(req()).await.unwrap();
        assert_eq!((r1.status().as_u16(), r2.status().as_u16()), (200, 200));
        let t0 = Instant::now();
        let r = tokio::time::timeout(HTTP_DRAIN_BOUND * 2, halt(&bus, (http, "HTTP"), Installer::idle(disk::empty_catalog()), Modules::fixed(Vec::new()), cs, &path)).await.unwrap();
        assert_eq!(r, Ok(()));
        assert!(t0.elapsed() < HTTP_DRAIN_BOUND, "{:?}", t0.elapsed());
        // Тела кончились штатно (конец потока), а не обрывом.
        r1.into_body().collect().await.unwrap();
        r2.into_body().collect().await.unwrap();
    }

    // Границы `Server::stop`: зависший сервер снимается ровно по сроку; успевший — его итог.
    #[tokio::test(start_paused = true)]
    async fn server_stop_bounded_or_result() {
        let hung = Server::spawn(|_rx| std::future::pending());
        let t0 = Instant::now();
        assert!(hung.stop(t0 + HTTP_DRAIN_BOUND).await.is_none());
        assert_eq!(t0.elapsed(), HTTP_DRAIN_BOUND);
        let quick = Server::spawn(|rx| async move {
            let _ = rx.await;
            tokio::time::sleep(HTTP_DRAIN_BOUND / 2).await;
            Err(std::io::Error::other("x"))
        });
        let t0 = Instant::now();
        let r = quick.stop(t0 + HTTP_DRAIN_BOUND).await.unwrap();
        assert_eq!(r.unwrap_err().to_string(), "x");
        assert_eq!(t0.elapsed(), HTTP_DRAIN_BOUND / 2);
    }
}
