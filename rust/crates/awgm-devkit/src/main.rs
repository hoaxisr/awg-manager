//! `awgm-devkit`: ядро dev-сборки с модулем из исходников или с каталогом упакованных модулей
//! против фейков роутера (`up`), хук ndm руками (`hook`), принятые фейком записи (`ndms`); шаги
//! упаковки — версия в манифест (`stamp`) и каталог выпуска (`catalog`);
//! проверка стилей стороннего модуля (`css`). На роутер не ставится.

mod css;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use awgm_devkit::auth::{AuthSeed, FakeAuth, Scheme, random_bytes};
use awgm_devkit::{FakeNdms, KN1810, Reply, SPOOL_FILE, push_hook_line};
use awgm_proto::catalog::{Archive, Catalog, Entry, External, FILE_URL_DEV_ONLY};
use awgm_proto::manifest::{self, Manifest};
use awgm_proto::name::ModuleName;
use awgm_proto::{RUN_DIR, SPOOL_DIR, VERSION, module_sock_file};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::signal::unix::{SignalKind, signal};

/// Вывод devkit: stdout — итог команды, stderr — отказы и строки журнала ядра.
mod log {
    use std::fmt::Display;

    pub fn out(s: impl Display) {
        println!("{s}");
    }

    pub fn err(s: impl Display) {
        eprintln!("{s}");
    }
}

const USAGE: &str = "usage: awgm-devkit up (--module <имя> | --release <каталог архивов>) [--dir <каталог>] [--listen <addr>] [--auth ndw2|ndw4]
       awgm-devkit hook [--module <имя> | --dir <каталог>] <ifcreated|ifdestroyed|iflayerchanged|ifipchanged> <id> [ключ=значение…]
       awgm-devkit hook [--module <имя> | --dir <каталог>] time
       awgm-devkit ndms [--module <имя> | --dir <каталог>]
       awgm-devkit stamp <manifest.json> <версия>
       awgm-devkit catalog --version <v> --base-url <url> [--external <файл>] <каталог архивов>
       awgm-devkit css <имя> <каталог ui>
       stamp и up: у стороннего модуля (x-…) версия своя, из исходного манифеста
       ключи hook: layer, level, address, system_name
       up без --dir: rust/target/dev/<имя>, с --release — rust/target/dev/.release; данные и
       установленные модули остаются там до следующего запуска. Для hook и ndms при up --release
       или --dir каталог задаётся через --dir
       --auth: чем впускает фейк /auth — ndw4 (KeeneticOS 5.2, по умолчанию) или ndw2 (прежние)";

/// Учётная запись фейка `/auth`.
const LOGIN: &str = "admin";
const PASSWORD: &str = "devkit";
/// Счёт дешёвый: ждать его в разработке незачем.
const NDW4: Scheme = Scheme::Ndw4 { iter: 1, memcost_kib: 64 };
const DEFAULT_LISTEN: &str = "127.0.0.1:8090";
/// Файл запущенного `up` в его каталоге: адреса фейков для `hook` и `ndms`.
const UP_FILE: &str = ".up.json";
/// Замок каталога: держит работающий `up`. Файл не удаляется — замок на удалённом иноде
/// никого не исключает.
const LOCK_FILE: &str = ".up.lock";
/// Каталог выпуска, как его ищет ядро.
const CATALOG_FILE: &str = "/opt/lib/awg-manager/catalog.json";
/// Файлы панели, как их ищет ядро.
const UI_DIR: &str = "/opt/share/awg-manager/ui";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let r = match args.as_slice() {
        ["up", rest @ ..] => match parse_up(rest) {
            Some(a) => repo_root().and_then(|repo| rt.block_on(up(&repo, a))),
            None => Err(USAGE.to_owned()),
        },
        ["hook", rest @ ..] => hook(rest),
        ["ndms", rest @ ..] => rt.block_on(ndms(rest)),
        ["stamp", file, version] => stamp(Path::new(file), version).map(log::out),
        ["css", name, dir] => css::check(name, Path::new(dir)),
        ["catalog", "--version", v, "--base-url", url, dir] => catalog(v, url, Path::new(dir), None).map(|c| log::out(to_json(&c))),
        ["catalog", "--version", v, "--base-url", url, "--external", f, dir] => catalog(v, url, Path::new(dir), Some(Path::new(f))).map(|c| log::out(to_json(&c))),
        _ => Err(USAGE.to_owned()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log::err(e);
            ExitCode::FAILURE
        }
    }
}

/// Корень репозитория — первый каталог над текущим с `rust/Cargo.toml`.
fn repo_root() -> Result<PathBuf, String> {
    let cwd = std::env::current_dir().map_err(|e| format!("текущий каталог: {e}"))?;
    cwd.ancestors()
        .find(|p| p.join("rust/Cargo.toml").is_file())
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("от {} не найден корень репозитория (rust/Cargo.toml): запускайте из репозитория", cwd.display()))
}

/// Манифест с `version` (В2), у стороннего — своей, из исходника. Разбирается целиком: негодный не доедет до архива.
fn stamp(file: &Path, version: &str) -> Result<String, String> {
    let at = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
    let out = manifest::stamp(&std::fs::read(file).map_err(|e| at(&e))?, version).map_err(|e| at(&e))?;
    Manifest::parse(&out).map_err(|e| at(&e))?;
    String::from_utf8(out).map_err(|e| at(&e))
}

fn to_json(c: &Catalog) -> String {
    serde_json::to_string_pretty(c).expect("каталог — обычный JSON")
}

/// Каталог выпуска из вывода `scripts/pack-modules.sh` (`<имя>-<arch>.tar.zst` и `.meta`,
/// `<имя>.manifest.json`): адрес архива — `<base>/<файл>`. Модули — по имени. `external` — файл со
/// сторонними (`rust/external.json`), без него их нет.
fn catalog(version: &str, base: &str, dir: &Path, external: Option<&Path>) -> Result<Catalog, String> {
    let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    // Имя файла после `?` или `#` в путь не попало бы.
    if base.starts_with("https://") && base.contains(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '?' | '#')) {
        return Err("--base-url: в https-адресе пробелы, `?` и `#` недопустимы".to_owned());
    }
    let mut mods: BTreeMap<String, Entry> = BTreeMap::new();
    for e in std::fs::read_dir(dir).map_err(|e| io(dir, e))? {
        let p = e.map_err(|e| io(dir, e))?.path();
        let Some(file) = p.file_name().and_then(|n| n.to_str()) else { continue };
        let Some(stem) = file.strip_suffix(".tar.zst") else { continue };
        let (name, arch) = stem.rsplit_once('-').ok_or_else(|| format!("{}: нужно <имя>-<arch>.tar.zst", p.display()))?;
        if !mods.contains_key(name) {
            let mf = dir.join(format!("{name}.manifest.json"));
            let m = Manifest::parse(&std::fs::read(&mf).map_err(|e| io(&mf, e))?).map_err(|e| format!("{}: {e}", mf.display()))?;
            if m.name.as_str() != name || m.version != version {
                return Err(format!("{}: модуль {} версии {}, а нужен {name} версии {version}", mf.display(), m.name, m.version));
            }
            let group = m.group.ok_or_else(|| format!("{}: нужно поле group", mf.display()))?;
            let e = Entry { name: m.name, title: m.title, description: m.description, group, requires: m.requires.modules, archives: BTreeMap::new() };
            mods.insert(name.to_owned(), e);
        }
        let mp = dir.join(format!("{stem}.meta"));
        let meta = std::fs::read_to_string(&mp).map_err(|e| io(&mp, e))?;
        let parsed = match meta.split_whitespace().collect::<Vec<_>>()[..] {
            [size, unpacked, sha256] => size.parse::<u64>().ok().zip(unpacked.parse().ok()).map(|(s, u)| (s, u, sha256.to_owned())),
            _ => None,
        };
        let (size, unpacked_size, sha256) = parsed.ok_or_else(|| format!("{}: нужно `size unpackedSize sha256`", mp.display()))?;
        // Недописанный архив (копирование оборвалось) у пользователя не поставится.
        let real = std::fs::metadata(&p).map_err(|e| io(&p, e))?.len();
        if real != size {
            return Err(format!("{}: {real} байт, а в .meta — {size}", p.display()));
        }
        let a = Archive { url: format!("{}/{file}", base.trim_end_matches('/')), size, unpacked_size, sha256 };
        mods.get_mut(name).expect("вставлен выше").archives.insert(arch.to_owned(), a);
    }
    if mods.is_empty() {
        return Err(format!("{}: архивов <имя>-<arch>.tar.zst нет", dir.display()));
    }
    let external: Vec<External> = match external {
        Some(f) => serde_json::from_slice(&std::fs::read(f).map_err(|e| io(f, e))?).map_err(|e| format!("{}: {e}", f.display()))?,
        None => Vec::new(),
    };
    // Правила каталога — те же, что у ядра.
    Catalog::parse(to_json(&Catalog { version: version.to_owned(), modules: mods.into_values().collect(), external }).as_bytes())
}

