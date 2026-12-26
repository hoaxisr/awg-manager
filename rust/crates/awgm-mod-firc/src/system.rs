//! Системные примитивы жизненного цикла FIRC (B6, B14, B25, B32, B36, Q9).
//!
//! Все пути параметризованы корнем `root` для герметичных тестов.
//! - Пустая метка `/opt/etc/firc/disabled` создаётся через `create(true)` и
//!   `fsync` каталога; читается с семантикой `stat` из
//!   `firc/src/backend-c/src/util/disabled_flag.c`.
//! - `fircd --release` и `S99firc stop` идут в группе процесса модуля (без `setsid`)
//!   через общий [`crate::command::run_with`]; причины ошибок сохраняются с
//!   ограниченным и очищенным от URL хвостом stdout/stderr.
//! - `S99firc start` идёт в новой сессии `setsid()`, чтобы standalone `fircd`
//!   пережил групповой `SIGKILL` супервизора. Сессия никогда не получает
//!   сигналов ни по ненулевому коду, ни по сроку, ни по отмене; при истечении
//!   срока или отмене ожидание прекращается, а сам `S99firc` перехватывается
//!   фоновым потоком `firc-reap` без зомби.

use std::error::Error;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::command::{self, OnAbort, RunOutcome, Session};
use crate::package;
use crate::process::{ExitInfo, ReadyCancel};

const CONF_PATH: &str = "opt/etc/firc/firc.conf";
const DISABLED_PATH: &str = "opt/etc/firc/disabled";
const INIT_SCRIPT: &str = "opt/etc/init.d/S99firc";
/// Пауза между `SIGTERM` и `SIGKILL` при таймауте или отмене `fircd --release` и `S99firc stop`.
const STOP_GRACE: Duration = Duration::from_secs(2);
/// Минимальный рекомендуемый срок для [`stop_standalone`]: сам `S99firc stop`
/// ждёт до 60 с, прежде чем добить `fircd`.
pub const MIN_STOP_STANDALONE_TIMEOUT: Duration = Duration::from_secs(75);

