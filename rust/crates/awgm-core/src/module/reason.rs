//! Причина состояния модуля в `GET /api/modules`: код для перевода в панели и готовый русский текст.

use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

use serde::Serialize;
use serde_json::{Value, json};

use super::*;

/// Перевод каждого кода — в `componentReason.ts` панели; её тест читает список отсюда.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    /// Чем — в тексте.
    FilesDamaged,
    /// `details.contract` — контракт этого ядра.
    WrongContract,
    NoKmod,
    /// `details.module` — имя недостающего.
    ModuleMissing,
    /// Процесс не запущен: отказ системы — в тексте.
    StartFailed,
    /// `details.seconds` — срок.
    NotReady,
    /// Код 78: файл данных или версия; слова модуля (последняя строка `E `) — в тексте.
    Refused,
    /// Код 69 без `POST /blocked`.
    BlockedUnnamed,
    /// Код 75 при живом ядре.
    EventsLost,
    /// `details.code`.
    Exited,
    /// `details.signal`.
    Killed,
    ExitUnknown,
    /// `details.pid`.
    PriorAlive,
    /// Отказ системы — в тексте.
    PriorUnknown,
    PriorGone,
    NotInRelease,
    CatalogUnread,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reason {
    pub code: ReasonCode,
    pub message: String,
    /// Без чего перевод неполон.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl Reason {
    pub fn new(code: ReasonCode, message: impl Into<String>) -> Reason {
        Reason { code, message: message.into(), details: None }
    }

    pub(super) fn with(self, details: Value) -> Reason {
        Reason { details: Some(details), ..self }
    }

    pub(super) fn wrong_contract() -> Reason {
        Reason::new(ReasonCode::WrongContract, wrong_contract()).with(json!({ "contract": CONTRACT }))
    }

    /// Процесс кончился сам, не кодом 0.
    pub(super) fn ended(status: Option<ExitStatus>) -> Reason {
        let how = |code| Reason::new(code, crate::sys::process::ended(status));
        match (status.and_then(|s| s.code()), status.and_then(|s| s.signal())) {
            (Some(c), _) => how(ReasonCode::Exited).with(json!({ "code": c })),
            (None, Some(s)) => how(ReasonCode::Killed).with(json!({ "signal": s })),
            (None, None) => how(ReasonCode::ExitUnknown),
        }
    }
}