/// Каталоги `up` по умолчанию: `rust/target/dev/<имя>`, у `--release` — `.release` (имя модуля с
/// точки не начинается).
fn default_dir(repo: &Path, name: &str) -> PathBuf {
    repo.join("rust/target/dev").join(name)
}

/// Путь от корня, абсолютный: ядру он уходит в `--sys-root` и `--module`, длину сокета
/// считаем на нём же.
fn absolute(p: &Path) -> Result<PathBuf, String> {
    std::path::absolute(p).map_err(|e| format!("{}: {e}", p.display()))
}

/// Откуда у ядра модули.
enum What {
    /// Из исходников, флагом ядра `--module`.
    Module(ModuleName),
    /// Из каталога архивов: ставит сам установщик.
    Release(PathBuf),
}

impl What {
    /// Второй бинарь рядом с ядром: сам модуль либо помощник установщика.
    fn bin(&self) -> String {
        match self {
            What::Module(name) => format!("awgm-mod-{name}"),
            What::Release(_) => "awgm-fetch".to_owned(),
        }
    }
}

struct UpArgs {
    what: What,
    dir: Option<PathBuf>,
    listen: String,
    auth: Scheme,
}

fn parse_up(args: &[&str]) -> Option<UpArgs> {
    let (mut what, mut dir, mut listen, mut auth) = (None, None, None, None);
    let mut it = args.iter();
    while let Some(&flag) = it.next() {
        let v = *it.next()?;
        match flag {
            "--module" if what.is_none() => what = Some(What::Module(v.parse().ok()?)),
            "--release" if what.is_none() => what = Some(What::Release(PathBuf::from(v))),
            "--dir" if dir.is_none() => dir = Some(PathBuf::from(v)),
            "--listen" if listen.is_none() => listen = Some(v.to_owned()),
            "--auth" if auth.is_none() => {
                auth = Some(match v {
                    "ndw2" => Scheme::Ndw2,
                    "ndw4" => NDW4,
                    _ => return None,
                })
            }
            _ => return None,
        }
    }
    Some(UpArgs { what: what?, dir, listen: listen.unwrap_or_else(|| DEFAULT_LISTEN.to_owned()), auth: auth.unwrap_or(NDW4) })
}

/// Сборка ядра и второго бинаря, который нужен `up`.
fn build_cmd(bin: &str) -> String {
    format!("cargo build --manifest-path rust/Cargo.toml -p awgm-core -p {bin} --features awgm-core/dev")
}

/// Готовые бинари `rust/target/debug`: ядро и `bin`.
fn built(repo: &Path, bin: &str) -> Result<(PathBuf, PathBuf), String> {
    let bins = repo.join("rust/target/debug");
    let (core, other) = (bins.join("awgm-core"), bins.join(bin));
    for b in [&core, &other] {
        if !b.is_file() {
            return Err(format!("нет {}: соберите — {}", b.display(), build_cmd(bin)));
        }
    }
    Ok((core, other))
}

/// Исходники модуля и бинари: манифест, `awgm-core`, `awgm-mod-<имя>` в `rust/target/debug`.
struct Sources {
    manifest: PathBuf,
    core: PathBuf,
    module: PathBuf,
}

fn sources(repo: &Path, name: &ModuleName) -> Result<Sources, String> {
    let manifest = repo.join(format!("rust/crates/awgm-mod-{name}/manifest.json"));
    if !manifest.is_file() {
        return Err(format!("нет манифеста модуля {}", manifest.display()));
    }
    let (core, module) = built(repo, &format!("awgm-mod-{name}"))?;
    Ok(Sources { manifest, core, module })
}

/// Сокет модуля под `<dir>/root` — самый длинный путь сокета ядра (`module::sock_path`).
fn check_sock_len(dir: &Path, name: &ModuleName) -> Result<(), String> {
    let sock = dir.join("root").join(RUN_DIR.trim_start_matches('/')).join(module_sock_file(name));
    awgm_proto::check_sock_len(&sock).map_err(|e| format!("{e}; задайте каталог короче: --dir"))
}

/// Каталог занят до закрытия файла; занят другим `up` — отказ. Умерший `up` отпускает сам.
fn lock_dir(dir: &Path) -> Result<std::fs::File, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let p = dir.join(LOCK_FILE);
    let f = std::fs::OpenOptions::new().create(true).append(true).open(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    f.try_lock().map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => format!("{}: каталог занят другим `awgm-devkit up`; задайте свой: --dir", dir.display()),
        std::fs::TryLockError::Error(e) => format!("{}: {e}", p.display()),
    })?;
    Ok(f)
}

/// `<dir>/module`: манифест с `version` (В2, `stamp`) и ссылка на бинарь модуля.
fn prepare_module(dir: &Path, src: &Sources) -> Result<(), String> {
    let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let m = dir.join("module");
    std::fs::create_dir_all(&m).map_err(|e| io(&m, e))?;
    let bytes = std::fs::read(&src.manifest).map_err(|e| io(&src.manifest, e))?;
    let stamped = manifest::stamp(&bytes, VERSION).map_err(|e| format!("{}: {e}", src.manifest.display()))?;
    let mf = m.join("manifest.json");
    std::fs::write(&mf, stamped).map_err(|e| io(&mf, e))?;
    relink(&src.module, &m.join(src.module.file_name().expect("путь бинаря с именем")))
}

/// Ссылка `link` на `to`; прежняя (от прошлого `up`) заменяется.
fn relink(to: &Path, link: &Path) -> Result<(), String> {
    match std::fs::remove_file(link) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => std::os::unix::fs::symlink(to, link),
    }
    .map_err(|e| format!("{}: {e}", link.display()))
}