/// Проверяет наличие метки `/opt/etc/firc/disabled` (семантика `disabled_flag.c`:
/// любая ошибка `stat`, кроме `ENOENT`, считается наличием метки).
pub fn disabled_present(root: &Path) -> bool {
    match fs::metadata(root.join(DISABLED_PATH)) {
        Ok(_) => true,
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

/// Создаёт пустую метку `/opt/etc/firc/disabled` и синхронизирует каталог.
pub fn set_disabled(root: &Path) -> io::Result<()> {
    let path = root.join(DISABLED_PATH);
    let dir = path
        .parent()
        .expect("DISABLED_PATH содержит родительский каталог");
    fs::create_dir_all(dir)?;
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(&path)?;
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

/// Итог вызова `fircd --release` (`docs/release.md` в `hoaxisr/firc`, B25).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseOutcome {
    /// Код 0: правила и маршруты сняты (идемпотентно).
    Released,
    /// Код 1: очистка не завершена или замок `fircd.lock` занят.
    NotReleased { reason: String },
    /// Код 2: ошибка использования или старый `fircd` без `--release`.
    Unsupported { reason: String },
    /// Иной код выхода или сигнал.
    Failed { exit: ExitInfo, reason: String },
    /// Срок вышел, команда снята.
    Timeout { reason: String },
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

/// Итог вызова `S99firc stop`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopOutcome {
    Ok,
    Failed { exit: ExitInfo, reason: String },
    Timeout { reason: String },
    Cancelled,
}

/// Итог вызова `S99firc start`.
///
/// `Ok` означает только код выхода `0` от скрипта, а не то, что `fircd` сейчас
/// работает или готов: при наличии метки `disabled` `S99firc start` сразу
/// завершается с кодом `0`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartOutcome {
    Ok,
    Failed { exit: ExitInfo, reason: String },
    /// Срок ожидания вышел; сессия `S99firc` не прерывалась и продолжает запуск.
    StillStarting,
    /// Ожидание отменено; сессия `S99firc` не прерывалась и продолжает запуск.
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
/// процесса модуля (без `setsid`), захватывая вывод через `O_TMPFILE` в `tmp_dir`.
/// При отсутствии бинаря возвращает [`ReleaseError::BinaryMissing`] (fail-closed, B25).
pub fn run_release(
    root: &Path,
    tmp_dir: &Path,
    timeout: Duration,
    cancel: &ReadyCancel,
) -> Result<ReleaseOutcome, ReleaseError> {
    let bin = package::binary_path(root);
    if !bin.try_exists().map_err(ReleaseError::Io)? {
        return Err(ReleaseError::BinaryMissing(bin));
    }
    let conf = root.join(CONF_PATH);
    let mut cmd = Command::new(&bin);
    cmd.arg("--config").arg(&conf).arg("--release");
    let outcome = command::run_with(
        cmd,
        None,
        timeout,
        Session::Inherit,
        OnAbort::Kill {
            signal: Some((libc::SIGTERM, STOP_GRACE)),
        },
        Some(cancel),
        tmp_dir,
    )
    .map_err(ReleaseError::Io)?;
    Ok(match outcome {
        RunOutcome::Exited(out) => match out.status.code() {
            Some(0) => ReleaseOutcome::Released,
            Some(1) => ReleaseOutcome::NotReleased {
                reason: out.reason(),
            },
            Some(2) => ReleaseOutcome::Unsupported {
                reason: out.reason(),
            },
            _ => ReleaseOutcome::Failed {
                exit: out.exit(),
                reason: out.reason(),
            },
        },
        RunOutcome::Timeout(out) => ReleaseOutcome::Timeout {
            reason: command::with_detail(
                &format!("не закончилась за {} с, снята", timeout.as_secs()),
                &out.tail(),
            ),
        },
        RunOutcome::Cancelled(_) => ReleaseOutcome::Cancelled,
        RunOutcome::StillRunning | RunOutcome::CancelledDetached => {
            unreachable!("OnAbort::Kill не возвращает detached-исходы")
        }
    })
}

/// Запускает `/opt/etc/init.d/S99firc stop` в группе процесса модуля (без `setsid`),
/// захватывая вывод через `O_TMPFILE` в `tmp_dir`.
///
/// Рекомендуемый `timeout` — не меньше [`MIN_STOP_STANDALONE_TIMEOUT`] (75 с):
/// сам `S99firc stop` ждёт до 60 с, прежде чем добить `fircd`.
pub fn stop_standalone(
    root: &Path,
    tmp_dir: &Path,
    timeout: Duration,
    cancel: &ReadyCancel,
) -> Result<StopOutcome, InitError> {
    let script = root.join(INIT_SCRIPT);
    if !script.try_exists().map_err(InitError::Io)? {
        return Err(InitError::ScriptMissing(script));
    }
    let mut cmd = Command::new(&script);
    cmd.arg("stop");
    let outcome = command::run_with(
        cmd,
        None,
        timeout,
        Session::Inherit,
        OnAbort::Kill {
            signal: Some((libc::SIGTERM, STOP_GRACE)),
        },
        Some(cancel),
        tmp_dir,
    )
    .map_err(InitError::Io)?;
    Ok(match outcome {
        RunOutcome::Exited(out) if out.status.code() == Some(0) => StopOutcome::Ok,
        RunOutcome::Exited(out) => StopOutcome::Failed {
            exit: out.exit(),
            reason: out.reason(),
        },
        RunOutcome::Timeout(out) => StopOutcome::Timeout {
            reason: command::with_detail(
                &format!("не закончилась за {} с, снята", timeout.as_secs()),
                &out.tail(),
            ),
        },
        RunOutcome::Cancelled(_) => StopOutcome::Cancelled,
        RunOutcome::StillRunning | RunOutcome::CancelledDetached => {
            unreachable!("OnAbort::Kill не возвращает detached-исходы")
        }
    })
}

/// Запускает `/opt/etc/init.d/S99firc start` в новой сессии (`setsid()`), чтобы
/// standalone `fircd` пережил групповой `SIGKILL` ядра после выхода модуля или
/// хука `uninstall`.
///
/// Сессия **никогда** не получает сигналов: ни при ненулевом коде, ни по сроку,
/// ни при отмене. При истечении срока или отмене ожидание прекращается
/// (`StillStarting` / `Cancelled`), а сам процесс `S99firc` перехватывается
/// фоновым потоком `firc-reap` без зомби.
///
/// Возврат [`StartOutcome::Ok`] означает только код выхода `0` скрипта, а не
/// готовность `fircd`: при наличии метки `disabled` `S99firc start` выходит с `0`.
pub fn start_standalone(
    root: &Path,
    tmp_dir: &Path,
    timeout: Duration,
    cancel: &ReadyCancel,
) -> Result<StartOutcome, InitError> {
    let script = root.join(INIT_SCRIPT);
    if !script.try_exists().map_err(InitError::Io)? {
        return Err(InitError::ScriptMissing(script));
    }
    let mut cmd = Command::new(&script);
    cmd.arg("start");
    let outcome = command::run_with(
        cmd,
        None,
        timeout,
        Session::Detached,
        OnAbort::LeaveRunning,
        Some(cancel),
        tmp_dir,
    )
    .map_err(InitError::Io)?;
    Ok(match outcome {
        RunOutcome::Exited(out) if out.status.code() == Some(0) => StartOutcome::Ok,
        RunOutcome::Exited(out) => StartOutcome::Failed {
            exit: out.exit(),
            reason: out.reason(),
        },
        RunOutcome::StillRunning => StartOutcome::StillStarting,
        RunOutcome::CancelledDetached => StartOutcome::Cancelled,
        RunOutcome::Timeout(_) | RunOutcome::Cancelled(_) => {
            unreachable!("OnAbort::LeaveRunning не возвращает kill-исходы")
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::ffi::OsStrExt;
    use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
    use std::thread;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    struct TempRoot {
        path: PathBuf,
    }

    impl TempRoot {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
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

    /// Потомок сессии `S99firc` на двух FIFO. `kill(pid, 0)` для проверки «жив» не годится:
    /// убитый процесс, пока его не подобрал init, тоже отвечает 0.
    struct Descendant {
        ask: File,
        reply: File,
        pid: libc::pid_t,
    }

    impl Descendant {
        /// Строка для скрипта, запускающая потомка в фоне.
        fn script(root: &TempRoot, name: &str) -> String {
            let (ask, reply) = (root.fifo(&format!("{name}.ask")), root.fifo(&format!("{name}.reply")));
            format!(
                "/bin/sh -c 'exec 3>\"{}\" 4<\"{}\"; echo $$ >&3; read -r _ <&4; echo y >&3; exec /bin/sleep 30' &",
                reply.display(),
                ask.display()
            )
        }

        /// Дождаться запуска потомка.
        fn attach(root: &TempRoot, name: &str) -> Self {
            let mut reply = File::open(root.path().join(format!("{name}.reply"))).expect("reply");
            let ask = OpenOptions::new()
                .write(true)
                .open(root.path().join(format!("{name}.ask")))
                .expect("ask");
            let mut line = Vec::new();
            let mut byte = [0u8; 1];
            while reply.read(&mut byte).expect("pid") == 1 && byte[0] != b'\n' {
                line.push(byte[0]);
            }
            let pid = String::from_utf8(line).expect("pid").parse().expect("число");
            Self { ask, reply, pid }
        }

        /// Убитый не ответит: его конец FIFO закроет ядро, и чтение вернёт 0.
        fn assert_alive(&mut self) {
            let _ = self.ask.write_all(b"\n");
            let mut byte = [0u8; 1];
            assert_eq!(self.reply.read(&mut byte).expect("ответ"), 1, "сессия обязана выжить");
        }
    }

    fn read_lines(path: &Path) -> Vec<String> {
        fs::read_to_string(path)
            .expect("файл аргументов")
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn wait_pid_reaped(pid: libc::pid_t, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            // SAFETY: kill(pid, 0) проверяет существование процесса (зомби ещё даёт 0);
            // ESRCH подтверждает, что процесс завершён и перехвачен.
            let rc = unsafe { libc::kill(pid, 0) };
            if rc != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::yield_now();
        }
    }

    // B14/Q9: disabled_present повторяет семантику stat (ошибка кроме ENOENT = присутствует);
    // set/remove идемпотентны и создают пустую метку.
    #[test]
    fn b14_disabled_flag_create_remove_and_error_semantics() {
        let root = TempRoot::new();
        assert!(!disabled_present(root.path()));

        remove_disabled(root.path()).expect("удаление отсутствующей метки — успех");
        assert!(!disabled_present(root.path()));

        set_disabled(root.path()).expect("создание метки");
        assert!(disabled_present(root.path()));
        assert_eq!(
            fs::metadata(root.path().join(DISABLED_PATH))
                .expect("метаданные метки")
                .len(),
            0
        );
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

    // B25: отсутствие /opt/bin/fircd не подтверждает очистку (fail-closed BinaryMissing).
    #[test]
    fn b25_run_release_fails_closed_without_binary() {
        let root = TempRoot::new();
        let cancel = ReadyCancel::new().expect("cancel");
        let err = run_release(root.path(), root.path(), Duration::from_secs(5), &cancel)
            .expect_err("нет бинаря — отказ");
        assert!(matches!(err, ReleaseError::BinaryMissing(_)), "{err}");
    }

    // B25: run_release проверяет точный argv (--config <conf> --release), наследует группу
    // модуля, различает коды 0/1/2/сигнал и возвращает очищенный хвост вывода.
    #[test]
    fn b25_run_release_checks_exact_argv_maps_codes_and_captures_reason() {
        let root = TempRoot::new();
        let args_file = root.path().join("argv");
        let pgid_file = root.path().join("pgid");
        let cancel = ReadyCancel::new().expect("cancel");
        let want_conf = root.path().join(CONF_PATH).to_string_lossy().into_owned();
        // SAFETY: getpgid(0) возвращает группу текущего процесса.
        let own_pgid = unsafe { libc::getpgid(0) };

        // Код 0 + точный argv + pgid.
        root.script(
            "opt/bin/fircd",
            &format!(
                "printf '%s\\n' \"$@\" > '{}'\nsed 's/.*) //' /proc/$$/stat | cut -d' ' -f3 > '{}'\nexit 0",
                args_file.display(),
                pgid_file.display()
            ),
        );
        assert_eq!(
            run_release(root.path(), root.path(), Duration::from_secs(5), &cancel).expect("exit 0"),
            ReleaseOutcome::Released
        );
        assert_eq!(
            read_lines(&args_file),
            vec!["--config".to_owned(), want_conf, "--release".to_owned()]
        );
        let child_pgid: libc::pid_t = fs::read_to_string(&pgid_file)
            .expect("pgid")
            .trim()
            .parse()
            .expect("число");
        assert_eq!(child_pgid, own_pgid);

        // Код 1: stderr важнее stdout, URL заменён на [url].
        root.script(
            "opt/bin/fircd",
            "echo 'stdout info'\necho 'stderr fail http://user:pass@example.com/sub' >&2\nexit 1",
        );
        assert_eq!(
            run_release(root.path(), root.path(), Duration::from_secs(5), &cancel).expect("exit 1"),
            ReleaseOutcome::NotReleased {
                reason: "stderr fail [url]".to_owned(),
            }
        );

        // Код 2: при пустом stderr берётся stdout с очисткой URL.
        root.script(
            "opt/bin/fircd",
            "echo 'old binary https://example.com/docs'\nexit 2",
        );
        assert_eq!(
            run_release(root.path(), root.path(), Duration::from_secs(5), &cancel).expect("exit 2"),
            ReleaseOutcome::Unsupported {
                reason: "old binary [url]".to_owned(),
            }
        );

        // Код 1 без вывода → причина из статуса.
        root.script("opt/bin/fircd", "exit 1");
        assert_eq!(
            run_release(root.path(), root.path(), Duration::from_secs(5), &cancel)
                .expect("exit 1 empty"),
            ReleaseOutcome::NotReleased {
                reason: "код 1".to_owned(),
            }
        );

        // Сигнал.
        root.script("opt/bin/fircd", "kill -KILL $$");
        assert_eq!(
            run_release(root.path(), root.path(), Duration::from_secs(5), &cancel).expect("signal"),
            ReleaseOutcome::Failed {
                exit: ExitInfo {
                    code: None,
                    signal: Some(libc::SIGKILL),
                },
                reason: "сигнал 9".to_owned(),
            }
        );
    }

    // B25: закрытие write-end без флага будит poll(2) и отменяет run_release.
    #[test]
    fn b25_run_release_cancel_wakes_poll_via_pipe_only() {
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
            run_release(&root_path, &root_path, Duration::from_secs(30), &cancel)
        });
        read_byte(&armed);
        trigger.close_write_without_flag();
        let res = runner.join().expect("поток").expect("запуск");
        assert!(!trigger.is_cancelled());
        assert_eq!(res, ReleaseOutcome::Cancelled);
    }

    // B32: stop_standalone проверяет argv, наследует группу модуля, возвращает причину с
    // очисткой URL, отменяется через трубу и завершается по таймауту.
    #[test]
    fn b32_stop_standalone_missing_ok_fail_reason_and_cancel() {
        let root = TempRoot::new();
        let cancel = ReadyCancel::new().expect("cancel");
        assert!(matches!(
            stop_standalone(root.path(), root.path(), Duration::from_secs(5), &cancel),
            Err(InitError::ScriptMissing(_))
        ));

        let args_file = root.path().join("argv");
        let pgid_file = root.path().join("pgid");
        // SAFETY: getpgid(0) без указателей.
        let own_pgid = unsafe { libc::getpgid(0) };
        root.script(
            "opt/etc/init.d/S99firc",
            &format!(
                "printf '%s\\n' \"$@\" > '{}'\nsed 's/.*) //' /proc/$$/stat | cut -d' ' -f3 > '{}'\nexit 0",
                args_file.display(),
                pgid_file.display()
            ),
        );
        assert_eq!(
            stop_standalone(root.path(), root.path(), Duration::from_secs(5), &cancel)
                .expect("stop ok"),
            StopOutcome::Ok
        );
        assert_eq!(read_lines(&args_file), vec!["stop".to_owned()]);
        let child_pgid: libc::pid_t = fs::read_to_string(&pgid_file)
            .expect("pgid")
            .trim()
            .parse()
            .expect("число");
        assert_eq!(child_pgid, own_pgid);

        // Ошибка с причиной и очисткой URL.
        root.script(
            "opt/etc/init.d/S99firc",
            "echo 'stop failed http://secret.example/x' >&2\nexit 255",
        );
        assert_eq!(
            stop_standalone(root.path(), root.path(), Duration::from_secs(5), &cancel)
                .expect("stop fail"),
            StopOutcome::Failed {
                exit: ExitInfo {
                    code: Some(255),
                    signal: None,
                },
                reason: "stop failed [url]".to_owned(),
            }
        );

        // Отмена только через закрытие трубы (без флага).
        let armed_cancel = root.fifo("armed_cancel");
        root.script(
            "opt/etc/init.d/S99firc",
            &format!("printf x > '{}'\nexec /bin/sleep 30", armed_cancel.display()),
        );
        let cancel_run = ReadyCancel::new().expect("cancel");
        let trigger = cancel_run.clone();
        let root_path = root.path().to_path_buf();
        let runner = thread::spawn(move || {
            stop_standalone(&root_path, &root_path, Duration::from_secs(30), &cancel_run)
        });
        read_byte(&armed_cancel);
        trigger.close_write_without_flag();
        let res = runner.join().expect("поток").expect("stop cancel");
        assert!(!trigger.is_cancelled());
        assert_eq!(res, StopOutcome::Cancelled);

        // Таймаут.
        root.script("opt/etc/init.d/S99firc", "exec /bin/sleep 30");
        let res = stop_standalone(
            root.path(),
            root.path(),
            Duration::from_millis(200),
            &ReadyCancel::new().expect("cancel"),
        )
        .expect("stop timeout");
        assert!(matches!(res, StopOutcome::Timeout { .. }), "{res:?}");
    }

    // B36: start_standalone никогда не шлёт сигналы отдельной сессии (код 0, код 255,
    // таймаут, отмена через трубу) и перехватывает завершившийся S99firc без зомби.
    #[test]
    fn b36_start_standalone_never_kills_session_and_reaps_without_zombies() {
        let root = TempRoot::new();
        // SAFETY: getsid(0) без указателей.
        let own_sid = unsafe { libc::getsid(0) };

        // Скрипт вышел сам, с кодом 0 и 255: потомок жив, причина отказа сохранена.
        for (name, end, want) in [
            ("ok", "exit 0", StartOutcome::Ok),
            (
                "fail",
                "echo 'startup boom http://secret.example/k' >&2\nexit 255",
                StartOutcome::Failed {
                    exit: ExitInfo {
                        code: Some(255),
                        signal: None,
                    },
                    reason: "startup boom [url]".to_owned(),
                },
            ),
        ] {
            let finish = root.fifo(&format!("{name}.finish"));
            let spawn = Descendant::script(&root, name);
            root.script(
                "opt/etc/init.d/S99firc",
                &format!("[ \"$1\" = start ]\n{spawn}\nread -r _ < '{}'\n{end}", finish.display()),
            );
            let root_path = root.path().to_path_buf();
            let cancel = ReadyCancel::new().expect("cancel");
            let runner = thread::spawn(move || {
                start_standalone(&root_path, &root_path, Duration::from_secs(30), &cancel)
            });
            let mut child = Descendant::attach(&root, name);
            fs::write(&finish, b"x\n").expect("разблокировка");
            assert_eq!(runner.join().expect("поток").expect(name), want);
            child.assert_alive();
            // SAFETY: getsid и kill без указателей; pid потомка, который только что ответил.
            let sid = unsafe { libc::getsid(child.pid) };
            assert_ne!(sid, own_sid);
            unsafe { libc::kill(-sid, libc::SIGKILL) };
        }

        // Срок и отмена через трубу: и S99firc, и потомок живы; S99firc доходит до конца
        // и перехвачен.
        for (name, timeout, want) in [
            ("timeout", Duration::from_millis(500), StartOutcome::StillStarting),
            ("cancel", Duration::from_secs(30), StartOutcome::Cancelled),
        ] {
            let finish = root.fifo(&format!("{name}.finish"));
            let (pid_file, done) =
                (root.path().join(format!("{name}.pid")), root.path().join(format!("{name}.done")));
            let spawn = Descendant::script(&root, name);
            root.script(
                "opt/etc/init.d/S99firc",
                &format!(
                    "echo $$ > '{}'\n{spawn}\nread -r _ < '{}'\n: > '{}'\nexit 0",
                    pid_file.display(),
                    finish.display(),
                    done.display()
                ),
            );
            let root_path = root.path().to_path_buf();
            let cancel = ReadyCancel::new().expect("cancel");
            let trigger = cancel.clone();
            let runner =
                thread::spawn(move || start_standalone(&root_path, &root_path, timeout, &cancel));
            let mut child = Descendant::attach(&root, name);
            if want == StartOutcome::Cancelled {
                trigger.close_write_without_flag();
            }
            assert_eq!(runner.join().expect("поток").expect(name), want);
            assert!(!trigger.is_cancelled());
            child.assert_alive();
            let s99: libc::pid_t =
                fs::read_to_string(&pid_file).expect("pid").trim().parse().expect("число");
            // Открыт и на чтение: запись не повиснет, если S99firc убит.
            let mut finish = OpenOptions::new().read(true).write(true).open(&finish).expect("finish");
            finish.write_all(b"x\n").expect("завершение S99firc");
            assert!(wait_pid_reaped(s99, Duration::from_secs(30)), "S99firc не должен стать зомби");
            assert!(done.exists(), "{name}: S99firc обязан дойти до конца сам");
            // SAFETY: как выше.
            let sid = unsafe { libc::getsid(child.pid) };
            assert_ne!(sid, own_sid);
            unsafe { libc::kill(-sid, libc::SIGKILL) };
        }
    }
}
