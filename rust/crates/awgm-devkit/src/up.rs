//! Команда `up`: ядро из рабочего дерева с фейками роутера.

use super::*;

/// Откуда у ядра модули.
pub(super) enum What {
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

pub(super) struct UpArgs {
    pub(super) what: What,
    pub(super) dir: Option<PathBuf>,
    pub(super) listen: String,
    pub(super) auth: Scheme,
}

pub(super) fn parse_up(args: &[&str]) -> Option<UpArgs> {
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
pub(super) fn build_cmd(bin: &str) -> String {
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
pub(super) fn lock_dir(dir: &Path) -> Result<std::fs::File, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let p = dir.join(LOCK_FILE);
    let f = std::fs::OpenOptions::new().create(true).append(true).open(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    f.try_lock().map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => format!("{}: каталог занят другим `awgm-devkit up`; задайте свой: --dir", dir.display()),
        std::fs::TryLockError::Error(e) => format!("{}: {e}", p.display()),
    })?;
    Ok(f)
}

/// `<dir>/module`: манифест с `contract` (В2, `stamp`) и ссылка на бинарь модуля.
fn prepare_module(dir: &Path, src: &Sources) -> Result<(), String> {
    let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let m = dir.join("module");
    std::fs::create_dir_all(&m).map_err(|e| io(&m, e))?;
    let bytes = std::fs::read(&src.manifest).map_err(|e| io(&src.manifest, e))?;
    let stamped = manifest::stamp(&bytes).map_err(|e| format!("{}: {e}", src.manifest.display()))?;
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
pub(super) fn system_name(id: &str) -> Option<String> {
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
pub(super) fn spool_file(root: &Path) -> PathBuf {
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
/// находит, где проверять пароль; имя KeenDNS — `devkit.keenetic.pro`; созданные в RCI записи получают устройство и хук под `root`.
pub(super) async fn start_fakes(root: PathBuf, scheme: Scheme) -> (FakeNdms, FakeAuth) {
    let auth = FakeAuth::start(LOGIN, PASSWORD, scheme, AuthSeed { challenge: random_challenge, salt: random_bytes(), nonce: random_bytes }).await;
    let ndms = FakeNdms::start(KN1810).await;
    ndms.set_iface("Bridge0", json!({"address": "127.0.0.1"}));
    // Форма — KN-1810, 5.2.
    let http = json!({
        "port": auth.addr().port(),
        "security-level": {"public": true},
        "lockout-policy": {"enable": true, "threshold": 5, "duration": 15, "observation-window": 3},
    });
    ndms.ip_http(http.as_object().unwrap().clone());
    ndms.ndns(Some(("devkit", "keenetic.pro")));
    ndms.on_created(move |id| on_created(&root, id));
    (ndms, auth)
}

pub(super) async fn up(repo: &Path, a: UpArgs) -> Result<(), String> {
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
    let modules = root.join(MODULES_DIR.trim_start_matches('/'));
    let ui = root.join(UI_DIR.trim_start_matches('/'));
    for d in [&data, &net, modules.parent().expect("путь с каталогом"), ui.parent().expect("путь с каталогом")] {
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
            // Ядро из рабочего дерева (dev) берёт список отсюда, а не с сервера: архивы — свои, сеть не нужна.
            let list = root.join(catalog::FILE);
            std::fs::write(&list, to_json(catalog)).map_err(|e| format!("{}: {e}", list.display()))?;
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
    let (mut dev, mut rejected, mut signalled, mut fail) = (false, false, false, None);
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
                dev |= l.contains(DEV_MARKER);
                if let Some(listen) = l.strip_prefix("I HTTP: ") {
                    // Ядро выпуска работало бы со списком с сервера: остановить.
                    if matches!(a.what, What::Release(_)) && !dev {
                        fail = Some(not_dev("каталог архивов", &a.what));
                        signalled = term_core(pid);
                        continue;
                    }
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
pub(super) fn parse_target<'a>(args: &[&'a str]) -> Result<(PathBuf, Vec<&'a str>), String> {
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
pub(super) fn read_up(dir: &Path) -> Result<Value, String> {
    let p = dir.join(UP_FILE);
    let b = std::fs::read(&p).map_err(|e| format!("{}: {e} — `awgm-devkit up` с этим каталогом не запущен?", p.display()))?;
    serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", p.display()))
}
