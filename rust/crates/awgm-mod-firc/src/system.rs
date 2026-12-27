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
/// ждёт до 60 с, прежде чем добить `fircd`, и ещё до 5 с добивает цикл/хвост.
pub const MIN_STOP_STANDALONE_TIMEOUT: Duration = Duration::from_secs(75);
/// Минимальный рекомендуемый срок для [`start_standalone`] в обычной операции:
/// `S99firc start` ждёт готовности до 60 с и вычитывает хвост до 65 с; отдельный
/// от срока [`stop_standalone`], чтобы не смешивать бюджеты команд.
pub const MIN_START_STANDALONE_TIMEOUT: Duration = Duration::from_secs(70);
/// Окно загрузки роутера в S99firc (`UPTIME_MAX_BORDER=300`): код 255 в нём
/// означает, что цикл скрипта продолжает запуск `fircd` сам, до 5 минут.
const BOOT_WINDOW_SECS: f64 = 300.0;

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
    /// Код 255 в окне загрузки роутера: `S99firc` уже оставил свой цикл
    /// автоповтора, который сам поднимает `fircd` до 5 минут; это не отказ.
    Deferred { reason: String },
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

/// Запускает `/opt/bin/fircd --config /opt/etc/firc/firc.conf --output-floor warn --release` в группе
/// процесса модуля (без `setsid`), захватывая вывод через `O_TMPFILE` в `tmp_dir`.
/// При отсутствии бинаря возвращает [`ReleaseError::BinaryMissing`] (fail-closed, B25).
pub fn run_release(
    root: &Path,
    tmp_dir: &Path,
    timeout: Duration,
    cancel: &ReadyCancel,
) -> Result<ReleaseOutcome, ReleaseError> {
    release_command(root, tmp_dir, timeout, STOP_GRACE, Some(cancel))
}

/// То же в жёстком бюджете `budget`: пауза SIGTERM после снятия по сроку входит
/// в бюджет (не больше четверти, но не больше штатных 2 с).
pub(crate) fn run_release_bounded(
    root: &Path,
    tmp_dir: &Path,
    budget: Duration,
    cancel: Option<&ReadyCancel>,
) -> Result<ReleaseOutcome, ReleaseError> {
    let grace = STOP_GRACE.min(budget / 4);
    let timeout = budget.saturating_sub(grace);
    release_command(root, tmp_dir, timeout, grace, cancel)
}

fn release_command(
    root: &Path,
    tmp_dir: &Path,
    timeout: Duration,
    grace: Duration,
    cancel: Option<&ReadyCancel>,
) -> Result<ReleaseOutcome, ReleaseError> {
    let bin = package::binary_path(root);
    if !bin.try_exists().map_err(ReleaseError::Io)? {
        return Err(ReleaseError::BinaryMissing(bin));
    }
    let conf = root.join(CONF_PATH);
    let mut cmd = Command::new(&bin);
    cmd.arg("--config").arg(&conf).args(["--output-floor", "warn", "--release"]);
    let outcome = command::run_with(
        cmd,
        None,
        timeout,
        Session::Inherit,
        OnAbort::Kill {
            signal: Some((libc::SIGTERM, grace)),
        },
        cancel,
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
        RunOutcome::Cancelled(_) | RunOutcome::CancelledBeforeSpawn => ReleaseOutcome::Cancelled,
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
    stop_standalone_command(root, tmp_dir, timeout, STOP_GRACE, cancel)
}

/// `S99firc stop` в жёстком бюджете `budget` вместе с паузой SIGTERM.
pub(crate) fn stop_standalone_bounded(
    root: &Path,
    tmp_dir: &Path,
    budget: Duration,
    cancel: &ReadyCancel,
) -> Result<StopOutcome, InitError> {
    let grace = STOP_GRACE.min(budget / 4);
    let timeout = budget.saturating_sub(grace);
    stop_standalone_command(root, tmp_dir, timeout, grace, cancel)
}

fn stop_standalone_command(
    root: &Path,
    tmp_dir: &Path,
    timeout: Duration,
    grace: Duration,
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
            signal: Some((libc::SIGTERM, grace)),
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
        RunOutcome::Cancelled(_) | RunOutcome::CancelledBeforeSpawn => StopOutcome::Cancelled,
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
///
/// Код `255` в окне загрузки — не конец: цикл `S99firc` ещё до 5 минут сам поднимает `fircd`.
pub fn start_standalone(
    root: &Path,
    tmp_dir: &Path,
    timeout: Duration,
    cancel: &ReadyCancel,
) -> Result<StartOutcome, InitError> {
    standalone_start_action(root, tmp_dir, timeout, cancel, "start")
}

/// Запускает `/opt/etc/init.d/S99firc restart` с теми же гарантиями D1, что и
/// [`start_standalone`]: отдельная сессия, никаких сигналов сессии, фоновый reap.
/// Нужен при восстановлении после прерванного `stop`, когда прежний `fircd`
/// ещё держит сокет: `start` увидел бы «already running» и вышел с кодом 0.
pub fn restart_standalone(
    root: &Path,
    tmp_dir: &Path,
    timeout: Duration,
    cancel: &ReadyCancel,
) -> Result<StartOutcome, InitError> {
    standalone_start_action(root, tmp_dir, timeout, cancel, "restart")
}

fn standalone_start_action(
    root: &Path,
    tmp_dir: &Path,
    timeout: Duration,
    cancel: &ReadyCancel,
    action: &str,
) -> Result<StartOutcome, InitError> {
    let script = root.join(INIT_SCRIPT);
    if !script.try_exists().map_err(InitError::Io)? {
        return Err(InitError::ScriptMissing(script));
    }
    let mut cmd = Command::new(&script);
    cmd.arg(action);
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
        RunOutcome::Exited(out) if out.status.code() == Some(255) && boot_window(root) => {
            StartOutcome::Deferred { reason: out.reason() }
        }
        RunOutcome::Exited(out) => StartOutcome::Failed {
            exit: out.exit(),
            reason: out.reason(),
        },
        RunOutcome::StillRunning => StartOutcome::StillStarting,
        RunOutcome::CancelledDetached | RunOutcome::CancelledBeforeSpawn => StartOutcome::Cancelled,
        RunOutcome::Timeout(_) | RunOutcome::Cancelled(_) => {
            unreachable!("OnAbort::LeaveRunning не возвращает kill-исходы")
        }
    })
}

