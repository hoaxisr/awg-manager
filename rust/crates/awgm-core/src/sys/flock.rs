//! POSIX-замок (`fcntl`, не `flock(2)`) на файле: ОС снимает его со смертью процесса, `F_GETLK`
//! называет pid держателя, `F_SETLKW` ждёт конца без опроса. Замок не наследуется. Закрытие любого
//! дескриптора файла держателем замок снимает: своего файла держатель больше не открывает.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use tokio::sync::oneshot;

/// `fcntl` с замком на запись на весь файл; для `F_GETLK` — ответ ядра ОС.
fn fcntl_lock(fd: RawFd, op: libc::c_int) -> std::io::Result<libc::flock> {
    // SAFETY: `flock` — POD, нули — «весь файл от начала».
    let mut l: libc::flock = unsafe { std::mem::zeroed() };
    l.l_type = libc::F_WRLCK as _;
    l.l_whence = libc::SEEK_SET as _;
    // SAFETY: указатель на живую `l`; дескриптор открыт на время вызова (держит вызвавший).
    if unsafe { libc::fcntl(fd, op, &mut l) } < 0 { Err(std::io::Error::last_os_error()) } else { Ok(l) }
}

/// Pid живого держателя замка. Номер вне 2.. (замок другого рода
/// или из чужого пространства pid) — держатель есть, но слать ему сигнал нельзя. Файла нет —
/// нет и держателя; любой другой отказ о держателе ничего не говорит.
pub(crate) fn holder(path: &Path) -> std::io::Result<Option<i32>> {
    let f = match File::open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        f => f?,
    };
    let l = fcntl_lock(f.as_raw_fd(), libc::F_GETLK)?;
    Ok((l.l_type != libc::F_UNLCK as libc::c_short).then_some(l.l_pid))
}

/// Завершается, когда держателя не стало (или ОС отказала в ожидании: решает `holder`). Файл
/// открывается до возврата, а не в потоке: позже по этому пути может лежать замок уже нового
/// процесса. Ждёт отдельный поток, а не `spawn_blocking`: неубиваемый процесс не должен держать
/// выход рантайма.
pub(crate) fn released(path: &Path) -> std::io::Result<oneshot::Receiver<()>> {
    let (tx, rx) = oneshot::channel();
    let f = OpenOptions::new().write(true).open(path)?;
    std::thread::Builder::new().spawn(move || {
        while fcntl_lock(f.as_raw_fd(), libc::F_SETLKW).is_err_and(|e| e.kind() == ErrorKind::Interrupted) {}
        // Замок отпущен до ответа.
        drop(f);
        let _ = tx.send(());
    })?;
    Ok(rx)
}

/// Замок этого процесса — до смерти или закрытия возвращённого файла; `None` — держит другой. Файл
/// не удаляется: у двух взявших разом он один, и замок получит один.
pub(crate) fn take(path: &Path) -> std::io::Result<Option<File>> {
    let f = OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(path)?;
    match fcntl_lock(f.as_raw_fd(), libc::F_SETLK) {
        Ok(_) => Ok(Some(f)),
        Err(e) if matches!(e.raw_os_error(), Some(libc::EAGAIN | libc::EACCES)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Для `pre_exec`: процесс берёт замок до `exec` и держит до смерти; в файле — его pid и
/// сессия. Звать, когда держателя нет: файл всегда новый. Прежний ещё может быть открыт у ядра (`released`), потомок
/// унаследует дескриптор, и его закрытие в `exec` сняло бы замок, будь файл тем же. Между
/// `fork` и `exec` — только системные вызовы и запись чисел в буфер на стеке, без аллокаций и
/// замков.
pub(crate) fn hold(path: &Path) -> std::io::Result<impl FnMut() -> std::io::Result<()> + Send + Sync + 'static> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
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
