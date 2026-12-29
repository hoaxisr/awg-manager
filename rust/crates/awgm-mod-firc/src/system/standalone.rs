//! Отдельная служба `S99firc`: `stop`, `start` и `restart` (B32, B36).

use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use super::STOP_GRACE;
use crate::command::{self, OnAbort, RunOutcome, Session};
use crate::process::{ExitInfo, ReadyCancel};

const INIT_SCRIPT: &str = "opt/etc/init.d/S99firc";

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

/// `S99firc <action>`; скрипта нет — отказ.
fn init_command(root: &Path, action: &str) -> Result<Command, InitError> {
    let script = root.join(INIT_SCRIPT);
    if !script.try_exists().map_err(InitError::Io)? {
        return Err(InitError::ScriptMissing(script));
    }
    let mut cmd = Command::new(&script);
    cmd.arg(action);
    Ok(cmd)
}

fn stop_standalone_command(
    root: &Path,
    tmp_dir: &Path,
    timeout: Duration,
    grace: Duration,
    cancel: &ReadyCancel,
) -> Result<StopOutcome, InitError> {
    let cmd = init_command(root, "stop")?;
    let outcome = command::run_with(
        cmd,
        None,
        timeout,
        Session::Inherit,
        OnAbort::Kill {
            signal: Some((libc::SIGTERM, grace)),
            outlives: false,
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
    let cmd = init_command(root, action)?;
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
