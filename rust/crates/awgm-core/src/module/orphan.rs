//! Процесс модуля, переживший своё ядро (R009). Модуль держит POSIX-замок на `mod-<имя>.lock`:
//! ОС снимает его со смертью процесса, `F_GETLK` называет pid держателя, `F_SETLKW` ждёт конца
//! без опроса. Замок не наследуется: исполнители его не держат. В файле — pid лидера (он же
//! группа) и сессия: по ним снимается группа, чей лидер уже вышел.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use tokio::sync::oneshot;

use super::sup::kill;
use crate::log;

/// `fcntl` с замком на запись на весь файл; для `F_GETLK` — ответ ядра ОС.
fn fcntl_lock(fd: RawFd, op: libc::c_int) -> std::io::Result<libc::flock> {
    // SAFETY: `flock` — POD, нули — «весь файл от начала».
    let mut l: libc::flock = unsafe { std::mem::zeroed() };
    l.l_type = libc::F_WRLCK as _;
    l.l_whence = libc::SEEK_SET as _;
    // SAFETY: указатель на живую `l`; дескриптор открыт на время вызова (держит вызвавший).
    if unsafe { libc::fcntl(fd, op, &mut l) } < 0 { Err(std::io::Error::last_os_error()) } else { Ok(l) }
}

/// Живой процесс модуля, запущенный этим или прежним ядром.
pub(super) fn holder(path: &Path) -> Option<i32> {
    let f = File::open(path).ok()?;
    let l = fcntl_lock(f.as_raw_fd(), libc::F_GETLK).ok()?;
    (l.l_type != libc::F_UNLCK as libc::c_short).then_some(l.l_pid)
}

/// Завершается, когда держателя не стало. Ждёт отдельный поток, а не `spawn_blocking`:
/// неубиваемый процесс не должен держать выход рантайма.
pub(super) fn released(path: &Path) -> oneshot::Receiver<()> {
    let (tx, rx) = oneshot::channel();
    let f = OpenOptions::new().write(true).open(path);
    std::thread::spawn(move || {
        if let Ok(f) = f {
            while fcntl_lock(f.as_raw_fd(), libc::F_SETLKW).is_err_and(|e| e.kind() == std::io::ErrorKind::Interrupted) {}
        }
        // `f` закрыт — замок отпущен до ответа.
        let _ = tx.send(());
    });
    rx
}

/// Для `pre_exec`: процесс берёт замок до `exec` и держит до смерти. Звать, когда держателя
/// нет. Между `fork` и `exec` — только системные вызовы и запись чисел в буфер на стеке, без
/// аллокаций и замков.
pub(super) fn hold(path: &Path) -> std::io::Result<impl FnMut() -> std::io::Result<()> + Send + Sync + 'static> {
    let f = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    Ok(move || {
        fcntl_lock(f.as_raw_fd(), libc::F_SETLK)?;
        let mut buf = [0u8; 32];
        let mut w = &mut buf[..];
        // SAFETY: getpid(2) и getsid(2) без указателей.
        let (pid, sid) = unsafe { (libc::getpid(), libc::getsid(0)) };
        write!(w, "{pid} {sid}")?;
        let n = 32 - w.len();
        (&f).write_all(&buf[..n])?;
        // Дескриптор остаётся открытым после `exec`: его закрытие сняло бы замок.
        // SAFETY: дескриптор открыт (`f`), указателей нет.
        if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_SETFD, 0) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    })
}

/// Группа без лидера: исполнители, пережившие и ядро, и модуль. Сессия — та, в которой их
/// запустило прежнее ядро; жив процесс с номером лидера — номер выдан заново, группа чужая.
pub(super) fn sweep(path: &Path) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let mut it = text.split(' ').map(str::parse::<i32>);
    let (Some(Ok(pid)), Some(Ok(sid))) = (it.next(), it.next()) else { return };
    if pid <= 1 || Path::new(&format!("/proc/{pid}")).exists() {
        return;
    }
    let Ok(procs) = std::fs::read_dir("/proc") else { return };
    let ours = procs.flatten().any(|e| {
        std::fs::read_to_string(e.path().join("stat")).is_ok_and(|s| group_session(&s) == Some((pid, sid)))
    });
    if ours {
        log::warn(format_args!("{}: снята группа процессов {pid}, оставшаяся от прежнего ядра", path.display()));
        kill(-pid, libc::SIGKILL);
    }
}

/// `pgrp` и `session` из `/proc/<pid>/stat`; имя процесса может содержать скобки и пробелы.
fn group_session(stat: &str) -> Option<(i32, i32)> {
    let mut f = stat.rsplit_once(')')?.1.split_whitespace().skip(2);
    Some((f.next()?.parse().ok()?, f.next()?.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Мутация: `split_once(')')` → имя со скобкой сдвигает поля, красный.
    #[test]
    fn group_session_skips_odd_name() {
        assert_eq!(group_session("12 (a) b 1) S 1 10 7 0 -1"), Some((10, 7)));
        assert_eq!(group_session("12 (a"), None);
    }
}