/// Имя устройства ядра по id записи NDMS: классы, которые создают модули (В3).
fn system_name(id: &str) -> Option<String> {
    let n = id.trim_start_matches(|c: char| !c.is_ascii_digit());
    let prefix = match &id[..id.len() - n.len()] {
        "Wireguard" => "nwg",
        "OpkgTun" => "opkgtun",
        "Proxy" => "t2s",
        _ => return None,
    };
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then(|| format!("{prefix}{n}"))
}

/// Spool хуков под `root`.
fn spool_file(root: &Path) -> PathBuf {
    root.join(SPOOL_DIR.trim_start_matches('/')).join(SPOOL_FILE)
}

/// Запись, созданная в фейке: устройство в sysfs под `root` и хук `ifcreated`, как у NDMS.
/// В устройстве — то, что читают `Ifaces::kernel_name` (наличие каталога) и `netdev::kind`
/// (`DEVTYPE` в `uevent`; у tun — `tun_flags`).
fn on_created(root: &Path, id: &str) {
    let Some(name) = system_name(id) else {
        log::err(format_args!("devkit: {id} создана, но имя устройства для неё не выводится — устройства и хука нет"));
        return;
    };
    let dev = root.join("sys/class/net").join(&name);
    let (file, body) = if name.starts_with("nwg") { ("uevent", "DEVTYPE=wireguard\n") } else { ("tun_flags", "0x1001\n") };
    if let Err(e) = std::fs::create_dir_all(&dev).and_then(|()| std::fs::write(dev.join(file), body)) {
        log::err(format_args!("devkit: устройство {}: {e}", dev.display()));
        return;
    }
    if let Err(e) = push_hook_line(&spool_file(root), "ifcreated", id, &name, "", "", "") {
        log::err(format_args!("devkit: хук ifcreated {id}: {e}"));
    }
}

/// Вызов новой сессии `/auth`: 16 случайных байт в hex.
fn random_challenge() -> String {
    random_bytes::<16>().iter().map(|x| format!("{x:02x}")).collect()
}

/// Фейки `up` (В1): RCI отдаёт `Bridge0` с `127.0.0.1` и `ip http` с портом фейка `/auth` — по ним ядро
/// находит, где проверять пароль; созданные в RCI записи получают устройство и хук под `root`.
async fn start_fakes(root: PathBuf, scheme: Scheme) -> (FakeNdms, FakeAuth) {
    let auth = FakeAuth::start(LOGIN, PASSWORD, scheme, AuthSeed { challenge: random_challenge, salt: random_bytes(), nonce: random_bytes }).await;
    let ndms = FakeNdms::start(KN1810).await;
    ndms.set_iface("Bridge0", json!({"address": "127.0.0.1"}));
    // Форма — KN-1810, 5.2.
    let http = json!({
        "port": auth.addr().port(),
        "security-level": {"public": true},
        "lockout-policy": {"enable": true, "threshold": 5, "duration": 15, "observation-window": 3},
    });
    // `Reply::Raw` — `&'static str`: строка одна на запуск фейков, утечка ограничена ею.
    ndms.get_rule("/rci/show/rc/ip/http", Reply::Raw(Box::leak(http.to_string().into_boxed_str())));
    ndms.on_created(move |id| on_created(&root, id));
    (ndms, auth)
}

async fn up(repo: &Path, a: UpArgs) -> Result<(), String> {
    let name = match &a.what {
        What::Module(name) => name.as_str(),
        What::Release(_) => ".release",
    };
    let dir = absolute(&a.dir.clone().unwrap_or_else(|| default_dir(repo, name)))?;
    // Отказы — до любых действий: ни каталогов, ни процессов.
    enum Input {
        Module(Sources),
        Release { core: PathBuf, catalog: Catalog },
    }
    let input = match &a.what {
        What::Module(name) => {
            check_sock_len(&dir, name)?;
            Input::Module(sources(repo, name)?)
        }
        What::Release(archives) => {
            let archives = absolute(archives)?;
            let catalog = catalog(VERSION, &format!("file://{}", archives.display()), &archives, None)?;
            catalog.modules.iter().try_for_each(|e| check_sock_len(&dir, &e.name))?;
            // `awgm-fetch` ядро ищет рядом с собой — здесь, как и на роутере.
            Input::Release { core: built(repo, &a.what.bin())?.0, catalog }
        }
    };
    // До первой записи в каталог и до выхода: работающий `up` чужих правок не видит.
    let _lock = lock_dir(&dir)?;
    // Файл прошлого `up`, убитого без остановки: до адресов этого запуска `hook` и `ndms` ходили
    // бы по чужим.
    let up_file = dir.join(UP_FILE);
    remove_up(&up_file)?;
    let (data, root) = (dir.join("data"), dir.join("root"));
    let net = root.join("sys/class/net");
    // Список фейка на каждом запуске свежий — устройства прошлого запуска были бы лишними.
    match std::fs::remove_dir_all(&net) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{}: {e}", net.display())),
        _ => {}
    }
    // Каталог пакета ядра есть на роутере всегда: ядро ставит модули в него.
    let catalog_file = root.join(CATALOG_FILE.trim_start_matches('/'));
    let ui = root.join(UI_DIR.trim_start_matches('/'));
    for d in [&data, &net, catalog_file.parent().expect("путь с каталогом"), ui.parent().expect("путь с каталогом")] {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    // Сборки может ещё не быть: ядро смотрит на каждый запрос. Страницы модуля из исходников есть только в
    // неразрезанной (`npm run build`): каталог в `modules/` ядро сочло бы установленным модулем.
    relink(&absolute(repo)?.join("frontend/build"), &ui)?;
    let (core, module) = match &input {
        Input::Module(src) => {
            prepare_module(&dir, src)?;
            (&src.core, Some(format!("{name}={}", dir.join("module").display())))
        }
        Input::Release { core, catalog } => {
            std::fs::write(&catalog_file, to_json(catalog)).map_err(|e| format!("{}: {e}", catalog_file.display()))?;
            (core, None)
        }
    };
    let (ndms, auth) = start_fakes(root.clone(), a.auth).await;
    let r = run_core(core, module, &a, &dir, ndms.addr(), auth.addr(), &up_file).await;
    if let Err(e) = remove_up(&up_file) {
        log::err(e);
    }
    r
}

/// Снять `.up.json`; файла нет — не отказ.
fn remove_up(p: &Path) -> Result<(), String> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", p.display())),
        _ => Ok(()),
    }
}

