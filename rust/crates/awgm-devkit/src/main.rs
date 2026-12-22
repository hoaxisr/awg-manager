//! `awgm-devkit`: ядро dev-сборки с модулем из исходников против фейков роутера (`up`), хук
//! ndm руками (`hook`), принятые фейком записи (`ndms`). Только для разработки модулей.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use awgm_devkit::auth::FakeAuth;
use awgm_devkit::{FakeNdms, KN1810, Reply, SPOOL_FILE, push_hook_line};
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

const USAGE: &str = "usage: awgm-devkit up --module <имя> [--dir <каталог>] [--listen <addr>]
       awgm-devkit hook [--module <имя> | --dir <каталог>] <ifcreated|ifdestroyed|iflayerchanged|ifipchanged> <id> [ключ=значение…]
       awgm-devkit ndms [--module <имя> | --dir <каталог>]
       ключи hook: layer, level, address, system_name";

/// Учётная запись фейка `/auth`.
const LOGIN: &str = "admin";
const PASSWORD: &str = "keenetic-dev";
const DEFAULT_LISTEN: &str = "127.0.0.1:8090";
/// Файл запущенного `up` в его каталоге: адреса фейков для `hook` и `ndms`.
const UP_FILE: &str = ".up.json";
/// Замок каталога: держит работающий `up`. Файл не удаляется — замок на удалённом иноде
/// никого не исключает.
const LOCK_FILE: &str = ".up.lock";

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

fn default_dir(repo: &Path, name: &ModuleName) -> PathBuf {
    repo.join("rust/target/dev").join(name.as_str())
}

/// Путь от корня, абсолютный: ядру он уходит в `--sys-root` и `--module`, длину сокета
/// считаем на нём же.
fn absolute(p: &Path) -> Result<PathBuf, String> {
    std::path::absolute(p).map_err(|e| format!("{}: {e}", p.display()))
}

struct UpArgs {
    module: ModuleName,
    dir: Option<PathBuf>,
    listen: String,
}

fn parse_up(args: &[&str]) -> Option<UpArgs> {
    let (mut module, mut dir, mut listen) = (None, None, None);
    let mut it = args.iter();
    while let Some(&flag) = it.next() {
        let v = *it.next()?;
        match flag {
            "--module" if module.is_none() => module = Some(v.parse().ok()?),
            "--dir" if dir.is_none() => dir = Some(PathBuf::from(v)),
            "--listen" if listen.is_none() => listen = Some(v.to_owned()),
            _ => return None,
        }
    }
    Some(UpArgs { module: module?, dir, listen: listen.unwrap_or_else(|| DEFAULT_LISTEN.to_owned()) })
}

fn build_cmd(name: &ModuleName) -> String {
    format!("cargo build --manifest-path rust/Cargo.toml -p awgm-core -p awgm-mod-{name} --features awgm-core/dev")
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
    let bins = repo.join("rust/target/debug");
    let (core, module) = (bins.join("awgm-core"), bins.join(format!("awgm-mod-{name}")));
    for b in [&core, &module] {
        if !b.is_file() {
            return Err(format!("нет {}: соберите — {}", b.display(), build_cmd(name)));
        }
    }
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
    let stamped = awgm_proto::manifest::stamp(&bytes, VERSION).map_err(|e| format!("{}: {e}", src.manifest.display()))?;
    let mf = m.join("manifest.json");
    std::fs::write(&mf, stamped).map_err(|e| io(&mf, e))?;
    let link = m.join(src.module.file_name().expect("путь бинаря с именем"));
    match std::fs::remove_file(&link) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(&link, e)),
        _ => {}
    }
    std::os::unix::fs::symlink(&src.module, &link).map_err(|e| io(&link, e))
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

