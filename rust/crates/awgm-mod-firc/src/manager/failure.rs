//! Отказ операции жизненного цикла в форме контракта (`MODULES.md` §0).

use std::fmt;

use awgm_proto::core::CoreError;
use serde_json::Value;

use super::*;

/// Отказ операции модуля в форме контракта (`MODULES.md` §0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub details: Option<Value>,
}

impl Failure {
    pub fn new(status: u16, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(500, "internal", message)
    }

    pub fn busy() -> Self {
        Self::new(409, "firc.busy", "идёт другая операция FIRC")
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(503, "unavailable", message)
    }

    pub fn owner_user(action: &str) -> Self {
        Self::new(
            409,
            "firc.owner_user",
            format!("FIRC не передан под управление AWGM: действие {action} недоступно"),
        )
    }

    pub fn not_ready(info: &PackageInfo) -> Self {
        let message = match info {
            PackageInfo::Absent => "пакет firc не установлен".to_owned(),
            PackageInfo::Unsupported(reason) => format!("пакет firc не поддерживается: {reason}"),
            PackageInfo::Ready { version } => format!("пакет firc {version} не готов"),
        };
        Self::new(409, "firc.not_ready", message)
    }

    pub fn from_core(error: CoreError) -> Self {
        match error {
            CoreError::Api { status, body } => Self {
                status,
                code: body.code,
                message: body.message,
                details: body.details,
            },
            CoreError::Transport(message) => Self::new(
                503,
                "unavailable",
                format!("ядро недоступно: {message}"),
            ),
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

/// Отказ восстановления/возврата: `ownership_returned` — владелец уже записан
/// `user` (и метка/право приведены), не удалось только запустить `S99firc`.
#[derive(Debug, Clone)]
pub(crate) struct RecoveryFailure {
    pub(crate) failure: Failure,
    pub(crate) ownership_returned: bool,
}

impl RecoveryFailure {
    pub(super) fn incomplete(failure: Failure) -> Self {
        Self {
            failure,
            ownership_returned: false,
        }
    }

    pub(super) fn returned(failure: Failure) -> Self {
        Self {
            failure,
            ownership_returned: true,
        }
    }
}

pub(super) fn with_message(mut failure: Failure, message: String) -> Failure {
    failure.message = message;
    failure
}

pub(super) fn with_reason(what: &str, reason: &str) -> String {
    if reason.is_empty() {
        what.to_owned()
    } else {
        format!("{what}: {reason}")
    }
}

pub(super) fn release_failure(outcome: ReleaseOutcome) -> Failure {
    match outcome {
        ReleaseOutcome::Released => unreachable!("успешный --release не является отказом"),
        ReleaseOutcome::NotReleased { reason } => Failure::new(
            409,
            "firc.not_released",
            with_reason(
                "очистка правил FIRC не подтверждена: fircd ещё работает или уборка не закончена",
                &reason,
            ),
        ),
        ReleaseOutcome::Unsupported { reason } => Failure::new(
            409,
            "firc.release_unsupported",
            with_reason("fircd не поддерживает --release — обновите FIRC", &reason),
        ),
        ReleaseOutcome::Failed { exit, reason } => Failure::new(
            502,
            "firc.release_failed",
            with_reason(&format!("fircd --release завершился ({exit})"), &reason),
        ),
        ReleaseOutcome::Timeout { reason } => {
            Failure::new(502, "firc.release_failed", format!("fircd --release: {reason}"))
        }
        ReleaseOutcome::Cancelled => {
            Failure::unavailable("fircd --release отменена остановкой модуля")
        }
    }
}

pub(super) fn release_error_failure(error: ReleaseError) -> Failure {
    Failure::new(502, "firc.release_failed", error.to_string())
}

pub(super) fn init_failure(error: InitError) -> Failure {
    Failure::new(502, "firc.standalone_failed", error.to_string())
}

pub(super) fn spawn_failure(error: SpawnError) -> Failure {
    Failure::new(
        502,
        "firc.launch_failed",
        format!("fircd не запущен: {error}"),
    )
}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Self {
        Failure::internal(error.to_string())
    }
}
