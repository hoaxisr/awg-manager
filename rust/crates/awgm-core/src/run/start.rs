//! `awgm-core start` (B10): запускает надзор и ждёт от него одного ответа. Возврат 0 — ядро взяло
//! замки групп либо уже работает; иначе — причина, а ни надзора, ни ядра не осталось.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::notify::{Started, Up};
use crate::args::{CommonArgs, parse_common};
use crate::cli::USAGE;
use crate::sys::process::ended;

/// `PATH` надзора, когда вызвавший его не задал.
const PATH: &str = "/opt/sbin:/opt/bin:/usr/sbin:/usr/bin:/sbin:/bin";

pub fn run(args: &[&str]) -> Result<(), String> {
    let a = parse_common(args).ok_or_else(|| USAGE.to_owned())?;
    let out = match launch(&a)? {
        // Адрес домашней сети ядро узнаёт позже, из списка интерфейсов роутера.
        Up::New { port } => format!("AWG Manager запущен: http://127.0.0.1:{port}\nАдреса в домашней сети покажет awgm-core status"),
        Up::Already => "AWG Manager уже работает".to_owned(),
    };
    // Вывод могли закрыть: ядро уже работает, это не отказ.
    let _ = writeln!(std::io::stdout(), "{out}");
    Ok(())
}

fn launch(a: &CommonArgs) -> Started {
    let err = |e: std::io::Error| format!("запуск надзора: {e}");
    let exe = std::env::current_exe().map_err(err)?;
    // Рабочий каталог надзора — другой.
    let full = |p: &Path| -> Result<PathBuf, String> { std::path::absolute(p).map_err(err) };
    keep_own_fds().map_err(err)?;
    let mut cmd = Command::new(&exe);
    cmd.arg("supervise").arg("--data-dir").arg(full(&a.data_dir)?).arg("--sys-root").arg(full(&a.sys_root)?);
    if let Some(rci) = a.rci {
        cmd.args(["--rci", &rci.to_string()]);
    }
    // Одно и то же окружение, кто бы ни звал: ndm при загрузке, opkg или SSH. Свои `PATH` и `TZ`
    // ставит init-скрипт (B14); прочее (LD_LIBRARY_PATH, переменные opkg и ssh) дальше не идёт.
    // Каталог — `/`: чужой нельзя было бы ни удалить, ни отмонтировать.
    cmd.env_clear().env("PATH", std::env::var_os("PATH").unwrap_or_else(|| PATH.into()));
    if let Some(tz) = std::env::var_os("TZ") {
        cmd.env("TZ", tz);
    }
    cmd.current_dir("/").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    // SAFETY: `detach` пригоден между `fork` и `exec`: только системные вызовы.
    unsafe { cmd.pre_exec(detach) };
    let mut child = cmd.spawn().map_err(err)?;
    let mut line = String::new();
    if let Some(out) = child.stdout.take() {
        // Срок держит надзор (`START_BOUND`); он умер — конец файла.
        let _ = BufReader::new(out).read_line(&mut line);
    }
    let said: Option<Started> = serde_json::from_str(&line).ok();
    if let Some(Ok(up @ Up::New { .. })) = said {
        return Ok(up);
    }
    // Надзор выходит сразу после ответа: с возвратом `start` его замок свободен.
    let status = child.wait().ok();
    said.unwrap_or_else(|| Err(format!("надзор за ядром не ответил: {}", ended(status))))
}

/// Свой сеанс — смерть вызвавшего и его группы надзора не касается, управляющего терминала (а с ним
/// и SIGHUP) нет. Остальное — к умолчанию: вызвавший мог закрыть сигнал маской или `trap ''`, и ядро не
/// услышало бы SIGTERM; `std` наследует и то и другое.
pub fn detach() -> std::io::Result<()> {
    // SAFETY: системные вызовы без чужой памяти; `set` — живая локальная переменная. SIGKILL и
    // SIGSTOP `signal` отвергает — и не нужно.
    unsafe {
        if libc::setsid() < 0 {
            return Err(std::io::Error::last_os_error());
        }
        libc::umask(0o022);
        for sig in 1..32 {
            libc::signal(sig, libc::SIG_DFL);
        }
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        if libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut()) < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Всё, что открыл вызвавший, кроме stdin/stdout/stderr (их заменяет `launch`), надзору не достаётся:
/// иначе труба или замок opkg остались бы занятыми до смерти ядра.
fn keep_own_fds() -> std::io::Result<()> {
    for e in std::fs::read_dir("/proc/self/fd")? {
        let name = e?.file_name();
        if let Some(fd) = name.to_str().and_then(|n| n.parse::<i32>().ok()).filter(|fd| *fd > 2) {
            // SAFETY: fcntl(2) без указателей; на закрытом номере — EBADF.
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
    }
    Ok(())
}