/// Окно загрузки S99firc: uptime <= 300 с или его первый запуск (`FIRSTRUN`)
/// был не раньше чем 300 с назад. `/proc/uptime` и `/tmp/firc-init` берутся под
/// `root`, поэтому тесты воспроизводят окно герметично; без uptime — не окно.
fn boot_window(root: &Path) -> bool {
    let Some(now) = read_uptime(&root.join("proc/uptime")) else {
        return false;
    };
    if now <= BOOT_WINDOW_SECS {
        return true;
    }
    read_uptime(&root.join("tmp/firc-init/.first-run"))
        .is_some_and(|first| now >= first && now - first <= BOOT_WINDOW_SECS)
}

fn read_uptime(path: &Path) -> Option<f64> {
    fs::read_to_string(path)
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_script::script;
    use awgm_devkit::TmpDir;
    use std::io::{Read, Write};
    use std::thread;

    /// Срок, который не должен выйти: проверяется событие, а не время.
    const NEVER: Duration = Duration::from_secs(3600);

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
        fn script(root: &TmpDir, name: &str) -> String {
            let (ask, reply) = (root.fifo(&format!("{name}.ask")), root.fifo(&format!("{name}.reply")));
            format!(
                "/bin/sh -c 'exec 3>\"{}\" 4<\"{}\"; echo $$ >&3; read -r _ <&4; echo y >&3; exec /bin/sleep 30' &",
                reply.display(),
                ask.display()
            )
        }

        /// Дождаться запуска потомка.
        fn attach(root: &TmpDir, name: &str) -> Self {
            let mut reply = File::open(root.join(format!("{name}.reply"))).expect("reply");
            let ask = OpenOptions::new()
                .write(true)
                .open(root.join(format!("{name}.ask")))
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

    // B14/Q9: disabled_present повторяет семантику stat (ошибка кроме ENOENT = присутствует);
    // set/remove идемпотентны и создают пустую метку.
    #[test]
    fn b14_disabled_flag_create_remove_and_error_semantics() {
        let root = TmpDir::new("firc");
        assert!(!disabled_present(&root));

        remove_disabled(&root).expect("удаление отсутствующей метки — успех");
        assert!(!disabled_present(&root));

        set_disabled(&root).expect("создание метки");
        assert!(disabled_present(&root));
        assert_eq!(
            fs::metadata(root.join(DISABLED_PATH))
                .expect("метаданные метки")
                .len(),
            0
        );
        set_disabled(&root).expect("повторное создание идемпотентно");
        assert!(disabled_present(&root));

        remove_disabled(&root).expect("снятие метки");
        assert!(!disabled_present(&root));

        // Файл на месте каталога даёт ENOTDIR != ENOENT → метка считается установленной.
        let blocker = TmpDir::new("firc");
        fs::create_dir_all(blocker.join("opt/etc")).expect("opt/etc");
        fs::write(blocker.join("opt/etc/firc"), "not a dir").expect("blocker");
        assert!(disabled_present(&blocker));
    }

    // B25: отсутствие /opt/bin/fircd не подтверждает очистку (fail-closed BinaryMissing).
    #[test]
    fn b25_run_release_fails_closed_without_binary() {
        let root = TmpDir::new("firc");
        let cancel = ReadyCancel::new().expect("cancel");
        let err = run_release(&root, &root, NEVER, &cancel)
            .expect_err("нет бинаря — отказ");
        assert!(matches!(err, ReleaseError::BinaryMissing(_)), "{err}");
    }

    // B25: run_release проверяет точный argv (--config <conf> --output-floor warn --release), наследует группу
    // модуля, различает коды 0/1/2/сигнал и возвращает очищенный хвост вывода.
    #[test]
    fn b25_run_release_checks_exact_argv_maps_codes_and_captures_reason() {
        let root = TmpDir::new("firc");
        let args_file = root.join("argv");
        let pgid_file = root.join("pgid");
        let cancel = ReadyCancel::new().expect("cancel");
        let want_conf = root.join(CONF_PATH).to_string_lossy().into_owned();
        // SAFETY: getpgid(0) возвращает группу текущего процесса.
        let own_pgid = unsafe { libc::getpgid(0) };

        // Код 0 + точный argv + pgid.
        script(
            &root,
            "opt/bin/fircd",
            &format!(
                "printf '%s\\n' \"$@\" > '{}'\nsed 's/.*) //' /proc/$$/stat | cut -d' ' -f3 > '{}'\nexit 0",
                args_file.display(),
                pgid_file.display()
            ),
        );
        assert_eq!(
            run_release(&root, &root, NEVER, &cancel).expect("exit 0"),
            ReleaseOutcome::Released
        );
        assert_eq!(
            read_lines(&args_file),
            ["--config", &want_conf, "--output-floor", "warn", "--release"]
        );
        let child_pgid: libc::pid_t = fs::read_to_string(&pgid_file)
            .expect("pgid")
            .trim()
            .parse()
            .expect("число");
        assert_eq!(child_pgid, own_pgid);

        // Код 1: stderr важнее stdout, URL заменён на [url].
        script(
            &root,
            "opt/bin/fircd",
            "echo 'stdout info'\necho 'stderr fail http://user:pass@example.com/sub' >&2\nexit 1",
        );
        assert_eq!(
            run_release(&root, &root, NEVER, &cancel).expect("exit 1"),
            ReleaseOutcome::NotReleased {
                reason: "stderr fail [url]".to_owned(),
            }
        );

        // Код 2: при пустом stderr берётся stdout с очисткой URL.
        script(
            &root,
            "opt/bin/fircd",
            "echo 'old binary https://example.com/docs'\nexit 2",
        );
        assert_eq!(
            run_release(&root, &root, NEVER, &cancel).expect("exit 2"),
            ReleaseOutcome::Unsupported {
                reason: "old binary [url]".to_owned(),
            }
        );

        // Код 1 без вывода → причина из статуса.
        script(&root, "opt/bin/fircd", "exit 1");
        assert_eq!(
            run_release(&root, &root, NEVER, &cancel)
                .expect("exit 1 empty"),
            ReleaseOutcome::NotReleased {
                reason: "код 1".to_owned(),
            }
        );

        // Сигнал.
        script(&root, "opt/bin/fircd", "kill -KILL $$");
        assert_eq!(
            run_release(&root, &root, NEVER, &cancel).expect("signal"),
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
        let root = TmpDir::new("firc");
        let armed = root.fifo("armed");
        script(
            &root,
            "opt/bin/fircd",
            &format!("printf x > '{}'\nexec /bin/sleep 30", armed.display()),
        );
        let cancel = ReadyCancel::new().expect("cancel");
        let trigger = cancel.clone();
        let root_path = root.to_path_buf();
        let runner = thread::spawn(move || {
            run_release(&root_path, &root_path, NEVER, &cancel)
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
        let root = TmpDir::new("firc");
        let cancel = ReadyCancel::new().expect("cancel");
        assert!(matches!(
            stop_standalone(&root, &root, NEVER, &cancel),
            Err(InitError::ScriptMissing(_))
        ));

        let args_file = root.join("argv");
        let pgid_file = root.join("pgid");
        // SAFETY: getpgid(0) без указателей.
        let own_pgid = unsafe { libc::getpgid(0) };
        script(
            &root,
            "opt/etc/init.d/S99firc",
            &format!(
                "printf '%s\\n' \"$@\" > '{}'\nsed 's/.*) //' /proc/$$/stat | cut -d' ' -f3 > '{}'\nexit 0",
                args_file.display(),
                pgid_file.display()
            ),
        );
        assert_eq!(
            stop_standalone(&root, &root, NEVER, &cancel)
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
        script(
            &root,
            "opt/etc/init.d/S99firc",
            "echo 'stop failed http://secret.example/x' >&2\nexit 255",
        );
        assert_eq!(
            stop_standalone(&root, &root, NEVER, &cancel)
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
        script(
            &root,
            "opt/etc/init.d/S99firc",
            &format!("printf x > '{}'\nexec /bin/sleep 30", armed_cancel.display()),
        );
        let cancel_run = ReadyCancel::new().expect("cancel");
        let trigger = cancel_run.clone();
        let root_path = root.to_path_buf();
        let runner = thread::spawn(move || {
            stop_standalone(&root_path, &root_path, NEVER, &cancel_run)
        });
        read_byte(&armed_cancel);
        trigger.close_write_without_flag();
        let res = runner.join().expect("поток").expect("stop cancel");
        assert!(!trigger.is_cancelled());
        assert_eq!(res, StopOutcome::Cancelled);

        // Таймаут.
        script(&root, "opt/etc/init.d/S99firc", "exec /bin/sleep 30");
        let res = stop_standalone(
            &root,
            &root,
            Duration::from_millis(200),
            &ReadyCancel::new().expect("cancel"),
        )
        .expect("stop timeout");
        assert!(matches!(res, StopOutcome::Timeout { .. }), "{res:?}");
    }

    // B36: start_standalone никогда не шлёт сигналы отдельной сессии (код 0, код 255,
    // таймаут, отмена через трубу). Подбор без зомби — `b36_reaper_leaves_no_zombie`.
    #[test]
    fn b36_start_standalone_never_kills_session() {
        let root = TmpDir::new("firc");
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
            script(
                &root,
                "opt/etc/init.d/S99firc",
                &format!("[ \"$1\" = start ]\n{spawn}\nread -r _ < '{}'\n{end}", finish.display()),
            );
            let root_path = root.to_path_buf();
            let cancel = ReadyCancel::new().expect("cancel");
            let runner = thread::spawn(move || {
                start_standalone(&root_path, &root_path, NEVER, &cancel)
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

        // Срок и отмена через трубу: и S99firc, и потомок живы; S99firc доходит до конца.
        for (name, timeout, want) in [
            ("timeout", Duration::from_millis(500), StartOutcome::StillStarting),
            ("cancel", NEVER, StartOutcome::Cancelled),
        ] {
            let finish = root.fifo(&format!("{name}.finish"));
            let done = root.fifo(&format!("{name}.done"));
            let spawn = Descendant::script(&root, name);
            script(
                &root,
                "opt/etc/init.d/S99firc",
                &format!(
                    "{spawn}\nexec 5>'{}'\nread -r _ < '{}'\necho >&5\nexit 0",
                    done.display(),
                    finish.display()
                ),
            );
            let root_path = root.to_path_buf();
            let cancel = ReadyCancel::new().expect("cancel");
            let trigger = cancel.clone();
            let runner =
                thread::spawn(move || start_standalone(&root_path, &root_path, timeout, &cancel));
            let mut child = Descendant::attach(&root, name);
            // Потомок дескриптора 5 не держит: конец файла — это конец самого S99firc.
            let mut done = File::open(&done).expect("done");
            if want == StartOutcome::Cancelled {
                trigger.close_write_without_flag();
            }
            assert_eq!(runner.join().expect("поток").expect(name), want);
            assert!(!trigger.is_cancelled());
            child.assert_alive();
            // Открыт и на чтение: запись не повиснет, если S99firc убит.
            let mut finish = OpenOptions::new().read(true).write(true).open(&finish).expect("finish");
            finish.write_all(b"x\n").expect("завершение S99firc");
            let mut end = Vec::new();
            done.read_to_end(&mut end).expect("конец S99firc");
            assert_eq!(end, b"\n", "{name}: S99firc обязан дойти до конца сам");
            // SAFETY: как выше.
            let sid = unsafe { libc::getsid(child.pid) };
            assert_ne!(sid, own_sid);
            unsafe { libc::kill(-sid, libc::SIGKILL) };
        }
    }
}
