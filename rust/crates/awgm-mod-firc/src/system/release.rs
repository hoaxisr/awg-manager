//! `fircd --release`: снятие правил и маршрутов (B25).

use std::error::Error;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use super::STOP_GRACE;
use crate::command::{self, OnAbort, RunOutcome, Session};
use crate::package;
use crate::process::{ExitInfo, ReadyCancel};

pub(super) const CONF_PATH: &str = "opt/etc/firc/firc.conf";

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
            outlives: false,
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
