//! Системные примитивы жизненного цикла FIRC (B6, B14, B25, B28, B32, B36, B38, Q9).
//!
//! Все пути параметризованы корнем `root` для герметичных тестов.
//! - Метка `/opt/etc/firc/disabled` пишется атомарно (`tmp → fsync → rename → dir fsync`)
//!   и читается с семантикой `stat` из `firc/src/backend-c/src/util/disabled_flag.c`.
//! - `fircd --release` и `S99firc stop` идут в группе процесса модуля (без `setsid`).
//! - `S99firc start` идёт в новой сессии `setsid()`, чтобы standalone `fircd` пережил
//!   групповой `SIGKILL` супервизора; сессия сохраняется только при коде `0`, иначе
//!   `-pgid` снимается до перехвата лидера.
//! - Чтение `/proc/locks` — исключительно справочный индикатор, не замок и не
//!   защита от TOCTOU.

use std::error::Error;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::package;
use crate::process::{ExitInfo, ReadyCancel, poll_timeout_ms, set_cloexec, wait_unreaped};

const CONF_PATH: &str = "opt/etc/firc/firc.conf";
const DISABLED_PATH: &str = "opt/etc/firc/disabled";
const INIT_SCRIPT: &str = "opt/etc/init.d/S99firc";
const LOCK_PATH: &str = "tmp/firc/fircd.lock";
const PROC_LOCKS: &str = "/proc/locks";
/// Пауза между `SIGTERM` и `SIGKILL` при таймауте или отмене внешней команды.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// Проверяет наличие метки `/opt/etc/firc/disabled` (семантика `disabled_flag.c`:
/// любая ошибка `stat`, кроме `ENOENT`, считается наличием метки).
pub fn disabled_present(root: &Path) -> bool {
    match fs::metadata(root.join(DISABLED_PATH)) {
        Ok(_) => true,
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

/// Атомарно создаёт метку `/opt/etc/firc/disabled` и синхронизирует каталог.
pub fn set_disabled(root: &Path) -> io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let path = root.join(DISABLED_PATH);
    let dir = path
        .parent()
        .expect("DISABLED_PATH содержит родительский каталог");
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".disabled.{}.{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&tmp)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, &path)
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    sync_dir(dir)
}

/// Снимает метку `/opt/etc/firc/disabled` (`ENOENT` — успех) и синхронизирует каталог.
pub fn remove_disabled(root: &Path) -> io::Result<()> {
    let path = root.join(DISABLED_PATH);
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    let dir = path
        .parent()
        .expect("DISABLED_PATH содержит родительский каталог");
    sync_dir(dir)
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// Справочная read-only проверка, держит ли сейчас кто-нибудь `/tmp/firc/fircd.lock`
/// по `/proc/locks`.
///
/// Не является механизмом взаимоисключения и не защищает от TOCTOU: между чтением
/// и следующим действием процесс может стартовать или завершиться. На btrfs
/// `stat.dev` не совпадает с записью в `/proc/locks`.
pub fn is_instance_lock_held(root: &Path) -> io::Result<bool> {
    is_lock_held_at(&root.join(LOCK_PATH), Path::new(PROC_LOCKS))
}

fn is_lock_held_at(lock_path: &Path, proc_locks: &Path) -> io::Result<bool> {
    let meta = match fs::metadata(lock_path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let (dev, inode) = (meta.dev(), meta.ino());
    let (major, minor) = device_numbers(dev);
    let id = format!("{major:02x}:{minor:02x}:{inode}");
    let locks = fs::read_to_string(proc_locks)?;
    Ok(locks
        .lines()
        .any(|line| line.split_whitespace().any(|field| field == id)))
}

#[cfg(target_os = "linux")]
fn device_numbers(dev: u64) -> (u32, u32) {
    (libc::major(dev), libc::minor(dev))
}

#[cfg(not(target_os = "linux"))]
fn device_numbers(dev: u64) -> (u32, u32) {
    let dev = dev as libc::dev_t;
    (libc::major(dev) as u32, libc::minor(dev) as u32)
}

/// Итог вызова `fircd --release` (`docs/release.md` в `hoaxisr/firc`, B25).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseOutcome {
    /// Код 0: правила и маршруты сняты (идемпотентно).
    Released,
    /// Код 1: очистка не завершена или замок `fircd.lock` занят.
    NotReleased,
    /// Код 2: ошибка использования или старый `fircd` без `--release`.
    Unsupported,
    /// Иной код выхода или сигнал.
    Failed(ExitInfo),
    /// Срок вышел, команда снята.
    Timeout,
    /// Ожидание отменено, команда снята.
    Cancelled,
}

/// Ошибка запуска `fircd --release`.
#[derive(Debug)]
pub enum ReleaseError {
    /// `/opt/bin/fircd` отсутствует — очистка маршрутизации не подтверждена (fail-closed, B25).
    BinaryMissing(PathBuf),
    Io(io::Error),
}

impl fmt::Display for ReleaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BinaryMissing(path) => {
                write!(f, "бинарь {} отсутствует: очистка правил FIRC не подтверждена", path.display())
            }
            Self::Io(error) => write!(f, "fircd --release: {error}"),
        }
    }
}

