//! Сценарий обновления (B32): `awgm-core self-update` ставит скачанный пакет. Его запускает ядро в своём сеансе
//! и под `update.lock`, а `prerm` пакета это ядро останавливает: сценарий его переживает, итог оставляет в
//! `update.json`. Успех — версия программы на диске: `opkg` отвечает 0, и ничего не поставив.
//!
//! Программа, из которой он идёт, — `/opt/bin/awgm-core` прежней версии: `opkg` заменяет файл, а не пишет поверх
//! (`scripts/lib/opkg-self.sh`), копия не нужна.

use std::fs::File;
use std::io;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use awgm_proto::RUN_DIR;
use awgm_proto::error::Code;
use awgm_proto::opkg::{BOUND, GRACE};
use tokio::process::Command;
use tokio::time::{sleep, timeout};

use super::outcome::{self, Hint, OUTPUT_FILE, Outcome, Stage};
use crate::args::under;
use crate::cli::USAGE;
use crate::run::leftovers::{CORE_BIN, INIT};
use crate::run::supervise::{DEV_LOG, KILL_BOUND};
use crate::sys::clock::unix_now;
use crate::sys::exec::{self, Cmd, EXEC_TIMEOUT};
use crate::sys::process::{ended, kill};
use crate::sys::syslog::{Level, Syslog};
use crate::sys::tmpfs;

const OPKG: &str = "/opt/bin/opkg";

/// Сроки команды: сама, после SIGINT, после SIGKILL.
struct Limits {
    bound: Duration,
    grace: Duration,
    kill: Duration,
}

/// Внутренняя команда: её зовёт ядро.
pub fn run(args: &[&str]) -> Result<(), String> {
    let (version, ipk, root) = match args {
        ["--version", v, "--ipk", f] => (v, f, "/"),
        ["--version", v, "--ipk", f, "--sys-root", root] => (v, f, *root),
        _ => return Err(USAGE.to_owned()),
    };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(apply(Path::new(root), version, Path::new(ipk), &Limits { bound: BOUND, grace: GRACE, kill: KILL_BOUND }));
    Ok(())
}

async fn apply(root: &Path, version: &str, ipk: &Path, limits: &Limits) {
    let run = under(root, RUN_DIR);
    let output = run.join(OUTPUT_FILE);
    // Исход не важен: в нём число недоступных репозиториев, а нужен из них, может быть, ни один.
    let update = opkg(root, &output, &[Path::new("update")], limits).await;
    let install = opkg(root, &output, &[Path::new("install"), ipk], limits).await;
    let got = installed(root).await;
    let o = judge(version, got.as_deref(), &update, &install);

    // Раньше запуска ядра: оно читает итог на старте.
    let written = outcome::write(&run, &o);
    let log = Syslog::open(&under(root, DEV_LOG)).ok();
    let say = |level, text: &str| {
        if let Some(log) = &log {
            let _ = log.send(std::process::id(), level, text);
        }
    };
    if let Err(e) = written {
        say(Level::Error, &format!("итог обновления не записан: {e}"));
    }
    match &o.message {
        None => say(Level::Info, &format!("AWG Manager обновлён до {version}")),
        Some(m) => say(Level::Error, &format!("обновление до {version} не удалось: {}", std::iter::once(m).chain(&o.errors).map(String::as_str).collect::<Vec<_>>().join("; "))),
    }
    // Прерванный `opkg` бросает пакет между `prerm` и `postinst`: новая программа на месте, а служба не запущена.
    // Работающему ядру `start` не мешает.
    if !o.ok || install.code() != Some(0) {
        let mut start = Command::new(under(root, INIT));
        start.arg("start").stdout(Stdio::null()).stderr(Stdio::null());
        match command(&mut start, limits).await {
            Ok((Some(s), _)) if s.success() => {}
            Ok((s, _)) => say(Level::Error, &format!("{INIT} start: {}", ended(s))),
            Err(e) => say(Level::Error, &format!("{INIT} start: {e}")),
        }
    }
    for p in [ipk, &output] {
        if let Err(e) = tmpfs::remove(p) {
            say(Level::Warn, &format!("{}: {e}", p.display()));
        }
    }
}