/// Вызов новой сессии `/auth`: 16 байт `/dev/urandom` в hex.
fn random_challenge() -> String {
    let mut b = [0u8; 16];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").expect("/dev/urandom"), &mut b).expect("/dev/urandom");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Фейки `up` (В1): RCI отдаёт `Bridge0` с `127.0.0.1` и `ip http port` фейка `/auth` в
/// running-config; созданные в RCI записи получают устройство и хук под `root`.
async fn start_fakes(root: PathBuf) -> (FakeNdms, FakeAuth) {
    let auth = FakeAuth::start(LOGIN, PASSWORD, random_challenge).await;
    let ndms = FakeNdms::start(KN1810).await;
    ndms.set_iface("Bridge0", json!({"address": "127.0.0.1"}));
    let rc = json!({"message": ["! $$$ Model: KN-1810", format!("ip http port {}", auth.addr().port()), "!"]}).to_string();
    // `Reply::Raw` — `&'static str`: строка одна на запуск фейков, утечка ограничена ею.
    ndms.get_rule("/rci/show/running-config", Reply::Raw(Box::leak(rc.into_boxed_str())));
    ndms.on_created(move |id| on_created(&root, id));
    (ndms, auth)
}

async fn up(repo: &Path, a: UpArgs) -> Result<(), String> {
    let name = &a.module;
    let dir = absolute(&a.dir.clone().unwrap_or_else(|| default_dir(repo, name)))?;
    // Отказы — до любых действий: ни каталогов, ни процессов.
    check_sock_len(&dir, name)?;
    let src = sources(repo, name)?;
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
    for d in [&data, &net] {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    prepare_module(&dir, &src)?;
    let (ndms, auth) = start_fakes(root.clone()).await;
    let r = run_core(&src, &a, &dir, ndms.addr(), auth.addr(), &up_file).await;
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
async fn run_core(src: &Sources, a: &UpArgs, dir: &Path, rci: SocketAddr, auth: SocketAddr, up_file: &Path) -> Result<(), String> {
    let mut term = signal(SignalKind::terminate()).map_err(|e| format!("SIGTERM: {e}"))?;
    let mut int = signal(SignalKind::interrupt()).map_err(|e| format!("SIGINT: {e}"))?;
    let module = format!("{}={}", a.module, dir.join("module").display());
    let mut child = tokio::process::Command::new(&src.core)
        .args(["serve", "--listen", &a.listen, "--rci", &rci.to_string(), "--module", &module])
        .arg("--data-dir")
        .arg(dir.join("data"))
        .arg("--sys-root")
        .arg(dir.join("root"))
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        // Отказ самого devkit посреди работы не оставляет ядро сиротой.
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("{}: {e}", src.core.display()))?;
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
                    log::out(format_args!("учётная запись: {LOGIN} / {PASSWORD}"));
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
        Err(format!("ядро отвергло --module: собрано без feature dev; соберите — {}", build_cmd(&a.module)))
    } else {
        Err(format!("ядро вышло: {st}"))
    }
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
            (default_dir(&repo_root()?, &name), rest)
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
    let [kind, id, pairs @ ..] = pos.as_slice() else { return Err(USAGE.to_owned()) };
    if !HOOK_KINDS.contains(kind) {
        return Err(USAGE.to_owned());
    }
    let (mut layer, mut level, mut address, mut sysname) = ("", "", "", system_name(id));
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
    if let Some(v) = [*id, &sysname, layer, level, address].into_iter().find(|v| v.contains(|c: char| c == '&' || c.is_control())) {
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

    fn hello() -> ModuleName {
        "hello".parse().unwrap()
    }

    fn up_args(dir: &Path) -> UpArgs {
        UpArgs { module: hello(), dir: Some(dir.to_owned()), listen: DEFAULT_LISTEN.to_owned() }
    }

    // В1. Мутация: порт фейка RCI вместо порта `/auth` в running-config → красный.
    #[tokio::test]
    async fn up_fake_rci_answers_auth_address() {
        let d = TmpDir::new("up-rci");
        let (ndms, auth) = start_fakes(d.join("root")).await;
        let (_, list) = http(ndms.addr(), "GET", "/rci/show/interface/", "").await.unwrap();
        let list: Value = serde_json::from_str(&list).unwrap();
        let bridge = list.as_object().unwrap().values().find(|e| e["id"] == "Bridge0").unwrap();
        assert_eq!(bridge["address"], "127.0.0.1");
        let (_, rc) = http(ndms.addr(), "GET", "/rci/show/running-config/", "").await.unwrap();
        let rc: Value = serde_json::from_str(&rc).unwrap();
        let port = auth.addr().port();
        assert!(rc["message"].as_array().unwrap().iter().any(|l| *l == format!("ip http port {port}")), "{rc}");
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
        let (ndms, _auth) = start_fakes(root.clone()).await;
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
        assert!(e.contains("без feature dev") && e.contains(&build_cmd(&hello())), "{e}");
    }

    // Мутация: чтение строками UTF-8 → первая строка обрывает чтение, `usage:` не увидена, красный.
    #[tokio::test]
    async fn up_reads_stderr_past_non_utf8() {
        let repo = fake_repo(true, true);
        stub_core(&repo, "printf '\\377\\nusage: x\\n' >&2\nexit 1");
        let e = up(&repo, up_args(&repo.join("dev"))).await.unwrap_err();
        assert!(e.contains("без feature dev"), "{e}");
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
        assert!(e.contains(&build_cmd(&hello())), "{e}");
        assert!(!dir.exists());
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