impl Error for ReleaseError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::BinaryMissing(_) => None,
        }
    }
}

/// Итог вызова `S99firc stop` / `S99firc start`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitOutcome {
    Ok,
    Failed(ExitInfo),
    Timeout,
    Cancelled,
}

/// Ошибка запуска `S99firc`.
#[derive(Debug)]
pub enum InitError {
    ScriptMissing(PathBuf),
    Io(io::Error),
}

impl fmt::Display for InitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ScriptMissing(path) => write!(f, "скрипт {} отсутствует", path.display()),
            Self::Io(error) => write!(f, "S99firc: {error}"),
        }
    }
}

impl Error for InitError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::ScriptMissing(_) => None,
        }
    }
}

/// Запускает `/opt/bin/fircd --config /opt/etc/firc/firc.conf --release` в группе
/// процесса модуля (без `setsid`). При отсутствии бинаря возвращает
/// [`ReleaseError::BinaryMissing`] (fail-closed, B25).
pub fn run_release(
    root: &Path,
    timeout: Duration,
    cancel: &ReadyCancel,
) -> Result<ReleaseOutcome, ReleaseError> {
    let bin = package::binary_path(root);
    if !bin.try_exists().map_err(ReleaseError::Io)? {
        return Err(ReleaseError::BinaryMissing(bin));
    }
    let conf = root.join(CONF_PATH);
    let mut cmd = Command::new(&bin);
    cmd.arg("--config")
        .arg(&conf)
        .arg("--release")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = cmd.spawn().map_err(ReleaseError::Io)?;
    let outcome = wait_child_cancellable(child, timeout, cancel, false, false)
        .map_err(ReleaseError::Io)?;
    Ok(match outcome {
        WaitOutcome::Exited(status) => match status.code() {
            Some(0) => ReleaseOutcome::Released,
            Some(1) => ReleaseOutcome::NotReleased,
            Some(2) => ReleaseOutcome::Unsupported,
            _ => ReleaseOutcome::Failed(ExitInfo::from_status(status)),
        },
        WaitOutcome::Timeout => ReleaseOutcome::Timeout,
        WaitOutcome::Cancelled => ReleaseOutcome::Cancelled,
    })
}

/// Запускает `/opt/etc/init.d/S99firc stop` в группе процесса модуля (без `setsid`).
pub fn stop_standalone(
    root: &Path,
    timeout: Duration,
    cancel: &ReadyCancel,
) -> Result<InitOutcome, InitError> {
    let script = root.join(INIT_SCRIPT);
    if !script.try_exists().map_err(InitError::Io)? {
        return Err(InitError::ScriptMissing(script));
    }
    let mut cmd = Command::new(&script);
    cmd.arg("stop")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = cmd.spawn().map_err(InitError::Io)?;
    let outcome =
        wait_child_cancellable(child, timeout, cancel, false, false).map_err(InitError::Io)?;
    Ok(map_init_outcome(outcome))
}

