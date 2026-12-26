mod apiclient;
mod auth;
mod bus;
mod cli;
mod coresock;
mod data;
mod grant;
mod guard;
mod http;
mod ingress;
mod log;
mod module;
mod ndms;
mod sys;
#[cfg(test)]
mod testutil;
mod tunnel;
mod ui;

use auth::access::Access;
use auth::limit::Peer;
use auth::shadow::ShadowFiles;
use awgm_store as store;
use std::collections::BTreeSet;
use std::io::{ErrorKind, Read};
use std::net::{SocketAddr, SocketAddrV4};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use awgm_proto::catalog::Catalog;
use awgm_proto::{CORE_SOCK_FILE, RUN_DIR, SPOOL_DIR};
use cli::{CLI_TOKEN_DESCRIPTION, USAGE};
use coresock::CoreSock;
use data::{CORE_SCHEMA, CoreData};
use http::App;
use module::disk::{self, CATALOG_FILE, MODULES_DIR};
use module::exclusive::Exclusive;
use module::install::{self, Installer};
use ingress::Ingress;
use module::ports::Ports;
use module::publications::Publications;
#[cfg(feature = "dev")]
use module::{Found, Installed, Source};
use module::{Boot, Modules, Paths, Registry};
use ndms::bus::BUS_SOCKET;
use ndms::Firmware;
use ndms::facade::{self, NdmsConfig};
use ndms::firmware::{self, COMPONENTS_XML, Release};
use ndms::hooks::{self, NDM_DIR, SpoolLock};
use ndms::token::{self, SysNdmc, TOKEN_DESCRIPTION};
use ndms::transport::RciConfig;
use ndms::write::escape;
use store::StoreHandle;
use sys::exec::{EXEC_TIMEOUT, SysRunner};
use sys::nginx::Nginx;
use sys::kmod::Kmod;
use sys::wgnl::Netlink;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tunnel::checks::Checks;
use tunnel::probe::NetProbe;
use tunnel::route::SysResolve;
use tunnel::supervisor;
use tunnel::world::World;

/// Версия выпуска — одна на ядро и модули (`awgm-proto`).
pub(crate) use awgm_proto::VERSION;

/// Каталог данных по умолчанию — общий с Go 2.x (global-constraints): на стенде — `--data-dir`.
const DATA_DIR: &str = "/opt/etc/awg-manager";
const CORE_FILE: &str = "core.json";
/// Сессии и отказы роутера — в каталоге сокетов, на tmpfs: перезапуск ядра переживают, флеш не трогают.
const AUTH_FILE: &str = "auth.json";
/// Базы учёток Entware.
const SHADOW: &str = "/opt/etc/shadow";
const PASSWD: &str = "/opt/etc/passwd";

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

struct CleanupArgs {
    data_dir: PathBuf,
    rci: Option<SocketAddr>,
    sys_root: PathBuf,
}

/// Флаги `cleanup` — те же, что у `serve`, кроме `--listen` и `--module`.
fn parse_cleanup(args: &[&str]) -> Option<CleanupArgs> {
    let (mut data_dir, mut rci, mut sys_root) = (None, None, None);
    let mut it = args.iter();
    while let Some(&flag) = it.next() {
        let v = *it.next()?;
        match flag {
            "--data-dir" if data_dir.is_none() => data_dir = Some(v),
            "--rci" if rci.is_none() => rci = Some(v.parse().ok()?),
            "--sys-root" if sys_root.is_none() => sys_root = Some(v),
            _ => return None,
        }
    }
    Some(CleanupArgs { data_dir: data_dir.unwrap_or(DATA_DIR).into(), rci, sys_root: sys_root.unwrap_or("/").into() })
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
    Ok(Installed { manifest: Arc::new(manifest), dir, source: Source::Flag, bare: false })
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
            Some(a) => return core(serve(a)),
            None => Err(USAGE.to_owned()),
        },
        ["cleanup", rest @ ..] => match parse_cleanup(rest) {
            Some(a) => return core(cleanup(a)),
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

/// Срок дренажа HTTP после сигнала: зависшее соединение не должно съесть время сохранения
/// (потоки событий кончаются раньше — по закрытию шины). Остановка целиком:
/// HTTP_DRAIN_BOUND 10 с + TUNNELS_STOP_BOUND 15 с + SHUTDOWN_FLUSH_BOUND 60 с = 85 с <
/// STOP_WAIT 90 с init-скрипта (Go 2.x, entware/files/etc/init.d/S99awg-manager), после
/// которого SIGKILL: сохранение успевает закончиться или упасть по своей границе. Сигнал во
/// время старта канала (первый список ждёт до 45 + 30 с) старт бросает сразу — время старта
/// в эту сумму не входит. П10: остановка модулей идёт одновременно с дренажем и в том же окне:
/// через `STOP_BOUND` 5 с — SIGKILL, не вышедших и после него (процесс завис в ядре ОС) не ждём
/// дольше `MODULES_DOWN_BOUND`. Сервер `core.sock` останавливается после них — тоже в окне от
/// сигнала: сумма не растёт. Не растёт она и от входов паролем роутера: `Access::settle` закрывает их по
/// сигналу и ждёт начатые не дольше 2 × `ROUTER_BOUND` = 20 с от него, рядом с остальным.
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
        stop_core_sock(cs, cs_path, deadline).await
    };
    let (served, cs) = tokio::join!(http.0.stop_logged(deadline, http.1), modules_then_cs);
    served.and(cs)
}

