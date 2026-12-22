//! Процесс модуля, переживший своё ядро (R009). Модуль держит POSIX-замок на `mod-<имя>.lock`:
//! ОС снимает его со смертью процесса, `F_GETLK` называет pid держателя, `F_SETLKW` ждёт конца
//! без опроса. Замок не наследуется: исполнители его не держат. В файле — pid лидера (он же
//! группа) и сессия: по ним снимается группа, чей лидер уже вышел.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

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

/// Поток, ждущий конца держателя (`released`), и его файл.
struct Waiter {
    path: PathBuf,
    file: Arc<File>,
    thread: JoinHandle<()>,
}

/// Ожидания, не снятые `settle`. Одни на процесс, как и таблица дескрипторов, которую
/// унаследует любой его потомок.
static WAITERS: Mutex<Vec<Waiter>> = Mutex::new(Vec::new());

fn waiters() -> MutexGuard<'static, Vec<Waiter>> {
    WAITERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Живой процесс модуля, запущенный этим или прежним ядром, — и тот, чей файл замка уже удалён,
/// если его конца ещё ждут. Номер вне 2.. (замок другого рода или из чужого пространства pid) —
/// держатель есть, но слать ему сигнал нельзя.
pub(super) fn holder(path: &Path) -> Option<i32> {
    let held = |f: &File| {
        let l = fcntl_lock(f.as_raw_fd(), libc::F_GETLK).ok()?;
        (l.l_type != libc::F_UNLCK as libc::c_short).then_some(l.l_pid)
    };
    File::open(path).ok().and_then(|f| held(&f)).or_else(|| waiters().iter().filter(|w| w.path == path).find_map(|w| held(&w.file)))
}

/// Завершается, когда держателя не стало. Ждёт отдельный поток, а не `spawn_blocking`:
/// неубиваемый процесс не должен держать выход рантайма.
pub(super) fn released(path: &Path) -> oneshot::Receiver<()> {
    let (tx, rx) = oneshot::channel();
    // Файла нет — ждать нечего: `tx` брошен, ожидание кончено.
    if let Ok(f) = OpenOptions::new().write(true).open(path) {
        let file = Arc::new(f);
        let f = file.clone();
        let thread = std::thread::spawn(move || {
            while fcntl_lock(f.as_raw_fd(), libc::F_SETLKW).is_err_and(|e| e.kind() == std::io::ErrorKind::Interrupted) {}
            let _ = tx.send(());
        });
        waiters().push(Waiter { path: path.to_owned(), file, thread });
    }
    rx
}

/// Конец потоков `released` этого файла и закрытие их дескрипторов. Потомок унаследовал бы
/// дескриптор, а закрытие его в `exec` сняло бы замок, взятый потомком на том же файле. Звать,
/// когда держателя нет (`holder`): замок свободен, и поток кончается сразу, без срока.
pub(super) fn settle(path: &Path) {
    let done: Vec<Waiter> = waiters().extract_if(.., |w| w.path == path).collect();
    for w in done {
        let _ = w.thread.join();
    }
}

/// Для `pre_exec`: процесс берёт замок до `exec` и держит до смерти. Звать, когда держателя
/// нет: сначала кончаются ожидания прежнего (`settle`). Между `fork` и `exec` — только системные
/// вызовы и запись чисел в буфер на стеке, без аллокаций и замков.
pub(super) fn hold(path: &Path) -> std::io::Result<impl FnMut() -> std::io::Result<()> + Send + Sync + 'static> {
    settle(path);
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

/// Группа без лидера: исполнители, пережившие и ядро, и модуль.
pub(super) fn sweep(path: &Path) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    if let Some(pid) = left_group(Path::new("/proc"), &text) {
        log::warn(format_args!("{}: снята группа процессов {pid}, оставшаяся от прежнего ядра", path.display()));
        kill(-pid, libc::SIGKILL);
    }
}

/// Группа из файла замка, если она наша: сессия — та, в которой её запустило прежнее ядро, а
/// лидера нет (или он зомби). Живой процесс с номером лидера — номер выдан заново, группа чужая.
fn left_group(proc: &Path, text: &str) -> Option<i32> {
    let (pid, sid) = text.split_once(' ')?;
    let (pid, sid): (i32, i32) = (pid.parse().ok()?, sid.parse().ok()?);
    let stat = |p: &Path| std::fs::read_to_string(p.join("stat")).ok().and_then(|s| state_group_session(&s));
    if pid <= 1 || stat(&proc.join(pid.to_string())).is_some_and(|(state, ..)| state != 'Z') {
        return None;
    }
    let ours = std::fs::read_dir(proc).ok()?.flatten().any(|e| stat(&e.path()).is_some_and(|(_, g, s)| (g, s) == (pid, sid)));
    ours.then_some(pid)
}

/// Состояние, `pgrp` и `session` из `/proc/<pid>/stat`; имя процесса может содержать скобки и
/// пробелы.
fn state_group_session(stat: &str) -> Option<(char, i32, i32)> {
    let mut f = stat.rsplit_once(')')?.1.split_whitespace();
    let state = f.next()?.chars().next()?;
    Some((state, f.nth(1)?.parse().ok()?, f.next()?.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Мутация: `split_once(')')` → имя со скобкой сдвигает поля, красный.
    #[test]
    fn state_group_session_skips_odd_name() {
        assert_eq!(state_group_session("12 (a) b 1) S 1 10 7 0 -1"), Some(('S', 10, 7)));
        assert_eq!(state_group_session("12 (a"), None);
    }

    // SIGKILL — только своей группе. Мутации: без сверки сессии, без проверки живого лидера,
    // без исключения для зомби, без `pid <= 1` — красный.
    #[test]
    fn left_group_only_ours() {
        let d = crate::testutil::TmpDir::new("orphan");
        let put = |pid: i32, stat: &str| {
            std::fs::create_dir_all(d.join(pid.to_string())).unwrap();
            std::fs::write(d.join(format!("{pid}/stat")), format!("{pid} (x) {stat} 0 -1")).unwrap();
        };
        put(12, "S 1 10 7");
        put(13, "S 1 1 1");
        assert_eq!(left_group(&d, "10 7"), Some(10));
        assert_eq!(left_group(&d, "10 8"), None, "другая сессия");
        assert_eq!(left_group(&d, "11 7"), None, "группы нет");
        assert_eq!(left_group(&d, "1 1"), None);
        assert_eq!(left_group(&d, ""), None);
        put(10, "Z 1 10 7");
        assert_eq!(left_group(&d, "10 7"), Some(10), "лидер не подобран");
        put(10, "S 1 10 7");
        assert_eq!(left_group(&d, "10 7"), None, "номер выдан заново");
    }
}
