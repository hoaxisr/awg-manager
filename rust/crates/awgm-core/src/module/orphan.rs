//! Процесс модуля, переживший своё ядро (R009). Модуль держит POSIX-замок на `mod-<имя>.lock`:
//! ОС снимает его со смертью процесса, `F_GETLK` называет pid держателя, `F_SETLKW` ждёт конца
//! без опроса. Замок не наследуется: исполнители его не держат. В файле — pid лидера (он же
//! группа) и сессия: по ним снимается группа, чей лидер уже вышел.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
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

/// Живой процесс модуля, запущенный этим или прежним ядром. Номер вне 2.. (замок другого рода
/// или из чужого пространства pid) — держатель есть, но слать ему сигнал нельзя. Файла нет —
/// нет и держателя; любой другой отказ о держателе ничего не говорит.
pub(super) fn holder(path: &Path) -> std::io::Result<Option<i32>> {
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
pub(super) fn released(path: &Path) -> std::io::Result<oneshot::Receiver<()>> {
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

/// Для `pre_exec`: процесс берёт замок до `exec` и держит до смерти. Звать, когда держателя
/// нет: файл всегда новый. Прежний ещё может быть открыт у ядра (`released`), потомок
/// унаследует дескриптор, и его закрытие в `exec` сняло бы замок, будь файл тем же. Между
/// `fork` и `exec` — только системные вызовы и запись чисел в буфер на стеке, без аллокаций и
/// замков.
pub(super) fn hold(path: &Path) -> std::io::Result<impl FnMut() -> std::io::Result<()> + Send + Sync + 'static> {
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

/// Группа без лидера: исполнители, пережившие и ядро, и модуль. Отказ — узнать, есть ли она, не
/// вышло: файл нужен следующей попытке.
pub(super) fn sweep(path: &Path) -> std::io::Result<()> {
    let text = match std::fs::read(path) {
        // Каталог — не наш файл: группы в нём не записано.
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::IsADirectory) => return Ok(()),
        t => t?,
    };
    if let Some(pid) = left_group(Path::new("/proc"), &String::from_utf8_lossy(&text))? {
        log::warn(format_args!("{}: снята группа процессов {pid}, оставшаяся от прежнего ядра", path.display()));
        kill(-pid, libc::SIGKILL);
    }
    Ok(())
}

/// Группа из файла замка, если она наша: сессия — та, в которой её запустило прежнее ядро, а
/// лидера нет (или он зомби). Живой процесс с номером лидера — номер выдан заново, группа чужая.
fn left_group(proc: &Path, text: &str) -> std::io::Result<Option<i32>> {
    let Some((pid, sid)) = text.split_once(' ').and_then(|(p, s)| Some((p.parse::<i32>().ok()?, s.parse::<i32>().ok()?))) else {
        return Ok(None);
    };
    let stat = |pid: i32| match std::fs::read_to_string(proc.join(format!("{pid}/stat"))) {
        // ESRCH — процесс кончился между `open` и `read`.
        Err(e) if e.kind() == ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH) => Ok(None),
        s => s.map(|s| state_group_session(&s)),
    };
    if pid <= 1 || stat(pid)?.is_some_and(|(state, ..)| state != 'Z') {
        return Ok(None);
    }
    for e in std::fs::read_dir(proc)? {
        if let Some(p) = e?.file_name().to_str().and_then(|n| n.parse().ok())
            && stat(p)?.is_some_and(|(_, g, s)| (g, s) == (pid, sid))
        {
            return Ok(Some(pid));
        }
    }
    Ok(None)
}

/// Состояние, `pgrp` и `session` из `/proc/<pid>/stat`; имя процесса может содержать скобки и
/// пробелы.
pub(crate) fn state_group_session(stat: &str) -> Option<(char, i32, i32)> {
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
        let group = |text| left_group(&d, text).unwrap();
        put(12, "S 1 10 7");
        put(13, "S 1 1 1");
        assert_eq!(group("10 7"), Some(10));
        assert_eq!(group("10 8"), None, "другая сессия");
        assert_eq!(group("11 7"), None, "группы нет");
        assert_eq!(group("1 1"), None);
        assert_eq!(group(""), None);
        put(10, "Z 1 10 7");
        assert_eq!(group("10 7"), Some(10), "лидер не подобран");
        put(10, "S 1 10 7");
        assert_eq!(group("10 7"), None, "номер выдан заново");
    }

    // Файл процесса не прочитан — группы «нет» не значит. Мутация: отказ чтения — как «процесса
    // нет» → `Ok`, красный.
    #[test]
    fn left_group_unreadable_is_error() {
        for bad in ["10/stat", "12/stat"] {
            let d = crate::testutil::TmpDir::new("orphan");
            std::fs::create_dir_all(d.join(bad)).unwrap();
            assert!(left_group(&d, "10 7").is_err(), "{bad}");
        }
    }
}