/// Остановка сервера `core.sock` и снятие файла сокета.
async fn stop_core_sock(cs: Server, path: &Path, deadline: Instant) -> Result<(), String> {
    let r = cs.stop_logged(deadline, &format!("core.sock {}", path.display())).await;
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != ErrorKind::NotFound
    {
        log::warn(format_args!("остановка: {}: {e}", path.display()));
    }
    r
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
    pub paths: Paths,
    /// `--sys-root`: под ним чужие замки групп взаимоисключения.
    pub root: PathBuf,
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

async fn serve(a: ServeArgs<'_>) -> Result<(), String> {
    // Отказ — до любых действий.
    let listen: SocketAddrV4 = a.listen.parse().map_err(|_| format!("--listen {}: нужен IPv4-адрес с портом", a.listen))?;
    let rci_addr = a.rci.map(|v| v.parse::<SocketAddr>().map_err(|e| format!("--rci {v}: {e}"))).transpose()?;
    let root = &a.sys_root;
    let run = under(root, RUN_DIR);
    let lock = lock_core(root)?;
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
        kmod: Kmod::new(a.data_dir.join("modules"), under(root, "/sys/module"), release.as_ref().map(|r| r.model.clone())),
        release,
        rand: Box::new(rand),
        bus: bus::Bus::new(instance_id),
        modules,
        modules_read: unread.is_none(),
        modules_dir: modules_dir.clone(),
        catalog,
        paths: Paths { run, data: a.data_dir.join("modules"), fetch },
        root: root.clone(),
    };
    let cfg = ndms_config(root, rci_addr, fw, lock);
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

/// Секунды с загрузки роутера вместе со сном; перевод часов их не двигает.
fn boot_secs() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `t` — наша живая timespec, больше вызов ничего не пишет.
    let r = unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut t) };
    assert_eq!(r, 0, "CLOCK_BOOTTIME есть в каждом Linux с 2.6.39");
    t.tv_sec as u64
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
    // Отпускается последним.
    let _lock = cfg.spool.clone();
    let addr = l.local_addr().map_err(|e| format!("listen: {e}"))?;
    let what = format!("HTTP {addr}");
    let mut stop = Box::pin(stop);
    let (gated, gate) = http::gated(ui::Ui::new(&env.root));
    let closing = gate.clone();
    let http = Server::spawn(|rx| async move {
        axum::serve(module::proxy::Clients(l), gated.into_make_service_with_connect_info::<Peer>())
            .with_graceful_shutdown(async move {
                let _ = rx.await;
                closing.close();
            })
            .await
    });
    log::info(format_args!("HTTP: {addr}"));
    let files = ShadowFiles { shadow: under(&env.root, SHADOW), passwd: under(&env.root, PASSWD) };
    // До старта канала (он ждёт NDMS до 75 с): служба вне AWGM стартует вместе с роутером и за
    // это время заняла бы замок.
    let exclusive = Exclusive::new(env.store.clone(), env.bus.clone(), env.root.clone(), env.modules.clone());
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
    // Каталог модулей не прочитан — модуль, которого не видно, может быть установлен: его право не
    // трогаем, мусор не убираем. Уборка — до запуска модулей.
    if env.modules_read {
        exclusive.forget_absent().await;
        let dir = env.modules_dir.clone();
        if let Err(e) = tokio::task::spawn_blocking(move || disk::sweep(&dir)).await {
            log::error(format_args!("уборка каталога модулей: {e}"));
        }
    }
    let system = Arc::new(http::System { release: env.release.clone(), root: env.root.clone(), started: unix_now() });
    let bus = env.bus.clone();
    let w = World {
        ndms: running.ndms.clone(),
        store: env.store,
        run: Arc::new(SysRunner { timeout: EXEC_TIMEOUT }),
        dns: Arc::new(SysResolve),
        probe: Arc::new(NetProbe::new(Arc::new(SysResolve))),
        checks: Checks::default(),
        wg: Arc::new(Netlink),
        kmod: Arc::new(env.kmod),
        sysfs,
        proc: env.proc,
        release: env.release,
        bus: env.bus,
    };
    // Задача кончается вместе с хранилищем: держит только приёмник снимков.
    tunnel::events::spawn(w.store.subscribe(), w.bus.clone());
    let (ndms, store, proc) = (w.ndms.clone(), w.store.clone(), w.proc.clone());
    let access = Access::open(env.paths.run.join(AUTH_FILE), files, ndms.clone(), store.clone(), bus.clone(), boot_secs);
    let tunnels = supervisor::spawn(w, hooks, env.rand, unix_now);
    let reader_end = running.reader_end();
    let cs_path = env.paths.run.join(CORE_SOCK_FILE);
    let mut died = false;
    // `bind` снимает оставшийся файл сокета — только под замком: второе ядро откажет
    // на нём, не тронув сокет работающего.
    let (served, settled) = match coresock::bind(&env.paths.run) {
        Err(e) => {
            let _ = http.stop_logged(Instant::now() + HTTP_DRAIN_BOUND, &what).await;
            (Err(e), access.settle())
        }
        Ok(cl) => {
            let icfg = install::Cfg { modules: env.modules_dir, ndm, data: env.paths.data.clone(), catalog: Arc::new(env.catalog), fetch: env.paths.fetch.clone(), space: disk::free_space };
            let run = env.paths.run.clone();
            let modules = module::spawn(env.modules, env.paths, bus.clone(), Some(tunnels.clone()), Boot::Run);
            let ports = Ports::new(store.clone(), bus.clone(), ndms.clone(), modules.clone(), proc.clone(), tunnels.wans());
            let ports_task = ports.start(env.modules_read);
            let ingress = Ingress::new(ingress::ADDR, ingress::MAX_CONNS, modules.clone());
            let nginx = Nginx::new(env.root, run, Arc::new(SysRunner { timeout: EXEC_TIMEOUT }));
            let publications = Publications::new(store.clone(), bus.clone(), ndms.clone(), modules.clone(), proc, ingress.clone(), nginx);
            let publications_task = publications.start(env.modules_read);
            let installer = install::spawn(install::Ctx { cfg: icfg, modules: modules.clone(), exclusive: exclusive.clone(), ports: ports.clone(), publications: publications.clone(), ndms: ndms.clone(), bus: bus.clone() }, tunnels.wan_ups());
            let r = coresock::router(CoreSock { tunnels: Some(tunnels.clone()), ndms, store, bus: bus.clone(), modules: modules.clone(), exclusive: exclusive.clone(), ports: ports.clone(), publications: publications.clone() });
            // Подключения модулей до `serve` ждут в очереди `listen`.
            let cs = Server::spawn(|rx| {
                coresock::serve(cl, r, async move {
                    let _ = rx.await;
                })
            });
            let app = App { system, tunnels: tunnels.clone(), modules: modules.clone(), exclusive, ports, publications, bus: bus.clone(), installer: installer.clone(), access: access.clone() };
            gate.open(http::router(app), access.auth.clone(), modules.clone());
            log::info("ядро готово");
            tokio::select! {
                () = &mut stop => {}
                () = reader_end => {
                    log::error("хуки ndm: читатель spool остановился — остановка ядра");
                    died = true;
                }
            }
            let settled = access.settle();
            let served = halt(&bus, (http, &what), installer, modules, cs, &cs_path).await;
            ports_task.abort();
            publications_task.abort();
            ingress.shutdown();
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

/// Удаление пакета (B26, Q4): модули — их хуками, метками и файлами, затем каталог модулей, скрипты
/// хуков ядра, его токены и файл входа. Настройки остаются. Туннели и модули не запускаются. Прерванное
/// доделывает повторный запуск.
async fn cleanup(a: CleanupArgs) -> Result<(), String> {
    let lock = lock_core(&a.sys_root)?;
    let components = under(&a.sys_root, COMPONENTS_XML);
    let fw = firmware::read(&components);
    if fw.is_none() {
        log::warn(format_args!("версия прошивки не прочитана ({}): токены ядра в роутере не сняты", components.display()));
    }
    cleanup_with(&a.data_dir, &a.sys_root, ndms_config(&a.sys_root, a.rci, fw, lock)).await
}

/// Отказ одного шага остальные не держит: другого случая снять остаток может не быть. `Err` — шаг
/// не вышел; отказы модулей и NDMS — только в журнале (П14).
async fn cleanup_with(data_dir: &Path, root: &Path, cfg: NdmsConfig) -> Result<(), String> {
    // До конца, а не до остановки канала: ядро, стартовавшее раньше, осталось бы без скриптов хуков
    // и токена.
    let _lock = cfg.spool.clone();
    let store = load_core(data_dir)?;
    let dir = under(root, MODULES_DIR);
    let mut failed = Vec::new();
    let (found, read) = match disk::find(&dir) {
        Ok(f) => (f, true),
        Err(e) => {
            failed.push(format!("каталог модулей {}: {e}", dir.display()));
            (Vec::new(), false)
        }
    };
    let reg = Registry::new(found)?;
    let bus = bus::Bus::new("cleanup".to_owned());
    let exclusive = Exclusive::new(store.clone(), bus.clone(), root.to_owned(), reg.clone());
    let (ndm, ndmc, fw) = (cfg.ndm_dir.clone(), cfg.rci.ndmc.clone(), cfg.rci.firmware);
    // Без хуков: события здесь никто не ждёт, а отказ spool или скриптов отменил бы удаление.
    let ndms = facade::connect(cfg);
    let paths = Paths { run: under(root, RUN_DIR), data: data_dir.join("modules"), fetch: fetch_bin()? };
    let run = paths.run.clone();
    let (cs_path, data) = (paths.run.join(CORE_SOCK_FILE), paths.data.clone());
    let auth_file = paths.run.join(AUTH_FILE);
    failed.extend(auth::session::remove(&auth_file).err().map(|e| format!("{}: {e}", auth_file.display())));
    let listener = coresock::bind(&paths.run);
    let modules = module::spawn(reg, paths, bus.clone(), None, Boot::Held);
    // Закрыть порт можно и без WAN, а открывать здесь некому.
    let ports = Ports::new(store.clone(), bus.clone(), ndms.clone(), modules.clone(), under(root, "/proc"), tokio::sync::watch::channel(tunnel::wan::Wans::default()).1);
    // Без `start`: здесь только снимают, вход не занимается.
    let ingress = Ingress::new(ingress::ADDR, ingress::MAX_CONNS, modules.clone());
    let nginx = Nginx::new(root.to_owned(), run, Arc::new(SysRunner { timeout: EXEC_TIMEOUT }));
    let publications = Publications::new(store.clone(), bus.clone(), ndms.clone(), modules.clone(), under(root, "/proc"), ingress, nginx);
    let cs = match listener {
        Ok(cl) => {
            let r = coresock::router(CoreSock { tunnels: None, ndms: ndms.clone(), store, bus: bus.clone(), modules: modules.clone(), exclusive: exclusive.clone(), ports: ports.clone(), publications: publications.clone() });
            Some(Server::spawn(|rx| coresock::serve(cl, r, async move {
                let _ = rx.await;
            })))
        }
        // Хук, которому ядро нужно, откажет сам.
        Err(e) => {
            failed.push(e);
            None
        }
    };
    // Каталог выпуска и помощник — для установки: её здесь нет.
    let icfg = install::Cfg { modules: dir.clone(), ndm: ndm.clone(), data, catalog: Arc::new(disk::empty_catalog()), fetch: PathBuf::new(), space: disk::free_space };
    let ctx = install::Ctx { cfg: icfg, modules, exclusive: exclusive.clone(), ports, publications, ndms: ndms.clone(), bus };
    let refused: BTreeSet<_> = install::remove_all(&ctx).await.into_iter().map(|(n, _)| n).collect();
    if let Some(cs) = cs {
        failed.extend(stop_core_sock(cs, &cs_path, Instant::now() + HTTP_DRAIN_BOUND).await.err());
    }
    // Под маску файлов попадают и скрипты панели 2.x (`51-awgm-tunnel-fw.sh`): рядом с 3.0 они лишние.
    failed.extend(install::unmark_all(&ctx).await.err().map(|e| format!("хуки модулей: {}", e.message)));
    if read {
        let left = tokio::task::spawn_blocking(move || disk::remove_modules(&dir)).await.unwrap_or_else(|e| vec![e.into()]);
        if left.is_empty() {
            // Модулей больше нет — права тоже. После каталога: на полном `/opt` место для записи
            // `core.json` освобождает он.
            failed.extend(exclusive.forget_all().await.into_iter().map(|(n, e)| format!("право модуля {n}: {}", e.text())));
        }
        failed.extend(left.into_iter().map(|e| format!("каталог модулей {e}")));
        for n in refused.iter().filter(|n| ctx.cfg.modules.join(n.as_str()).symlink_metadata().is_err_and(|e| e.kind() == ErrorKind::NotFound)) {
            log::info(format_args!("модуль {n}: файлы удалены, несмотря на отказ"));
        }
    }
    // Снятое прежним `cleanup`, который прервали до сохранения, иначе вернулось бы с перезагрузкой.
    ndms.saver().request();
    if ndms.close().await.is_err() {
        failed.push("конфигурация NDMS могла не попасть во флеш (причина — выше)".to_owned());
    }
    failed.extend(blocking(move || hooks::remove(&ndm)).await.err().map(|e| format!("скрипты хуков ndm: {e}")));
    // Последними: с токеном идёт и сохранение.
    if let Some(ndmc) = ndmc.filter(|_| fw.is_some_and(|f| f.supports_token())) {
        for desc in [TOKEN_DESCRIPTION, CLI_TOKEN_DESCRIPTION] {
            failed.extend(token::revoke_all(&*ndmc, desc).await);
        }
    }
    if failed.is_empty() { Ok(()) } else { Err(escape(&failed.join("; "))) }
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
        kmod: Kmod::new(dir.join("modules"), dir.join("sys_module"), None),
        release: None,
        rand: Box::new(std::fs::File::open("/dev/urandom").unwrap()),
        bus: bus::Bus::new("test".into()),
        modules: Registry::of(Vec::new()),
        modules_read: true,
        modules_dir: dir.join("modules_dir"),
        catalog: disk::empty_catalog(),
        paths: Paths { run: dir.join("run"), data: dir.join("modules"), fetch: dir.join("awgm-fetch") },
        root: dir.join("root"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_devkit::{FakeNdms, KN1810, Reply, TmpDir};
    use serde_json::json;
    use std::sync::Mutex;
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

    // Всё P3, надзор модулей и установщик подключены к `serve`: метки — у `Saver::status`
    // (потребитель — статус сохранения в UI, P4), у `grant::Ports` и части `module::ports` (ручки портов).
    // Мутация: вернуть метку на `coresock::bind` → красный.
    #[test]
    fn p3_no_dead_code_markers_left() {
        let planted = [("x.rs".to_owned(), "#[allow(dead_code)]\nfn f() {}\n#![cfg_attr(not(test), expect(dead_code))]\n".to_owned())];
        assert_eq!(dead_code_markers(&planted), [("x.rs".to_owned(), "fn f() {}".to_owned()), ("x.rs".to_owned(), String::new())]);
        let mut found = dead_code_markers(&crate::testutil::prod_sources());
        found.sort();
        let want = [("ndms/save.rs", "pub fn status(")];
        assert_eq!(found.len(), want.len(), "{found:?}");
        assert!(found.iter().zip(want).all(|(f, w)| f.0 == w.0 && f.1.starts_with(w.1)), "{found:?}");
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
        assert!(e.contains("имя компонента \"Hello\""), "{e}");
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

    /// Ядро, которому роутер на `router` проверяет пароль: задача, остановка, клиент с отправленным входом.
    async fn serve_login(t: &TmpDir, router: u16) -> (JoinHandle<Result<(), String>>, oneshot::Sender<()>, tokio::net::TcpStream) {
        use tokio::io::AsyncWriteExt;
        let f = FakeNdms::start(KN1810).await;
        f.set_iface("Bridge0", json!({"address": "127.0.0.1"}));
        f.get_rule("/rci/show/rc/ip/http", Reply::Raw(json!({"port": router}).to_string().leak()));
        let root = t.join("root");
        std::fs::create_dir_all(root.join("sys/class/net")).unwrap();
        let cfg = ndms_config(&root, Some(f.addr()), None, Arc::new(SpoolLock::take(t.join("spool")).unwrap()));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let env = test_env(t);
        let core = tokio::spawn(async move {
            // Фейк живёт, пока живо ядро.
            let _f = f;
            serve_with(l, cfg, env, async move {
                let _ = stopped.await;
            })
            .await
        });
        // Часы стоят, пока есть работа: старт канала на фейке в этот срок кончается.
        tokio::time::sleep(Duration::from_secs(5)).await;
        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        let body = r#"{"login":"admin","password":"x","method":"router"}"#;
        let req = format!("POST /api/auth/login HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        client.write_all(req.as_bytes()).await.unwrap();
        (core, stop, client)
    }

    // Вход в настоящем сервере: адрес клиента до ручки доходит, а остановка дожидается ответа роутера на уже
    // отправленный пароль и записывает отказ. Мутации: сервер без `ConnectInfo`; без `settle` → красный.
    #[tokio::test(start_paused = true)]
    async fn serve_stop_waits_for_router_answer() {
        use crate::auth::access::tests::{refused, slow_router};
        use tokio::io::AsyncReadExt;
        let t = TmpDir::new("serve-login");
        let (router, mut asked) = slow_router().await;
        let (mut core, stop, mut client) = serve_login(&t, router).await;
        let mut out = String::new();
        let reply = tokio::select! {
            r = asked.recv() => r.unwrap(),
            _ = client.read_to_string(&mut out) => panic!("{out}"),
        };
        drop(client);
        stop.send(()).unwrap();
        // Меньше срока запроса к роутеру; всё остальное уже остановлено.
        assert!(tokio::time::timeout(Duration::from_secs(9), &mut core).await.is_err(), "ответа роутера не дождались");
        assert!(!t.join("spool").exists());
        reply.send(refused()).unwrap();
        tokio::time::timeout(Duration::from_secs(60), core).await.expect("остановка зависла").unwrap().unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(t.join("run").join(AUTH_FILE)).unwrap()).unwrap();
        assert_eq!(saved["routerFailures"][0]["proxy"], true, "{saved}");
        assert!(saved["routerFailures"][0]["at"].as_u64().is_some_and(|at| at.abs_diff(ndms::save::read_uptime().unwrap() as u64) < 60), "{saved}");
    }

    // Пароль роутеру ещё не отправлен: вход прекращается по сигналу и дренаж HTTP не держит. Мутация: `settle`
    // после `halt` → остановка ждёт срока запроса, красный.
    #[tokio::test(start_paused = true)]
    async fn serve_stop_drops_login_before_proof() {
        use tokio::io::AsyncReadExt;
        let t = TmpDir::new("serve-login-early");
        // Соединения принимает ядро ОС, отвечать некому.
        let mute = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (core, stop, mut client) = serve_login(&t, mute.local_addr().unwrap().port()).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        let begun = Instant::now();
        stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(60), core).await.expect("остановка зависла").unwrap().unwrap();
        assert!(begun.elapsed() < Duration::from_secs(1), "{:?}", begun.elapsed());
        let mut out = String::new();
        client.read_to_string(&mut out).await.unwrap();
        assert!(out.starts_with("HTTP/1.1 503") && out.contains(r#""code":"unavailable""#), "{out}");
        let lines = log::take_lines();
        assert!(!lines.iter().any(|l| l.starts_with("E ")), "{lines:?}");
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

    // Остановка, пока канал ждёт первый список: ждущий `/api/events` держит соединение, но не остановку, и
    // получает поток, а не отказ. Мутации: без `close` в остановке сервера → `HTTP_DRAIN_BOUND` и обрыв; 503
    // вместо пустого потока → красный.
    #[tokio::test(start_paused = true)]
    async fn serve_stop_releases_held_events() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let t = TmpDir::new("serve-held");
        let root = t.join("root");
        std::fs::create_dir_all(root.join("sys/class/net")).unwrap();
        // Соединения принимает ядро ОС, отвечать некому.
        let mute = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg = ndms_config(&root, Some(mute.local_addr().unwrap()), None, Arc::new(SpoolLock::take(t.join("spool")).unwrap()));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let core = tokio::spawn(serve_with(l, cfg, test_env(&t), async move {
            let _ = stopped.await;
        }));
        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        client.write_all(format!("GET /api/events HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut out = String::new();
        // Часы стоят, пока есть работа: за этот срок запрос дошёл бы и до ответа.
        assert!(tokio::time::timeout(Duration::from_secs(5), client.read_to_string(&mut out)).await.is_err(), "{out}");
        let begun = Instant::now();
        stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(60), core).await.expect("остановка зависла").unwrap().unwrap();
        assert!(begun.elapsed() < Duration::from_secs(1), "{:?}", begun.elapsed());
        client.read_to_string(&mut out).await.unwrap();
        assert!(out.starts_with("HTTP/1.1 200") && out.contains("retry: 2000\n\n"), "{out}");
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

    fn put(p: PathBuf, text: &str) -> PathBuf {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }

    /// Токены роутера: id и описание. Рядом с каждой командой — сколько сохранений принял фейк RCI и
    /// занят ли замок ядра.
    struct Tokens {
        list: Mutex<Vec<(u32, &'static str)>>,
        cmds: Mutex<Vec<(String, usize, bool)>>,
        /// Этот токен роутер не снимает.
        stuck: Mutex<Option<u32>>,
        f: Arc<FakeNdms>,
        spool: PathBuf,
    }

    impl ndms::Ndmc for Tokens {
        fn run<'a>(&'a self, cmd: &'a str) -> std::pin::Pin<Box<dyn Future<Output = Result<String, ndms::NdmcError>> + Send + 'a>> {
            let locked = SpoolLock::take(self.spool.clone()).is_err();
            self.cmds.lock().unwrap().push((cmd.to_owned(), saves(&self.f).len(), locked));
            let mut l = self.list.lock().unwrap();
            let out = if cmd == "show authentication token" {
                l.iter().map(|(id, d)| format!("token:\n  id: {id}\n  user-data: {d}\n")).collect()
            } else if cmd == "authentication token generate awgm-core" {
                l.push((9, "awgm-core"));
                format!("id: 9\nvalue: \n   {}\n", "A".repeat(56))
            } else {
                let id: u32 = cmd.strip_prefix("authentication token delete ").expect(cmd).parse().unwrap();
                if *self.stuck.lock().unwrap() == Some(id) {
                    return Box::pin(std::future::ready(Err(ndms::NdmcError::Timeout { cmd: cmd.to_owned() })));
                }
                l.retain(|t| t.0 != id);
                String::new()
            };
            Box::pin(std::future::ready(Ok(out)))
        }
    }

    fn saves(f: &FakeNdms) -> Vec<Instant> {
        f.requests().iter().filter(|r| r.body.to_string().contains("\"save\"")).map(|r| r.at).collect()
    }

    /// Фейк RCI и канал NDMS к нему: срок запроса — вне игры.
    async fn cleanup_env() -> (TmpDir, Arc<FakeNdms>, Arc<Tokens>, NdmsConfig) {
        let t = TmpDir::new("cleanup");
        std::fs::create_dir(t.join("data")).unwrap();
        let f = Arc::new(FakeNdms::start(KN1810).await);
        let spool = under(&t.join("root"), SPOOL_DIR);
        let tokens = Arc::new(Tokens {
            list: Mutex::new(vec![(1, "awgm-core"), (2, "xkeen"), (3, "awgm-core-cli"), (4, "awg-manager"), (5, "awgm-core-cli")]),
            cmds: Mutex::default(),
            stuck: Mutex::default(),
            f: f.clone(),
            spool: spool.clone(),
        });
        let lock = Arc::new(SpoolLock::take(spool).unwrap());
        let mut cfg = ndms_config(&t.join("root"), Some(f.addr()), Some(Firmware { major: 5, minor: 2 }), lock);
        cfg.rci.ndmc = Some(tokens.clone());
        cfg.rci.timeout = Duration::from_secs(1 << 20);
        cfg.rci.queue_timeout = cfg.rci.timeout;
        (t, f, tokens, cfg)
    }

    // NDMS отвечает медленно, а на сохранение молчит: у сохранения своя граница, а не остаток общей.
    // Мутации: ждать сохранение без границы → тест висит до `timeout`; общий срок с `remove_all` →
    // граница короче; не считать отказ сохранения → `Ok` — красный.
    #[tokio::test(start_paused = true)]
    async fn cleanup_final_save_own_bound() {
        let (t, f, tokens, cfg) = cleanup_env().await;
        // Повреждённый модуль: процесса у него нет.
        put(t.join("root/opt/lib/awg-manager/modules/aa/1.0/x"), "x");
        std::os::unix::fs::symlink("нет", t.join("root/opt/lib/awg-manager/modules/aa/current")).unwrap();
        let script = put(t.join("root/opt/etc/ndm/ifcreated.d/50-awgm-core.sh"), "x");
        f.list_delay(Duration::from_secs(40));
        f.rule("configuration", Reply::Delay(Duration::from_secs(1 << 19), Box::new(Reply::Ok)));
        let begun = Instant::now();
        let r = tokio::time::timeout(Duration::from_secs(1 << 18), cleanup_with(&t.join("data"), &t.join("root"), cfg)).await;
        let e = r.expect("cleanup завис").unwrap_err();
        assert!(e.contains("могла не попасть во флеш"), "{e}");
        let s = saves(&f);
        assert_eq!(s.len(), 1);
        assert!(s[0] - begun >= Duration::from_secs(40), "{:?}", s[0] - begun);
        assert_eq!(s[0].elapsed(), ndms::facade::SHUTDOWN_FLUSH_BOUND);
        assert!(!t.join("root/opt/lib/awg-manager/modules").exists());
        // Отказ сохранения остальное не держит.
        assert!(!script.exists());
        assert_eq!(*tokens.list.lock().unwrap(), [(2, "xkeen"), (4, "awg-manager")]);
    }

    // П14. `current` — каталог: такие модули `remove` не берёт; `aa` удалён всё равно, `bb` не удаляется. Мутации: без
    // строки; строка без проверки каталога → `bb` «удалён» — красный. Под root прав не отнять: `bb`
    // там удаляется.
    #[tokio::test(start_paused = true)]
    async fn cleanup_reports_files_removed_after_refusal() {
        let (t, _f, _tokens, cfg) = cleanup_env().await;
        let mods = t.join("root/opt/lib/awg-manager/modules");
        for n in ["aa", "bb"] {
            put(mods.join(n).join("current/x"), "x");
        }
        let ro = mods.join("bb/current");
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o500)).unwrap();
        let denied = std::fs::File::create(ro.join("y")).is_err();
        log::take_lines();
        let r = cleanup_with(&t.join("data"), &t.join("root"), cfg).await;
        let lines = log::take_lines();
        if denied {
            std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let at = |l: &str| lines.iter().position(|x| x == l);
        let refused = |n: &str| lines.iter().position(|x| x.starts_with(&format!("E модуль {n}: удаление: ")));
        let gone = at("I модуль aa: файлы удалены, несмотря на отказ");
        assert!(refused("aa").is_some() && refused("aa") < gone && !mods.join("aa").exists(), "{lines:?}");
        assert!(refused("bb").is_some(), "{lines:?}");
        assert_eq!((r.is_err(), ro.exists(), at("I модуль bb: файлы удалены, несмотря на отказ").is_none()), (denied, denied, denied), "{lines:?}");
    }

    // B26. Токены обоих описаний снимаются после сохранения (до него токен ещё нужен) и под
    // замком: ядро, стартовавшее в эту минуту, осталось бы без токена и скриптов хуков. Мутации:
    // только `awgm-core` → остались 3 и 5; снятие до `shutdown` → снято при нуле сохранений; замок
    // отпущен вместе с каналом → второй претендент его взял — красный.
    #[tokio::test(start_paused = true)]
    async fn cleanup_revokes_own_tokens_after_save_under_lock() {
        let (t, _f, tokens, cfg) = cleanup_env().await;
        cleanup_with(&t.join("data"), &t.join("root"), cfg).await.unwrap();
        assert_eq!(*tokens.list.lock().unwrap(), [(2, "xkeen"), (4, "awg-manager")]);
        let cmds = tokens.cmds.lock().unwrap();
        let last = |id: u32| cmds.iter().find(|(c, ..)| *c == format!("authentication token delete {id}")).unwrap().1;
        assert_eq!([last(9), last(3), last(5)], [1, 1, 1], "{cmds:?}");
        assert!(cmds.iter().all(|c| c.2), "{cmds:?}");
        SpoolLock::take(tokens.spool.clone()).map(drop).expect("замок пережил cleanup");
    }

    // Отказ одного токена остальные не держит и виден. Мутации: выход на первом отказе → остался
    // 5; отказ не в итоге → `Ok` — красный.
    #[tokio::test(start_paused = true)]
    async fn cleanup_token_refusal_is_failure() {
        let (t, _f, tokens, cfg) = cleanup_env().await;
        *tokens.stuck.lock().unwrap() = Some(3);
        let e = cleanup_with(&t.join("data"), &t.join("root"), cfg).await.unwrap_err();
        assert!(e.starts_with("токен awgm-core-cli 3: ") && !e.contains("AAAA"), "{e}");
        assert_eq!(*tokens.list.lock().unwrap(), [(2, "xkeen"), (3, "awgm-core-cli"), (4, "awg-manager")]);
    }

    // До 5.02 команд токена нет. Мутация: не смотреть на прошивку → `ndmc` позван, красный.
    #[tokio::test(start_paused = true)]
    async fn cleanup_old_firmware_runs_no_ndmc() {
        let (t, _f, tokens, mut cfg) = cleanup_env().await;
        cfg.rci.firmware = Some(Firmware { major: 5, minor: 1 });
        cleanup_with(&t.join("data"), &t.join("root"), cfg).await.unwrap();
        assert!(tokens.cmds.lock().unwrap().is_empty());
    }

    // П14. Пока идёт хук `aa`, проходит срок `GATEWAY_STABLE`: запущенные туннели сделали бы запись
    // NDMS, а у запущенного `bb` был бы файл замка. Часы приостановлены: срок не настенный. Мутации:
    // `Boot::Run` → `runs` не пуст; супервизор туннелей в `cleanup` → импорт у фейка — красный.
    #[tokio::test(start_paused = true)]
    async fn cleanup_does_not_start_modules_or_tunnels() {
        use module::{hold_clock, mkfifo};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::unix::pipe;
        let (t, f, _tokens, cfg) = cleanup_env().await;
        put(t.join("root/etc/components.xml"), r#"<components version="5.02.C.2.0-1" model="KN-1810"></components>"#);
        // Поднятый WAN: без него супервизор туннель не запускает.
        f.rule(r#""name":"PPPoE0""#, Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
        std::fs::create_dir_all(t.join("root/sys/class/net/ppp0")).unwrap();
        let key = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        put(t.join("data/core.json"), &json!({"schema": 1, "tunnels": {"t-aaaaaa": {
            "name": "tun", "enabled": true, "backend": "nativewg", "defaultRoute": false, "wan": "auto",
            "interface": {"privateKey": key, "addresses": ["10.0.0.2/32"], "mtu": 1420, "dns": [],
                "awg": {"qlen": 0, "jc": 0, "jmin": 0, "jmax": 0, "s1": 0, "s2": 0, "s3": 0, "s4": 0, "h1": "", "h2": "", "h3": "", "h4": ""}},
            "peer": {"publicKey": key, "endpoint": "192.0.2.1:51820", "allowedIps": ["0.0.0.0/0"]}, "createdAt": 1
        }}}).to_string());
        let wait = "echo > \"$D/at\"; read x < \"$D/gate\"; [ ! -e \"$D/root/var/run/awgm-core/mod-bb.lock\" ] || echo bb >> \"$D/runs\"";
        for (name, hook, iface) in [("aa", wait, "Wireguard8"), ("bb", "exit 0", "Wireguard9")] {
            let home = t.join("root/opt/lib/awg-manager/modules").join(name);
            put(home.join("1/manifest.json"), &json!({
                "name": name, "version": VERSION, "title": {"ru": "П", "en": "H"}, "description": {"ru": "", "en": ""},
                "bin": "run.sh", "executors": [], "requires": {"modules": [], "kmod": false},
                "capabilities": [], "resources": [], "streams": [], "menu": [], "ui": {"routes": []}, "schema": 1
            }).to_string());
            let src = put(home.join("1/run.src"), &format!("#!/bin/sh\nD='{}'\nif [ \"$1\" = uninstall ]; then\n{hook}\nexit 0\nfi\necho {name} >> \"$D/runs\"\nexec sleep 1000\n", t.display()));
            // Не этот процесс: копия дескриптора записи в чужом `fork` дала бы ETXTBSY.
            assert!(std::process::Command::new("install").arg("-m755").arg(&src).arg(home.join("1/run.sh")).status().unwrap().success());
            std::os::unix::fs::symlink("1", home.join("current")).unwrap();
            f.set_iface(iface, json!({"description": format!("[awgm:{name}/s1]")}));
        }
        mkfifo(&t.join("at"));
        mkfifo(&t.join("gate"));
        // Оба конца открыты здесь: `open` FIFO не ждёт другой стороны, и упавший тест не повиснет на нём.
        let mut both = pipe::OpenOptions::new();
        both.read_write(true);
        let (mut at, mut gate) = (both.open_receiver(t.join("at")).unwrap(), both.open_sender(t.join("gate")).unwrap());
        let removed = |id: &str| json!({"interface": {id: {"no": true}}});
        let (aa, bb) = (removed("Wireguard8"), removed("Wireguard9"));
        let hook = async {
            // Пока работают процессы, а не сроки, часы стоят.
            let clock = hold_clock();
            at.read_u8().await.unwrap();
            drop(clock);
            tokio::time::sleep(supervisor::GATEWAY_STABLE + Duration::from_secs(1)).await;
            let clock = hold_clock();
            gate.write_all(b"x\n").await.unwrap();
            f.wait_post(&bb).await;
            drop(clock);
        };
        let (data, root) = (t.join("data"), t.join("root"));
        let mut clean = std::pin::pin!(cleanup_with(&data, &root, cfg));
        tokio::select! {
            biased;
            () = hook => clean.await.unwrap(),
            r = &mut clean => panic!("cleanup кончился раньше хука: {r:?}"),
        }
        assert_eq!(std::fs::read_to_string(t.join("runs")).unwrap_or_default(), "");
        let flat = f.posts().into_iter().flat_map(|p| match p {
            serde_json::Value::Array(a) => a,
            p => vec![p],
        });
        let writes: Vec<_> = flat.filter(|p| p.get("show").is_none() && p.get("system").is_none()).collect();
        assert_eq!(writes, [aa, bb]);
        let core: serde_json::Value = serde_json::from_slice(&std::fs::read(t.join("data/core.json")).unwrap()).unwrap();
        assert_eq!(core["tunnels"]["t-aaaaaa"]["enabled"], true);
    }
}