/// Ядро до его выхода; SIGINT/SIGTERM — SIGTERM ядру и ожидание. stderr ядра — как есть;
/// по строке `I HTTP:` — `.up.json` и адреса.
async fn run_core(core: &Path, module: Option<String>, a: &UpArgs, dir: &Path, rci: SocketAddr, auth: SocketAddr, up_file: &Path) -> Result<(), String> {
    let mut term = signal(SignalKind::terminate()).map_err(|e| format!("SIGTERM: {e}"))?;
    let mut int = signal(SignalKind::interrupt()).map_err(|e| format!("SIGINT: {e}"))?;
    let mut child = tokio::process::Command::new(core)
        .args(["serve", "--listen", &a.listen, "--rci", &rci.to_string()])
        .args(module.iter().flat_map(|m| ["--module", m]))
        .arg("--data-dir")
        .arg(dir.join("data"))
        .arg("--sys-root")
        .arg(dir.join("root"))
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        // Отказ самого devkit посреди работы не оставляет ядро сиротой.
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("{}: {e}", core.display()))?;
    let pid = child.id().expect("pid до ожидания");
    let mut stderr = BufReader::new(child.stderr.take().expect("stderr piped"));
    // Байтами: строка не-UTF-8 — не конец stderr. Начало строки, прочитанное до сигнала,
    // остаётся здесь до следующего `read_until`.
    let mut buf = Vec::new();
    let (mut rejected, mut signalled, mut fail) = (false, false, None);
    loop {
        tokio::select! {
            r = stderr.read_until(b'\n', &mut buf) => {
                r.map_err(|e| format!("stderr ядра: {e}"))?;
                // Конец stderr — ядро вышло.
                if buf.is_empty() {
                    break;
                }
                let line = std::mem::take(&mut buf);
                let l = String::from_utf8_lossy(line.strip_suffix(b"\n").unwrap_or(&line));
                log::err(&l);
                rejected |= l.starts_with("usage:");
                // С пустым каталогом ядро осталось бы работать: остановить.
                if fail.is_none() && l.starts_with("E ") && l.ends_with(FILE_URL_DEV_ONLY) {
                    fail = Some(not_dev("каталог архивов", &a.what));
                    signalled = term_core(pid);
                }
                if let Some(listen) = l.strip_prefix("I HTTP: ") {
                    let up = json!({"dir": dir, "rci": rci.to_string(), "auth": auth.to_string(), "listen": listen});
                    // Без `.up.json` не работают `hook` и `ndms`: ядро — остановить, как по сигналу.
                    if let Err(e) = std::fs::write(up_file, up.to_string()) {
                        fail = Some(format!("{}: {e}", up_file.display()));
                        signalled = term_core(pid);
                        continue;
                    }
                    log::out(format_args!("API: http://{listen}/"));
                    log::out(format_args!("/auth: http://{auth}/auth"));
                    log::out(format_args!("вход: логин {LOGIN}, пароль {PASSWORD}"));
                }
            }
            _ = term.recv(), if !signalled => signalled = term_core(pid),
            _ = int.recv(), if !signalled => signalled = term_core(pid),
        }
    }
    let st = child.wait().await.map_err(|e| format!("ожидание ядра: {e}"))?;
    if let Some(e) = fail {
        Err(e)
    } else if st.success() {
        Ok(())
    } else if rejected {
        Err(not_dev("--module", &a.what))
    } else {
        Err(format!("ядро вышло: {st}"))
    }
}

fn not_dev(refused: &str, what: &What) -> String {
    format!("ядро отвергло {refused}: собрано без feature dev; соберите — {}", build_cmd(&what.bin()))
}

/// SIGTERM ядру (pid — наш потомок, ещё не подобранный: ожидание — после конца stderr).
/// `false` — не отправлен: следующий сигнал повторит попытку.
fn term_core(pid: u32) -> bool {
    match std::process::Command::new("kill").args(["-TERM", &pid.to_string()]).status() {
        Ok(st) if st.success() => true,
        Ok(st) => {
            log::err(format_args!("kill -TERM {pid}: {st}"));
            false
        }
        Err(e) => {
            log::err(format_args!("kill -TERM {pid}: {e}"));
            false
        }
    }
}

/// `--module <имя>` или `--dir <каталог>` (ровно один) в начале; остальное — позиционные.
fn parse_target<'a>(args: &[&'a str]) -> Result<(PathBuf, Vec<&'a str>), String> {
    let usage = || USAGE.to_owned();
    let (dir, rest) = match args {
        ["--dir", d, rest @ ..] => (PathBuf::from(*d), rest),
        ["--module", m, rest @ ..] => {
            let name: ModuleName = m.parse().map_err(|e| format!("--module {m}: {e}"))?;
            (default_dir(&repo_root()?, name.as_str()), rest)
        }
        _ => return Err(usage()),
    };
    if rest.iter().any(|a| *a == "--dir" || *a == "--module") {
        return Err(usage());
    }
    Ok((dir, rest.to_vec()))
}

/// `.up.json` работающего `up` в каталоге.
fn read_up(dir: &Path) -> Result<Value, String> {
    let p = dir.join(UP_FILE);
    let b = std::fs::read(&p).map_err(|e| format!("{}: {e} — `awgm-devkit up` с этим каталогом не запущен?", p.display()))?;
    serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", p.display()))
}

const HOOK_KINDS: [&str; 4] = ["ifcreated", "ifdestroyed", "iflayerchanged", "ifipchanged"];

fn hook(args: &[&str]) -> Result<(), String> {
    let (dir, pos) = parse_target(args)?;
    let (kind, id, pairs) = match pos.as_slice() {
        // Сверка часов — не об интерфейсе.
        ["time"] => ("time", "", &[][..]),
        [kind, id, pairs @ ..] if HOOK_KINDS.contains(kind) => (*kind, *id, pairs),
        _ => return Err(USAGE.to_owned()),
    };
    let sysname = if kind == "time" { Some(String::new()) } else { system_name(id) };
    let (mut layer, mut level, mut address, mut sysname) = ("", "", "", sysname);
    for p in pairs {
        match p.split_once('=') {
            Some(("layer", v)) => layer = v,
            Some(("level", v)) => level = v,
            Some(("address", v)) => address = v,
            Some(("system_name", v)) => sysname = Some(v.to_owned()),
            _ => return Err(format!("{p}: нужно ключ=значение с ключом layer, level, address или system_name")),
        }
    }
    let sysname = sysname.ok_or_else(|| format!("{id}: имя устройства не выводится по id — задайте system_name="))?;
    // `&` и перевод строки дали бы лишнее поле или вторую строку в spool.
    if let Some(v) = [id, &sysname, layer, level, address].into_iter().find(|v| v.contains(|c: char| c == '&' || c.is_control())) {
        return Err(format!("{v:?}: `&` и управляющие символы в строке хука недопустимы"));
    }
    let up = read_up(&dir)?;
    let root = PathBuf::from(up["dir"].as_str().ok_or("в .up.json нет dir")?).join("root");
    let file = spool_file(&root);
    push_hook_line(&file, kind, id, &sysname, layer, level, address).map_err(|e| format!("{}: {e}", file.display()))
}

/// Запрос к фейку: голова и тело; одно соединение на запрос.
async fn http(addr: SocketAddr, method: &str, path: &str, body: &str) -> Result<(String, String), String> {
    let err = |e: std::io::Error| format!("{addr}: {e}");
    let mut s = tokio::net::TcpStream::connect(addr).await.map_err(err)?;
    let req = format!("{method} {path} HTTP/1.1\r\nhost: {addr}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}", body.len());
    s.write_all(req.as_bytes()).await.map_err(err)?;
    s.shutdown().await.map_err(err)?;
    let mut out = String::new();
    s.read_to_string(&mut out).await.map_err(err)?;
    let (h, b) = out.split_once("\r\n\r\n").ok_or_else(|| format!("{addr}: ответ без головы"))?;
    Ok((h.to_owned(), b.to_owned()))
}