/// Запускает `/opt/etc/init.d/S99firc start` в новой сессии (`setsid()`), чтобы
/// standalone `fircd` пережил групповой `SIGKILL` ядра после выхода модуля или
/// хука `uninstall`. Сессия сохраняется только при коде `0`; при любом ином
/// исходе (ненулевой код, сигнал, таймаут, отмена) `-pgid` снимается до
/// перехвата лидера.
pub fn start_standalone(
    root: &Path,
    timeout: Duration,
    cancel: &ReadyCancel,
) -> Result<InitOutcome, InitError> {
    let script = root.join(INIT_SCRIPT);
    if !script.try_exists().map_err(InitError::Io)? {
        return Err(InitError::ScriptMissing(script));
    }
    let mut cmd = Command::new(&script);
    cmd.arg("start")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: между `fork` и `exec` выполняются только async-signal-safe
    // системные вызовы `setsid` и `signal`.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 || libc::signal(libc::SIGINT, libc::SIG_DFL) == libc::SIG_ERR {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn().map_err(InitError::Io)?;
    let outcome =
        wait_child_cancellable(child, timeout, cancel, true, true).map_err(InitError::Io)?;
    Ok(map_init_outcome(outcome))
}

fn map_init_outcome(outcome: WaitOutcome) -> InitOutcome {
    match outcome {
        WaitOutcome::Exited(status) if status.code() == Some(0) => InitOutcome::Ok,
        WaitOutcome::Exited(status) => InitOutcome::Failed(ExitInfo::from_status(status)),
        WaitOutcome::Timeout => InitOutcome::Timeout,
        WaitOutcome::Cancelled => InitOutcome::Cancelled,
    }
}

enum WaitOutcome {
    Exited(ExitStatus),
    Timeout,
    Cancelled,
}

#[cfg(target_os = "linux")]
fn siginfo_exit_zero(info: &libc::siginfo_t) -> bool {
    // SAFETY: `info` заполнен успешным `waitid(P_PID, ..., WEXITED | WNOWAIT)`,
    // поэтому при `si_code == CLD_EXITED` поле `si_status` активно.
    info.si_code == libc::CLD_EXITED && unsafe { info.si_status() } == 0
}

#[cfg(not(target_os = "linux"))]
fn siginfo_exit_zero(info: &libc::siginfo_t) -> bool {
    info.si_code == libc::CLD_EXITED && info.si_status == 0
}

fn signal_target(pid: u32, sig: libc::c_int, group: bool) {
    let target = if group {
        -(pid as libc::pid_t)
    } else {
        pid as libc::pid_t
    };
    // SAFETY: процесс-лидер ещё не подобран, поэтому PID и его группа принадлежат
    // только этому дочернему процессу; ESRCH не является ошибкой.
    unsafe {
        libc::kill(target, sig);
    }
}