/// Законченная команда `opkg`.
struct Done {
    /// Запустить не удалось — `Err`.
    status: io::Result<Option<ExitStatus>>,
    /// Не уложилась в срок и снята.
    cut: bool,
    output: String,
}

impl Done {
    fn code(&self) -> Option<i32> {
        self.status.as_ref().ok()?.as_ref()?.code()
    }
}

/// Вывод — в файл, а не в трубу: служба, запущенная из `postinst`, держала бы трубу открытой.
async fn opkg(root: &Path, output: &Path, args: &[&Path], limits: &Limits) -> Done {
    let started = async {
        let out = File::create(output)?;
        let mut cmd = Command::new(under(root, OPKG));
        cmd.args(args).stdout(out.try_clone()?).stderr(out);
        command(&mut cmd, limits).await
    };
    let (status, cut) = match started.await {
        Ok((status, cut)) => (Ok(status), cut),
        Err(e) => (Err(e), false),
    };
    let output = std::fs::read(output).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    Done { status, cut, output }
}

/// Команда со сроком в своей группе: SIGINT, затем SIGKILL достаются и сценариям пакета. `None` — не кончилась и
/// после SIGKILL; `true` — снята.
async fn command(cmd: &mut Command, limits: &Limits) -> io::Result<(Option<ExitStatus>, bool)> {
    // Игнорирование SIGINT наследуется через `exec`, и сценарии пакета сигнала не заметили бы.
    // SAFETY: между `fork` и `exec` — только signal(2).
    unsafe {
        cmd.pre_exec(|| if libc::signal(libc::SIGINT, libc::SIG_DFL) == libc::SIG_ERR { Err(io::Error::last_os_error()) } else { Ok(()) });
    }
    let mut child = cmd.stdin(Stdio::null()).process_group(0).spawn()?;
    // Не дождались — номер ещё занят этим процессом.
    let group = child.id().map_or(0, |pid| -(pid as i32));
    if let Ok(s) = timeout(limits.bound, child.wait()).await {
        return Ok((Some(s?), false));
    }
    for (sig, wait) in [(libc::SIGINT, limits.grace), (libc::SIGKILL, limits.kill)] {
        kill(group, sig);
        if let Ok(s) = timeout(wait, child.wait()).await {
            return Ok((Some(s?), true));
        }
    }
    Ok((None, true))
}

/// Версия программы на диске; `Err` — почему её не узнать.
async fn installed(root: &Path) -> Result<String, String> {
    let cmd = Cmd { program: CORE_BIN, args: vec!["--version".into()], stdin: None };
    let mut got = String::new();
    exec::stream(&under(root, CORE_BIN), &cmd, sleep(EXEC_TIMEOUT), |l| got = l.to_owned()).await.map_err(|e| e.to_string())?;
    Ok(got)
}

fn judge(version: &str, got: Result<&str, &String>, update: &Done, install: &Done) -> Outcome {
    let at = unix_now();
    if got == Ok(version) {
        return Outcome { opkg_code: install.code(), ..Outcome::done(version, at) };
    }
    let errors = outcome::collected(&install.output);
    // Репозитории виноваты, только когда `opkg` искал в них зависимость.
    let sought = || errors.iter().any(|e| e.contains("dependenc")).then(|| outcome::hint(&update.output)).flatten();
    let hint = outcome::hint(&install.output).or_else(sought);
    let code = match hint {
        Some(Hint::Space) => Code::NoSpace,
        Some(Hint::Dns) => Code::DownloadFailed,
        Some(Hint::Lock) | None => Code::Internal,
    };
    let why = match &install.status {
        Err(e) => format!("не запущен: {e}"),
        Ok(_) if install.cut => "не закончился в срок и снят".to_owned(),
        Ok(s) => match got {
            Ok(v) => format!("{}, версия осталась {v}", ended(*s)),
            Err(e) => format!("{}, {e}", ended(*s)),
        },
    };
    Outcome { hint, opkg_code: install.code(), errors, ..Outcome::failed(version, at, Stage::Install, code, format!("opkg install: {why}")) }
}

#[cfg(test)]
#[path = "apply_tests.rs"]
mod tests;