async fn ndms(args: &[&str]) -> Result<(), String> {
    let (dir, pos) = parse_target(args)?;
    if !pos.is_empty() {
        return Err(USAGE.to_owned());
    }
    let up = read_up(&dir)?;
    let rci: SocketAddr = up["rci"].as_str().and_then(|v| v.parse().ok()).ok_or("в .up.json нет адреса rci")?;
    let (_, body) = http(rci, "GET", "/devkit/requests", "").await?;
    let posts: Vec<Value> = serde_json::from_str(&body).map_err(|e| format!("/devkit/requests: {e}"))?;
    for p in posts {
        log::out(p);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_devkit::TmpDir;
    use awgm_proto::manifest::ShellSection;

    fn hello() -> ModuleName {
        "hello".parse().unwrap()
    }

    fn up_args(dir: &Path) -> UpArgs {
        UpArgs { what: What::Module(hello()), dir: Some(dir.to_owned()), listen: DEFAULT_LISTEN.to_owned(), auth: NDW4 }
    }

    // В1. Мутация: порт фейка RCI вместо порта `/auth` → красный.
    #[tokio::test]
    async fn up_fake_rci_answers_auth_address() {
        let d = TmpDir::new("up-rci");
        let (ndms, auth) = start_fakes(d.join("root"), NDW4).await;
        let (_, list) = http(ndms.addr(), "GET", "/rci/show/interface/", "").await.unwrap();
        let list: Value = serde_json::from_str(&list).unwrap();
        let bridge = list.as_object().unwrap().values().find(|e| e["id"] == "Bridge0").unwrap();
        assert_eq!(bridge["address"], "127.0.0.1");
        let (_, rc) = http(ndms.addr(), "GET", "/rci/show/rc/ip/http", "").await.unwrap();
        let rc: Value = serde_json::from_str(&rc).unwrap();
        let port = auth.addr().port();
        assert_eq!((&rc["port"], &rc["lockout-policy"]["threshold"]), (&json!(port), &json!(5)), "{rc}");
        let (h, _) = http(SocketAddr::from(([127, 0, 0, 1], port)), "GET", "/auth", "").await.unwrap();
        assert!(h.starts_with("HTTP/1.1 401 "), "{h}");
        assert!(h.lines().any(|l| l.starts_with("X-NDM-Challenge: ")), "{h}");
    }

    // В13. Мутация: без хука в `on_created` → строки в spool нет, красный.
    #[tokio::test]
    async fn up_created_iface_gets_device_and_hook() {
        let d = TmpDir::new("up-created");
        let root = d.join("root");
        // Каталог spool создаёт читатель ядра.
        std::fs::create_dir_all(spool_file(&root).parent().unwrap()).unwrap();
        let (ndms, _auth) = start_fakes(root.clone(), NDW4).await;
        let (_, r) = http(ndms.addr(), "POST", "/rci/", &json!({"interface": {"Wireguard5": {}}}).to_string()).await.unwrap();
        assert!(r.contains("\\\"Wireguard5\\\" interface created"), "{r}");
        let uevent = std::fs::read_to_string(root.join("sys/class/net/nwg5/uevent")).unwrap();
        assert!(uevent.lines().any(|l| l == "DEVTYPE=wireguard"), "{uevent}");
        let spool = std::fs::read_to_string(spool_file(&root)).unwrap();
        assert!(spool.starts_with("type=ifcreated&id=Wireguard5&system_name=nwg5&"), "{spool}");
        assert_eq!(spool.lines().count(), 1, "{spool}");
    }

    // Мутация: `--dir`/`--module` необязательны (каталог по умолчанию) → не usage, красный.
    #[test]
    fn hook_requires_module_or_dir() {
        assert_eq!(hook(&["ifcreated", "Wireguard2"]), Err(USAGE.to_owned()));
        assert_eq!(parse_target(&[]), Err(USAGE.to_owned()));
    }

    /// Репозиторий-заготовка: `rust/Cargo.toml`, по желанию манифест hello и бинари.
    fn fake_repo(manifest: bool, bins: bool) -> TmpDir {
        let r = TmpDir::new("repo");
        std::fs::create_dir_all(r.join("rust/crates/awgm-mod-hello")).unwrap();
        std::fs::write(r.join("rust/Cargo.toml"), "").unwrap();
        if manifest {
            std::fs::write(r.join("rust/crates/awgm-mod-hello/manifest.json"), "{}").unwrap();
        }
        if bins {
            std::fs::create_dir_all(r.join("rust/target/debug")).unwrap();
            for b in ["awgm-core", "awgm-mod-hello"] {
                std::fs::write(r.join("rust/target/debug").join(b), "").unwrap();
            }
        }
        r
    }

    /// Заглушка `awgm-core` в `fake_repo`. Исполняемый файл пишет `install`, не этот процесс:
    /// копия нашего дескриптора записи в чужом `fork` параллельного теста дала бы ETXTBSY.
    fn stub_core(repo: &Path, body: &str) {
        let src = repo.join("core.src");
        std::fs::write(&src, format!("#!/bin/sh\n{body}\n")).unwrap();
        let ok = std::process::Command::new("install").arg("-m755").arg(&src).arg(repo.join("rust/target/debug/awgm-core")).status().unwrap();
        assert!(ok.success());
    }

    // Мутация: не смотреть на `usage:` → «ядро вышло» без команды сборки, красный.
    #[tokio::test]
    async fn up_core_without_dev_refused() {
        let repo = fake_repo(true, true);
        stub_core(&repo, "echo 'usage: awgm-core serve' >&2\nexit 1");
        let e = up(&repo, up_args(&repo.join("dev"))).await.unwrap_err();
        assert!(e.contains("без feature dev") && e.contains(&build_cmd("awgm-mod-hello")), "{e}");
    }

    // Мутация: чтение строками UTF-8 → первая строка обрывает чтение, `usage:` не увидена, красный.
    #[tokio::test]
    async fn up_reads_stderr_past_non_utf8() {
        let repo = fake_repo(true, true);
        stub_core(&repo, "printf '\\377\\nusage: x\\n' >&2\nexit 1");
        let e = up(&repo, up_args(&repo.join("dev"))).await.unwrap_err();
        assert!(e.contains("без feature dev"), "{e}");
    }

    // Мутации: без ссылки; ссылка прошлого запуска не снята → красный.
    #[tokio::test]
    async fn up_links_panel_build() {
        let repo = fake_repo(true, true);
        std::fs::create_dir_all(repo.join("frontend/build")).unwrap();
        std::fs::write(repo.join("frontend/build/index.html"), "INDEX").unwrap();
        stub_core(&repo, "exit 0");
        let ui = repo.join("dev/root/opt/share/awg-manager/ui");
        std::fs::create_dir_all(ui.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink("old", &ui).unwrap();
        up(&repo, up_args(&repo.join("dev"))).await.unwrap();
        assert_eq!(std::fs::read_to_string(ui.join("index.html")).unwrap(), "INDEX");
    }

    // Мутация: не чистить `sys/class/net` → устройство прошлого запуска на месте, красный.
    #[tokio::test]
    async fn up_drops_devices_of_previous_run() {
        let repo = fake_repo(true, true);
        stub_core(&repo, "exit 0");
        let net = repo.join("dev/root/sys/class/net");
        std::fs::create_dir_all(net.join("nwg5")).unwrap();
        std::fs::write(net.join("nwg5/uevent"), "DEVTYPE=wireguard\n").unwrap();
        up(&repo, up_args(&repo.join("dev"))).await.unwrap();
        assert_eq!(std::fs::read_dir(&net).unwrap().count(), 0);
    }

    // Мутация: не снимать `.up.json` до запуска → ядро-заглушка его видит, красный.
    #[tokio::test]
    async fn up_removes_stale_up_file_before_core() {
        let repo = fake_repo(true, true);
        let dir = repo.join("dev");
        let (stale, seen) = (dir.join(UP_FILE), repo.join("seen"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&stale, "{}").unwrap();
        stub_core(&repo, &format!("[ -e '{}' ] && echo stale >'{seen}' || echo none >'{seen}'\nexit 0", stale.display(), seen = seen.display()));
        up(&repo, up_args(&dir)).await.unwrap();
        assert_eq!(std::fs::read_to_string(&seen).unwrap(), "none\n");
    }

    // Мутация: без замка → манифест переписан, `.up.json` удалён, красный.
    #[tokio::test]
    async fn up_busy_dir_refused_untouched() {
        let repo = fake_repo(true, true);
        stub_core(&repo, "exit 0");
        let dir = repo.join("dev");
        let _held = lock_dir(&dir).unwrap();
        let files = [dir.join(UP_FILE), dir.join("module/manifest.json"), dir.join("root/sys/class/net/nwg5/uevent")];
        for f in &files {
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "чужое").unwrap();
        }
        let e = up(&repo, up_args(&dir)).await.unwrap_err();
        assert!(e.contains(&dir.display().to_string()) && e.contains("занят"), "{e}");
        for f in &files {
            assert_eq!(std::fs::read_to_string(f).unwrap(), "чужое", "{}", f.display());
        }
        assert_eq!(std::fs::read_dir(dir.join("module")).unwrap().count(), 1, "ссылка на бинарь создана");
    }

    // Review Focus 2. Мутации: проверка длины после проверки бинарей → отказ «нет бинаря»;
    // предел 109 или 107 → красный.
    #[tokio::test]
    async fn up_long_dir_refused() {
        let repo = fake_repo(false, false);
        let sock = |dir: &Path| dir.join("root/var/run/awgm-core/mod-hello.sock").as_os_str().len();
        let dir = repo.join("d".repeat(1 + 108 - sock(&repo.join("d"))));
        assert_eq!(sock(&dir), 108);
        let e = up(&repo, up_args(&dir)).await.unwrap_err();
        assert!(e.contains("108 байт") && e.contains("--dir"), "{e}");
        assert!(!dir.exists(), "каталог создан до отказа");
        // На байт короче длина проходит: отказ — следующий, по манифесту.
        let dir = repo.join("d".repeat(108 - sock(&repo.join("d"))));
        assert_eq!(sock(&dir), 107);
        let e = up(&repo, up_args(&dir)).await.unwrap_err();
        assert!(e.contains("нет манифеста"), "{e}");
    }

    // F23. Мутация: не проверять манифест → отказ по бинарю без пути манифеста, красный.
    #[tokio::test]
    async fn up_missing_manifest_refused() {
        let repo = fake_repo(false, true);
        let dir = repo.join("dev");
        let e = up(&repo, up_args(&dir)).await.unwrap_err();
        assert!(e.contains(&repo.join("rust/crates/awgm-mod-hello/manifest.json").display().to_string()), "{e}");
        assert!(!dir.exists());
    }

    // Мутация: не проверять бинари → дальше `up` создаёт каталог, красный.
    #[tokio::test]
    async fn up_missing_binary_refused() {
        let repo = fake_repo(true, false);
        let dir = repo.join("dev");
        let e = up(&repo, up_args(&dir)).await.unwrap_err();
        assert!(e.contains(&repo.join("rust/target/debug/awgm-core").display().to_string()), "{e}");
        assert!(e.contains(&build_cmd("awgm-mod-hello")), "{e}");
        assert!(!dir.exists());
    }

    /// Архив-заглушка модуля `name` под `arch`: манифест и `.meta` — как у `pack-modules.sh`.
    /// Группа — `home` у `aa`, `rules` у прочих.
    fn put_archive(dir: &Path, name: &str, arch: &str, requires: &[&str]) {
        let group = if name == "aa" { "home" } else { "rules" };
        let src = json!({"name": name, "title": {"ru": "М", "en": "M"}, "description": {"ru": "О", "en": "D"}, "bin": "b",
            "executors": [], "requires": {"modules": requires, "kmod": false}, "group": group, "capabilities": [], "resources": [],
            "streams": [], "menu": [], "ui": {"routes": []}, "schema": 1});
        let raw = dir.join("src.json");
        std::fs::write(&raw, src.to_string()).unwrap();
        std::fs::write(dir.join(format!("{name}.manifest.json")), stamp(&raw, VERSION).unwrap()).unwrap();
        std::fs::remove_file(&raw).unwrap();
        std::fs::write(dir.join(format!("{name}-{arch}.tar.zst")), name).unwrap();
        std::fs::write(dir.join(format!("{name}-{arch}.meta")), format!("{} 70 {}\n", name.len(), "ab".repeat(32))).unwrap();
    }

    // Мутации: вывод `stamp` не разбирать → негодный исходник принят; версию не вписать → красный.
    #[test]
    fn stamp_adds_version_and_parses() {
        let d = TmpDir::new("stamp");
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../awgm-mod-hello/manifest.json");
        let m = Manifest::parse(stamp(&src, "9.8.7").unwrap().as_bytes()).unwrap();
        assert_eq!((m.name.as_str(), m.version.as_str()), ("hello", "9.8.7"));
        let bad = d.join("m.json");
        std::fs::write(&bad, std::fs::read_to_string(&src).unwrap().replace("\"awgm-mod-hello\"", "\"../x\"")).unwrap();
        let e = stamp(&bad, "9.8.7").unwrap_err();
        assert!(e.starts_with(&bad.display().to_string()), "{e}");
    }

    // Q11: у стороннего версия своя — и в `stamp`, и в `up`. Мутации: `up` подставляет версию
    // выпуска; версии нет — не отказ → красный.
    #[tokio::test]
    async fn third_party_version_from_source() {
        let repo = fake_repo(false, true);
        stub_core(&repo, "exit 0");
        std::fs::write(repo.join("rust/target/debug/awgm-mod-x-foo"), "").unwrap();
        let src = repo.join("rust/crates/awgm-mod-x-foo/manifest.json");
        std::fs::create_dir_all(src.parent().unwrap()).unwrap();
        let mut m = json!({"name": "x-foo", "version": "0.4.1", "contract": 1, "author": "a", "title": {"ru": "М", "en": "M"},
            "description": {"ru": "О", "en": "D"}, "bin": "awgm-mod-x-foo", "executors": [], "requires": {"modules": [], "kmod": false},
            "capabilities": [], "resources": [], "streams": [], "menu": [], "ui": {"routes": []}, "schema": 1});
        std::fs::write(&src, m.to_string()).unwrap();
        let version = |b: &[u8]| Manifest::parse(b).unwrap().version;
        assert_eq!(version(stamp(&src, "9.8.7").unwrap().as_bytes()), "0.4.1");
        let dir = repo.join("dev");
        let args = |dir: &Path| UpArgs { what: What::Module("x-foo".parse().unwrap()), ..up_args(dir) };
        up(&repo, args(&dir)).await.unwrap();
        assert_eq!(version(&std::fs::read(dir.join("module/manifest.json")).unwrap()), "0.4.1");
        m.as_object_mut().unwrap().remove("version");
        std::fs::write(&src, m.to_string()).unwrap();
        // Каталог другой: замок первого ещё может держать копия дескриптора в чужом `fork` до `exec`.
        for e in [stamp(&src, "9.8.7").unwrap_err(), up(&repo, args(&repo.join("dev2"))).await.unwrap_err()] {
            assert!(e.starts_with(&src.display().to_string()) && e.contains("version"), "{e}");
        }
    }

    // Компонент без группы каталог выпуска не примет. Мутация: убрать `group` у одного из манифестов →
    // красный.
    #[test]
    fn module_manifests_name_a_group() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut seen = Vec::new();
        for e in std::fs::read_dir(crates).unwrap() {
            let f = e.unwrap().path().join("manifest.json");
            if f.is_file() {
                let m = Manifest::parse(stamp(&f, VERSION).unwrap().as_bytes()).unwrap();
                assert!(m.group.is_some(), "{}: нет group", f.display());
                seen.push(m.name.to_string());
            }
        }
        assert!(seen.iter().any(|n| n == "firc"), "{seen:?}");
    }

    // B1. Мутации: второй архив заводит строку модуля заново → первый потерян; группа — константа, а не
    // поле манифеста → красный.
    #[test]
    fn catalog_from_archives() {
        let d = TmpDir::new("cat");
        put_archive(&d, "bb", "mipsel", &["aa"]);
        put_archive(&d, "aa", "mips", &[]);
        put_archive(&d, "aa", "x86_64", &[]);
        let c = catalog(VERSION, "https://h/r/", &d, None).unwrap();
        let ar = |f: &str| Archive { url: format!("https://h/r/{f}.tar.zst"), size: 2, unpacked_size: 70, sha256: "ab".repeat(32) };
        let l = |ru: &str, en: &str| manifest::L10n { ru: ru.into(), en: en.into() };
        let entry = |name: &str, group: ShellSection, requires: Vec<ModuleName>, archs: &[&str]| Entry {
            name: name.parse().unwrap(),
            title: l("М", "M"),
            description: l("О", "D"),
            group,
            requires,
            archives: archs.iter().map(|a| ((*a).to_owned(), ar(&format!("{name}-{a}")))).collect(),
        };
        let modules = vec![entry("aa", ShellSection::Home, vec![], &["mips", "x86_64"]), entry("bb", ShellSection::Rules, vec!["aa".parse().unwrap()], &["mipsel"])];
        assert_eq!(c, Catalog { version: VERSION.to_owned(), modules, external: vec![] });
    }

    // Мутация на правило: снять проверку → свой случай красный.
    #[test]
    fn catalog_refuses_bad_input() {
        type Case = (&'static str, &'static str, fn(&Path), &'static str);
        let cases: [Case; 11] = [
            ("версия", "0.0.1", |_| {}, "aa.manifest.json: модуль aa версии"),
            ("чужой манифест", VERSION, |d| {
                put_archive(d, "bb", "mips", &[]);
                std::fs::copy(d.join("bb.manifest.json"), d.join("aa.manifest.json")).unwrap();
            }, "aa.manifest.json: модуль bb версии"),
            ("нет манифеста", VERSION, |d| std::fs::remove_file(d.join("aa.manifest.json")).unwrap(), "aa.manifest.json: "),
            ("нет group", VERSION, |d| {
                let p = d.join("aa.manifest.json");
                let mut m: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
                m.as_object_mut().unwrap().remove("group").unwrap();
                std::fs::write(p, m.to_string()).unwrap();
            }, "aa.manifest.json: нужно поле group"),
            ("нет .meta", VERSION, |d| std::fs::remove_file(d.join("aa-mips.meta")).unwrap(), "aa-mips.meta: "),
            ("битая .meta", VERSION, |d| std::fs::write(d.join("aa-mips.meta"), "2 70").unwrap(), "aa-mips.meta: нужно"),
            ("недописанный архив", VERSION, |d| std::fs::write(d.join("aa-mips.tar.zst"), "a").unwrap(), "aa-mips.tar.zst: 1 байт, а в .meta — 2"),
            ("имя без архитектуры", VERSION, |d| std::fs::write(d.join("aa.tar.zst"), "aa").unwrap(), "aa.tar.zst: нужно"),
            ("зависимости нет", VERSION, |d| put_archive(d, "bb", "mips", &["cc"]), "bb.requires"),
            // Q14: архитектура — после последнего дефиса.
            ("сторонний", VERSION, |d| {
                let mf = std::fs::read_to_string(d.join("aa.manifest.json")).unwrap();
                let mf = mf.replace("\"name\": \"aa\"", "\"name\": \"x-foo\", \"contract\": 1, \"author\": \"a\"");
                std::fs::write(d.join("x-foo.manifest.json"), mf).unwrap();
                for e in ["tar.zst", "meta"] {
                    std::fs::copy(d.join(format!("aa-mips.{e}")), d.join(format!("x-foo-mips.{e}"))).unwrap();
                }
            }, "\"x-foo\": имя стороннего модуля"),
            ("архивов нет", VERSION, |d| std::fs::remove_file(d.join("aa-mips.tar.zst")).unwrap(), "архивов"),
        ];
        for (what, version, f, want) in cases {
            let d = TmpDir::new("cat-bad");
            put_archive(&d, "aa", "mips", &[]);
            f(&d);
            let e = catalog(version, "https://h/r", &d, None).expect_err(what);
            assert!(e.contains(want), "{what}: {e}");
        }
        let d = TmpDir::new("cat-url");
        put_archive(&d, "aa", "mips", &[]);
        assert!(catalog(VERSION, "http://h/r", &d, None).unwrap_err().contains("нужен https://"));
        for bad in ["https://h/a b", "https://h/r?k=v", "https://h/r#x", "https://h/r\n"] {
            assert!(catalog(VERSION, bad, &d, None).unwrap_err().starts_with("--base-url: "), "{bad:?}");
        }
        // Путь файла — не адрес: в нём они обычные символы.
        assert!(catalog(VERSION, "file:///a b#?", &d, None).is_ok());
    }

    // B29. Мутации: файл не прочитан (пусто) → красный; правила каталога к нему не применены → красный.
    #[test]
    fn catalog_takes_external_file() {
        let d = TmpDir::new("cat-ext");
        put_archive(&d, "aa", "mips", &[]);
        let f = d.join("external.json");
        let entry = |name: &str| format!(r#"[{{"name":"{name}","title":{{"ru":"Т","en":"T"}},"description":{{"ru":"","en":""}},"group":"servers","author":"a","archives":{{"mips":"https://h/x"}}}}]"#);
        std::fs::write(&f, entry("x-foo")).unwrap();
        let c = catalog(VERSION, "https://h/r", &d, Some(&f)).unwrap();
        assert_eq!((c.external.len(), c.external[0].name.as_str()), (1, "x-foo"));
        std::fs::write(&f, entry("foo")).unwrap();
        assert!(catalog(VERSION, "https://h/r", &d, Some(&f)).unwrap_err().contains("\"foo\""));
        std::fs::write(&f, "{").unwrap();
        assert!(catalog(VERSION, "https://h/r", &d, Some(&f)).unwrap_err().contains("external.json: "));
        assert!(catalog(VERSION, "https://h/r", &d, Some(&d.join("нет"))).is_err());
        // Файл репозитория проходит те же правила.
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../external.json");
        catalog(VERSION, "https://h/r", &d, Some(&repo)).unwrap();
    }

    // Мутации: `--module` и `--release` вместе приняты; ни одного — принято → красный.
    #[test]
    fn up_takes_module_or_release() {
        assert!(matches!(parse_up(&["--release", "a"]), Some(UpArgs { what: What::Release(p), .. }) if p == Path::new("a")));
        assert!(matches!(parse_up(&["--module", "hello"]), Some(UpArgs { what: What::Module(_), .. })));
        for bad in [&["--release", "a", "--module", "hello"][..], &["--module", "hello", "--release", "a"], &["--dir", "d"], &["--release"]] {
            assert!(parse_up(bad).is_none(), "{bad:?}");
        }
    }

    // Мутации: умолчание `ndw2`; `--auth ndw2` даёт ndw4 → красный.
    #[test]
    fn up_auth_scheme_flag() {
        let scheme = |args: &[&str]| parse_up(&[&["--module", "hello"], args].concat()).map(|a| a.auth);
        assert_eq!(scheme(&[]), Some(NDW4));
        assert_eq!(scheme(&["--auth", "ndw4"]), Some(NDW4));
        assert_eq!(scheme(&["--auth", "ndw2"]), Some(Scheme::Ndw2));
        assert_eq!(scheme(&["--auth", "none"]), None);
        assert_eq!(scheme(&["--auth", "ndw2", "--auth", "ndw4"]), None);
    }

    // Мутация: схема из флага до фейка не доходит → красный.
    #[tokio::test]
    async fn up_fake_auth_speaks_chosen_scheme() {
        let d = TmpDir::new("up-auth");
        for (scheme, ndw4) in [(NDW4, true), (Scheme::Ndw2, false)] {
            let (_ndms, auth) = start_fakes(d.join("root"), scheme).await;
            let (h, _) = http(auth.addr(), "GET", "/auth", "").await.unwrap();
            assert_eq!(h.contains("x-ndw4-interactive"), ndw4, "{h}");
        }
    }

    // Мутации: флаг `--module` ядру; каталог не под `--sys-root` → красный.
    #[tokio::test]
    async fn up_release_gives_core_catalog_only() {
        let repo = fake_repo(false, false);
        std::fs::create_dir_all(repo.join("rust/target/debug")).unwrap();
        let (pack, dir) = (repo.join("pack"), repo.join("dev"));
        std::fs::create_dir(&pack).unwrap();
        put_archive(&pack, "aa", "mips", &[]);
        let args = || UpArgs { what: What::Release(pack.clone()), ..up_args(&dir) };
        stub_core(&repo, &format!("echo \"$@\" >'{}'", repo.join("argv").display()));
        // Без помощника установщика — отказ до любых действий.
        let e = up(&repo, args()).await.unwrap_err();
        assert!(e.contains("rust/target/debug/awgm-fetch") && e.contains("-p awgm-core -p awgm-fetch "), "{e}");
        assert!(!dir.exists());
        std::fs::write(repo.join("rust/target/debug/awgm-fetch"), "").unwrap();
        up(&repo, args()).await.unwrap();
        let argv = std::fs::read_to_string(repo.join("argv")).unwrap();
        assert!(argv.contains(&format!("--sys-root {}", dir.join("root").display())) && !argv.contains("--module"), "{argv}");
        let c = Catalog::parse(&std::fs::read(dir.join("root/opt/lib/awg-manager/catalog.json")).unwrap()).unwrap();
        assert_eq!(c.version, VERSION);
        assert_eq!(c.modules[0].archives["mips"].url, format!("file://{}/aa-mips.tar.zst", pack.display()));
        assert!(!dir.join("module").exists());
    }

    // Строка — как в журнале ядра (`disk::load_catalog`); дальше ядро работает с пустым каталогом.
    // Мутации: строку не смотреть → `up` не выходит сам; не остановить ядро → то же, красный.
    #[tokio::test]
    async fn up_release_core_without_dev_refused() {
        let repo = fake_repo(false, false);
        std::fs::create_dir_all(repo.join("rust/target/debug")).unwrap();
        std::fs::write(repo.join("rust/target/debug/awgm-fetch"), "").unwrap();
        put_archive(&repo, "aa", "mips", &[]);
        stub_core(&repo, &format!("echo 'E каталог выпуска /c: модуль aa: {FILE_URL_DEV_ONLY}' >&2\nexec tail -f /dev/null"));
        let a = UpArgs { what: What::Release(repo.to_path_buf()), ..up_args(&repo.join("dev")) };
        let r = tokio::time::timeout(std::time::Duration::from_secs(60), up(&repo, a)).await.expect("ядро не остановлено");
        let e = r.unwrap_err();
        assert!(e.contains("без feature dev") && e.contains(&build_cmd("awgm-fetch")), "{e}");
    }

    // Литерал — строка скрипта хука (`ndms/hook-script.sh`) при `t` из одних нулей. Мутация:
    // другой порядок полей (или `system_name` не по типу id) → красный.
    #[test]
    fn hook_line_roundtrip() {
        let d = TmpDir::new("hook");
        std::fs::write(d.join(UP_FILE), json!({"dir": &*d}).to_string()).unwrap();
        std::fs::create_dir_all(spool_file(&d.join("root")).parent().unwrap()).unwrap();
        hook(&["--dir", d.to_str().unwrap(), "ifcreated", "Wireguard2", "level=running"]).unwrap();
        let got = std::fs::read_to_string(spool_file(&d.join("root"))).unwrap();
        assert_eq!(got, "type=ifcreated&id=Wireguard2&system_name=nwg2&layer=&level=running&address=&t=0.00\n");
    }

    // У хука часов нет интерфейса. Мутация: требовать у него id → usage, красный.
    #[test]
    fn hook_time_takes_no_interface() {
        let d = TmpDir::new("hook-time");
        std::fs::write(d.join(UP_FILE), json!({"dir": &*d}).to_string()).unwrap();
        std::fs::create_dir_all(spool_file(&d.join("root")).parent().unwrap()).unwrap();
        let dir = d.to_str().unwrap();
        hook(&["--dir", dir, "time"]).unwrap();
        let got = std::fs::read_to_string(spool_file(&d.join("root"))).unwrap();
        assert_eq!(got, "type=time&id=&system_name=&layer=&level=&address=&t=0.00\n");
        assert_eq!(hook(&["--dir", dir, "time", "Wireguard2"]), Err(USAGE.to_owned()));
    }

    // Мутация: без проверки (или проверка не всех полей) → строка в spool, красный.
    #[test]
    fn hook_field_separators_refused() {
        let d = TmpDir::new("hook-sep");
        std::fs::write(d.join(UP_FILE), json!({"dir": &*d}).to_string()).unwrap();
        let spool = spool_file(&d.join("root"));
        std::fs::create_dir_all(spool.parent().unwrap()).unwrap();
        for bad in ["a&level=up", "a\ntype=ifcreated", "a\r"] {
            for field in ["id", "system_name", "layer", "level", "address"] {
                let pair = format!("{field}={bad}");
                let args = match field {
                    "id" => vec!["--dir", d.to_str().unwrap(), "ifcreated", bad, "system_name=nwg2"],
                    _ => vec!["--dir", d.to_str().unwrap(), "ifcreated", "Wireguard2", &pair],
                };
                let e = hook(&args).unwrap_err();
                assert!(e.contains(&format!("{bad:?}")), "{pair:?}: {e}");
            }
        }
        assert!(!spool.exists());
    }

    #[test]
    fn system_name_by_type() {
        assert_eq!(system_name("Wireguard5").as_deref(), Some("nwg5"));
        assert_eq!(system_name("OpkgTun12").as_deref(), Some("opkgtun12"));
        assert_eq!(system_name("Proxy0").as_deref(), Some("t2s0"));
        assert_eq!(system_name("Bridge0"), None);
        assert_eq!(system_name("Wireguard"), None);
    }
}
