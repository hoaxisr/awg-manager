//! POSIX-замок (`fcntl`, не `flock(2)`) на файле: ОС снимает его со смертью процесса, `F_GETLK`
//! называет pid держателя, `F_SETLKW` ждёт конца без опроса. Замок не наследуется. Закрытие любого
//! дескриптора файла держателем замок снимает: своего файла держатель больше не открывает.
//!
//! Держатель занимает файл целиком, а смотрят только на `HELD`: ждущий получает его на чтение, держателем
//! не выглядит и другим ждущим не мешает. Берущие спорят за `CLAIM`, которого ждущие не касаются, — отказ
//! там всегда от держателя, а не от ждущего.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use tokio::sync::oneshot;

/// Начало и длина участка; длина 0 — до конца файла, каким бы он ни стал.
type Span = (libc::off_t, libc::off_t);
const CLAIM: Span = (0, 1);
const HELD: Span = (1, 0);
const WHOLE: Span = (0, 0);

/// `fcntl` с замком `kind` на участок файла; для `F_GETLK` — ответ ядра ОС.
fn fcntl_lock(fd: RawFd, op: libc::c_int, kind: libc::c_int, (start, len): Span) -> std::io::Result<libc::flock> {
    // SAFETY: `flock` — POD, нули для него годны.
    let mut l: libc::flock = unsafe { std::mem::zeroed() };
    l.l_type = kind as _;
    l.l_whence = libc::SEEK_SET as _;
    (l.l_start, l.l_len) = (start, len);
    // SAFETY: указатель на живую `l`; дескриптор открыт на время вызова (держит вызвавший).
    if unsafe { libc::fcntl(fd, op, &mut l) } < 0 { Err(std::io::Error::last_os_error()) } else { Ok(l) }
}

/// `HELD`, когда его отпустят.
fn wait(fd: RawFd, kind: libc::c_int) -> std::io::Result<()> {
    loop {
        match fcntl_lock(fd, libc::F_SETLKW, kind, HELD) {
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            r => return r.map(drop),
        }
    }
}

/// Ждёт конца держателя; сам на миг становится читателем.
fn gone(fd: RawFd) -> std::io::Result<()> {
    wait(fd, libc::F_RDLCK)
}

/// Pid живого держателя замка. Номер вне 2.. (замок другого рода
/// или из чужого пространства pid) — держатель есть, но слать ему сигнал нельзя. Файла нет —
/// нет и держателя; любой другой отказ о держателе ничего не говорит.
pub fn holder(path: &Path) -> std::io::Result<Option<i32>> {
    let f = match File::open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        f => f?,
    };
    let l = fcntl_lock(f.as_raw_fd(), libc::F_GETLK, libc::F_RDLCK, HELD)?;
    Ok((l.l_type != libc::F_UNLCK as libc::c_short).then_some(l.l_pid))
}

/// Завершается, когда держателя не стало (или ОС отказала в ожидании: решает `holder`). Файл
/// открывается до возврата, а не в потоке: позже по этому пути может лежать замок уже нового
/// процесса. Ждёт отдельный поток, а не `spawn_blocking`: неубиваемый процесс не должен держать
/// выход рантайма.
pub fn released(path: &Path) -> std::io::Result<oneshot::Receiver<()>> {
    let (tx, rx) = oneshot::channel();
    let f = OpenOptions::new().read(true).write(true).open(path)?;
    std::thread::Builder::new().spawn(move || {
        let _ = gone(f.as_raw_fd());
        // Замок отпущен до ответа.
        drop(f);
        let _ = tx.send(());
    })?;
    Ok(rx)
}