fn poll_done_or_cancel(
    done_fd: i32,
    deadline: Instant,
    cancel: Option<&ReadyCancel>,
) -> io::Result<Option<bool>> {
    // Ok(Some(true)) = done, Ok(Some(false)) = cancelled, Ok(None) = timeout.
    loop {
        if cancel.is_some_and(ReadyCancel::is_cancelled) {
            return Ok(Some(false));
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        let timeout_ms = poll_timeout_ms(deadline.saturating_duration_since(now));
        let mut pollfds = [
            libc::pollfd {
                fd: done_fd,
                events: libc::POLLIN | libc::POLLHUP,
                revents: 0,
            },
            libc::pollfd {
                fd: cancel.map_or(-1, ReadyCancel::raw_fd),
                events: libc::POLLIN | libc::POLLHUP,
                revents: 0,
            },
        ];
        let nfds = if cancel.is_some() { 2 } else { 1 };
        // SAFETY: валидный массив pollfds длины nfds, указатель не сохраняется.
        let rc = unsafe { libc::poll(pollfds.as_mut_ptr(), nfds, timeout_ms) };
        if rc < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if rc == 0 {
            if Instant::now() >= deadline {
                return Ok(None);
            }
            continue;
        }
        if pollfds[0].revents != 0 {
            return Ok(Some(true));
        }
        if cancel.is_some_and(|c| pollfds[1].revents != 0 || c.is_cancelled()) {
            return Ok(Some(false));
        }
    }
}

fn wait_child_cancellable(
    mut child: Child,
    timeout: Duration,
    cancel: &ReadyCancel,
    kill_group_on_abort: bool,
    kill_group_on_nonzero: bool,
) -> io::Result<WaitOutcome> {
    let pid = child.id();
    let (done_read, done_write) = io::pipe()?;
    set_cloexec(done_read.as_raw_fd())?;
    set_cloexec(done_write.as_raw_fd())?;
    let deadline = Instant::now() + timeout;

    let (aborted, exit_zero) = thread::scope(|scope| {
        let waiter = thread::Builder::new().spawn_scoped(scope, move || {
            let _keep_open = done_write;
            wait_unreaped(pid).ok().map(|info| siginfo_exit_zero(&info))
        });
        let Ok(waiter) = waiter else {
            // Поток ожидания не создался — снимаем процесс/сессию сразу.
            signal_target(pid, libc::SIGKILL, kill_group_on_abort);
            return (Some(WaitOutcome::Cancelled), false);
        };

        let abort = match poll_done_or_cancel(done_read.as_raw_fd(), deadline, Some(cancel)) {
            Ok(Some(true)) => None,
            Ok(Some(false)) => Some(WaitOutcome::Cancelled),
            Ok(None) | Err(_) => Some(WaitOutcome::Timeout),
        };
        if abort.is_some() {
            signal_target(pid, libc::SIGTERM, kill_group_on_abort);
            let grace_end = Instant::now() + STOP_GRACE;
            let exited = matches!(
                poll_done_or_cancel(done_read.as_raw_fd(), grace_end, None),
                Ok(Some(true))
            );
            // Для отдельной сессии (S99firc start) всегда добиваем группу до перехвата
            // лидера: потомки могли не послушаться SIGTERM.
            if kill_group_on_abort || !exited {
                signal_target(pid, libc::SIGKILL, kill_group_on_abort);
            }
        }
        let exit_zero = waiter.join().ok().flatten().unwrap_or(false);
        (abort, exit_zero)
    });

    if let Some(abort) = aborted {
        let _ = child.wait();
        return Ok(abort);
    }
    if kill_group_on_nonzero && !exit_zero {
        // Лидер ещё не подобран (WNOWAIT), поэтому `-pid` гарантированно наша сессия.
        signal_target(pid, libc::SIGKILL, true);
    }
    let status = child.wait()?;
    Ok(WaitOutcome::Exited(status))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::ffi::OsStrExt;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempRoot {
        path: PathBuf,
    }

    impl TempRoot {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let nonce = NEXT.fetch_add(1, AtomicOrdering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("время не должно идти назад")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "awgm-mod-firc-sys-{}-{nanos}-{nonce}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("временный корень");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn script(&self, relative: &str, body: &str) -> PathBuf {
            let path = self.path.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("каталог скрипта");
            }
            let src = path.with_extension("src");
            fs::write(&src, format!("#!/bin/sh\nset -eu\n{body}\n")).expect("исходник скрипта");
            // `install` закрывает запись вне этого процесса — защита от ETXTBSY на Linux.
            let status = Command::new("install")
                .arg("-m755")
                .arg(&src)
                .arg(&path)
                .status()
                .expect("install");
            assert!(status.success());
            let _ = fs::remove_file(&src);
            path
        }

        fn fifo(&self, name: &str) -> PathBuf {
            let path = self.path.join(name);
            let raw = std::ffi::CString::new(path.as_os_str().as_bytes()).expect("путь без NUL");
            // SAFETY: валидный C-путь, память не сохраняется.
            assert_eq!(0, unsafe { libc::mkfifo(raw.as_ptr(), 0o600) });
            path
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn read_byte(path: &Path) {
        let mut buf = [0u8; 1];
        File::open(path)
            .expect("FIFO")
            .read_exact(&mut buf)
            .expect("байт синхронизации");
    }

    fn wait_pid_dead(pid: libc::pid_t, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            // SAFETY: kill(pid, 0) проверяет существование процесса без side effects.
            let rc = unsafe { libc::kill(pid, 0) };
            if rc != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::yield_now();
        }
    }

    // B14/Q9: disabled_present повторяет семантику stat (ошибка кроме ENOENT = присутствует);
    // set/remove атомарны и идемпотентны.
    #[test]
    fn b14_disabled_flag_create_remove_and_error_semantics() {
        let root = TempRoot::new();
        assert!(!disabled_present(root.path()));

        remove_disabled(root.path()).expect("удаление отсутствующей метки — успех");
        assert!(!disabled_present(root.path()));

        set_disabled(root.path()).expect("создание метки");
        assert!(disabled_present(root.path()));
        set_disabled(root.path()).expect("повторное создание идемпотентно");
        assert!(disabled_present(root.path()));

        remove_disabled(root.path()).expect("снятие метки");
        assert!(!disabled_present(root.path()));

        // Файл на месте каталога даёт ENOTDIR != ENOENT → метка считается установленной.
        let blocker = TempRoot::new();
        fs::create_dir_all(blocker.path().join("opt/etc")).expect("opt/etc");
        fs::write(blocker.path().join("opt/etc/firc"), "not a dir").expect("blocker");
        assert!(disabled_present(blocker.path()));
    }

    // B38: справочная проверка /proc/locks сопоставляет major:minor:inode.
    #[test]
    fn b38_lock_check_matches_proc_locks_format() {
        let root = TempRoot::new();
        let lock = root.path().join(LOCK_PATH);
        let proc_locks = root.path().join("locks");
        fs::write(&proc_locks, "").expect("пустой /proc/locks");
        assert!(!is_lock_held_at(&lock, &proc_locks).expect("нет файла — не занят"));

        fs::create_dir_all(lock.parent().unwrap()).expect("каталог lock");
        fs::write(&lock, "").expect("lock file");
        let meta = fs::metadata(&lock).expect("meta");
        let (major, minor) = device_numbers(meta.dev());
        let id = format!("{major:02x}:{minor:02x}:{}", meta.ino());
        fs::write(
            &proc_locks,
            "1: FLOCK  ADVISORY  WRITE 1234 00:00:999 0 EOF\n",
        )
        .expect("чужой замок");
        assert!(!is_lock_held_at(&lock, &proc_locks).expect("чужой"));

        fs::write(
            &proc_locks,
            format!("1: FLOCK  ADVISORY  WRITE 1234 {id} 0 EOF\n"),
        )
        .expect("наш замок");
        assert!(is_lock_held_at(&lock, &proc_locks).expect("наш"));
    }

    // B25: отсутствие /opt/bin/fircd не подтверждает очистку (fail-closed BinaryMissing).
    #[test]
    fn b25_run_release_fails_closed_without_binary() {
        let root = TempRoot::new();
        let cancel = ReadyCancel::new().expect("cancel");
        let err = run_release(root.path(), Duration::from_secs(5), &cancel)
            .expect_err("нет бинаря — отказ");
        assert!(matches!(err, ReleaseError::BinaryMissing(_)), "{err}");
    }

    // B25: run_release различает коды 0, 1, 2, сигнал и наследует группу модуля.
    #[test]
    fn b25_run_release_maps_exit_codes_and_inherits_group() {
        let root = TempRoot::new();
        let pgid_file = root.path().join("pgid");
        let cancel = ReadyCancel::new().expect("cancel");
        // SAFETY: getpgid(0) возвращает группу текущего процесса.
        let own_pgid = unsafe { libc::getpgid(0) };

        for (code, expected) in [
            (0, ReleaseOutcome::Released),
            (1, ReleaseOutcome::NotReleased),
            (2, ReleaseOutcome::Unsupported),
        ] {
            root.script(
                "opt/bin/fircd",
                &format!(
                    "sed 's/.*) //' /proc/$$/stat | cut -d' ' -f3 > '{}'\nexit {code}",
                    pgid_file.display()
                ),
            );
            let got = run_release(root.path(), Duration::from_secs(5), &cancel).expect("запуск");
            assert_eq!(got, expected);
            let child_pgid: libc::pid_t = fs::read_to_string(&pgid_file)
                .expect("pgid")
                .trim()
                .parse()
                .expect("число");
            assert_eq!(child_pgid, own_pgid);
        }

        root.script("opt/bin/fircd", "kill -KILL $$");
        let got = run_release(root.path(), Duration::from_secs(5), &cancel).expect("сигнал");
        assert!(matches!(
            got,
            ReleaseOutcome::Failed(ExitInfo { code: None, signal: Some(libc::SIGKILL) })
        ));
    }

    // B25: отмена run_release завершает команду до истечения timeout.
    #[test]
    fn b25_run_release_cancel_terminates_command() {
        let root = TempRoot::new();
        let armed = root.fifo("armed");
        root.script(
            "opt/bin/fircd",
            &format!("printf x > '{}'\nexec /bin/sleep 30", armed.display()),
        );
        let cancel = ReadyCancel::new().expect("cancel");
        let trigger = cancel.clone();
        let root_path = root.path().to_path_buf();
        let runner = thread::spawn(move || {
            run_release(&root_path, Duration::from_secs(30), &cancel)
        });
        read_byte(&armed);
        let start = Instant::now();
        trigger.cancel();
        let res = runner.join().expect("поток").expect("запуск");
        assert!(start.elapsed() < Duration::from_secs(4));
        assert_eq!(res, ReleaseOutcome::Cancelled);
    }

    // B32: stop_standalone работает в группе модуля и поддерживает отмену.
    #[test]
    fn b32_stop_standalone_missing_ok_fail_and_cancel() {
        let root = TempRoot::new();
        let cancel = ReadyCancel::new().expect("cancel");
        assert!(matches!(
            stop_standalone(root.path(), Duration::from_secs(5), &cancel),
            Err(InitError::ScriptMissing(_))
        ));

        let pgid_file = root.path().join("pgid");
        // SAFETY: getpgid(0) без указателей.
        let own_pgid = unsafe { libc::getpgid(0) };
        root.script(
            "opt/etc/init.d/S99firc",
            &format!(
                "[ \"$1\" = stop ]\nsed 's/.*) //' /proc/$$/stat | cut -d' ' -f3 > '{}'\nexit 0",
                pgid_file.display()
            ),
        );
        assert_eq!(
            stop_standalone(root.path(), Duration::from_secs(5), &cancel).expect("stop ok"),
            InitOutcome::Ok
        );
        let child_pgid: libc::pid_t = fs::read_to_string(&pgid_file)
            .expect("pgid")
            .trim()
            .parse()
            .expect("число");
        assert_eq!(child_pgid, own_pgid);

        root.script("opt/etc/init.d/S99firc", "exit 255");
        assert!(matches!(
            stop_standalone(root.path(), Duration::from_secs(5), &cancel).expect("stop fail"),
            InitOutcome::Failed(ExitInfo { code: Some(255), signal: None })
        ));
    }

    // B36: start_standalone при коде 0 оставляет потомка в отдельной сессии;
    // при ненулевом коде, таймауте или отмене снимает всю сессию.
    #[test]
    fn b36_start_standalone_session_preserved_only_on_zero() {
        let root = TempRoot::new();
        let cancel = ReadyCancel::new().expect("cancel");
        // SAFETY: getsid(0) без указателей.
        let own_sid = unsafe { libc::getsid(0) };

        // 1. Успех (код 0): потомок в новой сессии выживает после возврата.
        let child_pid_file = root.path().join("ok.pid");
        let armed_ok = root.fifo("armed_ok");
        root.script(
            "opt/etc/init.d/S99firc",
            &format!(
                "[ \"$1\" = start ]\n/bin/sh -c 'echo $$ > \"{}\"; printf x > \"{}\"; exec /bin/sleep 30' &\nexit 0",
                child_pid_file.display(),
                armed_ok.display()
            ),
        );
        assert_eq!(
            start_standalone(root.path(), Duration::from_secs(10), &cancel).expect("start ok"),
            InitOutcome::Ok
        );
        read_byte(&armed_ok);
        let bg_pid: libc::pid_t = fs::read_to_string(&child_pid_file)
            .expect("pid")
            .trim()
            .parse()
            .expect("число");
        // SAFETY: getsid и kill с проверенным pid потомка теста.
        let bg_sid = unsafe { libc::getsid(bg_pid) };
        assert_ne!(bg_sid, own_sid, "потомок должен быть в своей сессии");
        assert_eq!(unsafe { libc::kill(bg_pid, 0) }, 0, "потомок должен выжить");
        // SAFETY: убираем тестового потомка.
        unsafe { libc::kill(-bg_sid, libc::SIGKILL) };
        assert!(wait_pid_dead(bg_pid, Duration::from_secs(3)));

        // 2. Ненулевой код: потомок в новой сессии убит до возврата.
        let fail_pid_file = root.path().join("fail.pid");
        let armed_fail = root.fifo("armed_fail");
        let ready_done = root.fifo("ready_done");
        root.script(
            "opt/etc/init.d/S99firc",
            &format!(
                "/bin/sh -c 'echo $$ > \"{}\"; printf x > \"{}\"; exec /bin/sleep 30' &\nread _ < '{}'\nexit 255",
                fail_pid_file.display(),
                armed_fail.display(),
                ready_done.display()
            ),
        );
        let root_path = root.path().to_path_buf();
        let cancel_fail = ReadyCancel::new().expect("cancel");
        let runner = thread::spawn(move || {
            start_standalone(&root_path, Duration::from_secs(10), &cancel_fail)
        });
        read_byte(&armed_fail);
        let fail_pid: libc::pid_t = fs::read_to_string(&fail_pid_file)
            .expect("pid")
            .trim()
            .parse()
            .expect("число");
        fs::write(&ready_done, b"x\n").expect("разблокировка");
        let res = runner.join().expect("поток").expect("start fail");
        assert!(
            matches!(
                res,
                InitOutcome::Failed(ExitInfo { code: Some(255), signal: None })
            ),
            "{res:?}"
        );
        assert!(wait_pid_dead(fail_pid, Duration::from_secs(3)), "сессия должна быть снята");

        // 3. Отмена: и скрипт, и фоновый потомок сняты до возврата.
        let cancel_pid_file = root.path().join("cancel.pid");
        let armed_cancel = root.fifo("armed_cancel");
        root.script(
            "opt/etc/init.d/S99firc",
            &format!(
                "/bin/sh -c 'trap \"\" TERM; echo $$ > \"{}\"; printf x > \"{}\"; exec /bin/sleep 30' &\nexec /bin/sleep 30",
                cancel_pid_file.display(),
                armed_cancel.display()
            ),
        );
        let cancel_run = ReadyCancel::new().expect("cancel");
        let trigger = cancel_run.clone();
        let root_path = root.path().to_path_buf();
        let runner = thread::spawn(move || {
            start_standalone(&root_path, Duration::from_secs(30), &cancel_run)
        });
        read_byte(&armed_cancel);
        let cancel_pid: libc::pid_t = fs::read_to_string(&cancel_pid_file)
            .expect("pid")
            .trim()
            .parse()
            .expect("число");
        trigger.cancel();
        let res = runner.join().expect("поток").expect("start cancel");
        assert_eq!(res, InitOutcome::Cancelled);
        assert!(wait_pid_dead(cancel_pid, Duration::from_secs(3)), "сессия должна быть снята");
    }

    // B36: таймаут start_standalone снимает и скрипт, и его фонового потомка.
    #[test]
    fn b36_start_standalone_timeout_kills_session() {
        let root = TempRoot::new();
        let pid_file = root.path().join("timeout.pid");
        let armed = root.fifo("armed_timeout");
        root.script(
            "opt/etc/init.d/S99firc",
            &format!(
                "/bin/sh -c 'echo $$ > \"{}\"; printf x > \"{}\"; exec /bin/sleep 30' &\nexec /bin/sleep 30",
                pid_file.display(),
                armed.display()
            ),
        );
        let cancel = ReadyCancel::new().expect("cancel");
        let root_path = root.path().to_path_buf();
        let runner = thread::spawn(move || {
            start_standalone(&root_path, Duration::from_secs(2), &cancel)
        });
        read_byte(&armed);
        let pid: libc::pid_t = fs::read_to_string(&pid_file)
            .expect("pid")
            .trim()
            .parse()
            .expect("число");
        let res = runner.join().expect("поток").expect("start");
        assert_eq!(res, InitOutcome::Timeout);
        assert!(wait_pid_dead(pid, Duration::from_secs(3)), "сессия должна быть снята");
    }
}