/// Замок этого процесса — до смерти или закрытия возвращённого файла; `None` — держит другой. Файл
/// не удаляется: у двух взявших разом он один, и замок получит один. `HELD` ждут: с `CLAIM` в руках мешать
/// может только `released`, а он отпускает сразу.
pub fn take(path: &Path) -> std::io::Result<Option<File>> {
    let f = OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(path)?;
    match fcntl_lock(f.as_raw_fd(), libc::F_SETLK, libc::F_WRLCK, CLAIM) {
        Ok(_) => wait(f.as_raw_fd(), libc::F_WRLCK).map(|()| Some(f)),
        Err(e) if matches!(e.raw_os_error(), Some(libc::EAGAIN | libc::EACCES)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Для `pre_exec`: процесс берёт замок до `exec` и держит до смерти; в файле — его pid и
/// сессия. Звать, когда держателя нет: файл всегда новый. Прежний ещё может быть открыт у ядра (`released`), потомок
/// унаследует дескриптор, и его закрытие в `exec` сняло бы замок, будь файл тем же. Между
/// `fork` и `exec` — только системные вызовы и запись чисел в буфер на стеке, без аллокаций и
/// замков.
pub fn hold(path: &Path) -> std::io::Result<impl FnMut() -> std::io::Result<()> + Send + Sync + 'static> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let f = above_script_fds(&OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?)?;
    Ok(move || {
        fcntl_lock(f.as_raw_fd(), libc::F_SETLK, libc::F_WRLCK, WHOLE)?;
        let mut buf = [0u8; 32];
        let mut w = &mut buf[..];
        // SAFETY: getpid(2) и getsid(2) без указателей.
        let (pid, sid) = unsafe { (libc::getpid(), libc::getsid(0)) };
        write!(w, "{pid} {sid}")?;
        let n = 32 - w.len();
        (&f).write_all(&buf[..n])?;
        keep(f.as_raw_fd())
    })
}

/// Копия с номером от 10: номера до 9 сценарий оболочки занимает сам (`exec 3>файл`) и закрыл бы замок вместе
/// с дескриптором.
fn above_script_fds(f: &File) -> std::io::Result<File> {
    // SAFETY: дескриптор открыт на время вызова (держит `f`), указателей нет.
    let fd = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 10) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: дескриптор только что создан и больше ничей.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// Дескриптор остаётся открытым после `exec`: его закрытие сняло бы замок.
fn keep(fd: RawFd) -> std::io::Result<()> {
    // SAFETY: дескриптор открыт на время вызова (держит вызвавший), указателей нет.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    use awgm_devkit::TmpDir;

    use super::*;

    /// Очередь к замку этого файла не пуста («1: -> POSIX … <устройство>:<inode> …»).
    fn queued(path: &Path) -> bool {
        let ino = format!(":{} ", std::fs::metadata(path).unwrap().ino());
        std::fs::read_to_string("/proc/locks").unwrap().lines().any(|l| l.contains("-> ") && l.contains(&ino))
    }

    // Держатель — сценарий, занявший все номера, какие ему доступны. Мутация: замок в первом свободном
    // дескрипторе → держателя нет — красный (прогон одного этого теста).
    #[test]
    fn flock_survives_script_redirections() {
        let d = TmpDir::new("flock-fds");
        let path = d.join("x.lock");
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "exec 3>&- 4>&- 5>&- 6>&- 7>&- 8>&- 9>&-; echo; read -r _"]).stdin(Stdio::piped()).stdout(Stdio::piped());
        // SAFETY: `hold` пригоден между `fork` и `exec`.
        unsafe { cmd.pre_exec(hold(&path).unwrap()) };
        let mut script = cmd.spawn().unwrap();
        script.stdout.take().unwrap().read_exact(&mut [0]).unwrap();
        let found = holder(&path).unwrap();
        drop(script.stdin.take());
        script.wait().unwrap();
        assert_eq!(found, Some(script.id() as i32));
    }

    // Ждущий, застывший с замком в руках (`released` держит его миг): держателем не назван, `start` ждёт его, а
    // не отвечает «уже работает». Мутации: `gone` ждёт замком на запись → назван его pid; `take` берёт файл
    // целиком без ожидания → «занято»; `HELD` не ждут или не берут → ответ раньше конца ждущего — красный.
    #[test]
    fn flock_waiter_is_neither_holder_nor_obstacle() {
        let d = TmpDir::new("flock");
        let path = d.file("x.lock", "");
        let f = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let mut cmd = Command::new("cat");
        // Живёт, пока открыт его stdin: упавший тест его не оставит.
        cmd.stdin(Stdio::piped());
        // SAFETY: между `fork` и `exec` — только fcntl(2).
        unsafe { cmd.pre_exec(move || gone(f.as_raw_fd()).and_then(|()| keep(f.as_raw_fd()))) };
        let mut waiter = cmd.spawn().unwrap();
        assert_eq!(holder(&path).unwrap(), None);
        let p = path.clone();
        let taker = std::thread::spawn(move || take(&p));
        while !queued(&path) {
            assert!(!taker.is_finished(), "{:?}", taker.join());
            std::thread::yield_now();
        }
        waiter.kill().unwrap();
        waiter.wait().unwrap();
        assert!(taker.join().unwrap().unwrap().is_some());
    }
}
