//! Причина состояния модуля в `GET /api/modules`: код для перевода в панели и готовый русский текст.

use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

use serde::Serialize;
use serde_json::json;

use super::*;

/// Форма причины — тело ошибки контракта, код в нём — имя варианта `ReasonCode`.
pub use awgm_proto::error::ErrorBody as Reason;
use awgm_proto::error::WireCode;

/// Перевод каждого кода — в `componentReason.ts` панели; её тест читает список отсюда.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    /// Чем — в тексте.
    FilesDamaged,
    /// `details.contract` — контракт этого ядра.
    WrongContract,
    /// `details.core` — самая ранняя годная версия ядра.
    NeedsCore,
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
    /// Список назвал компонент, но не под этот AWG Manager.
    NoVersion,
    /// Прежнюю версию срезали ради новой, а та не загрузилась.
    UpdateUnfinished,
    /// Внешние файлы записаны не все (`Unrestored`).
    RestoreIncomplete,
}

impl WireCode for ReasonCode {}

/// Причина `outdated`. Модулю каталога под другой контракт её даёт каталог выпуска (`http::module_out`).
pub(super) fn outdated_reason(name: &ModuleName, why: &Misfit) -> Option<Reason> {
    match why {
        Misfit::Core(v) => Some(needs_core(v)),
        Misfit::Contract => name.is_third_party().then(|| Reason::new(ReasonCode::WrongContract, misfit_text(why)).with_details(json!({ "contract": CONTRACT }))),
    }
}

/// Почему версию каталога не поставить: она не для этого ядра.
pub(crate) fn no_version(why: &Misfit) -> Reason {
    match why {
        Misfit::Core(v) => needs_core(v),
        Misfit::Contract => Reason::new(ReasonCode::NoVersion, "нет версии для этого AWG Manager"),
    }
}

fn needs_core(v: &str) -> Reason {
    Reason::new(ReasonCode::NeedsCore, misfit_text(&Misfit::Core(v.to_owned()))).with_details(json!({ "core": v }))
}

pub(super) fn unfinished() -> Reason {
    Reason::new(ReasonCode::UpdateUnfinished, "обновление не закончено: новая версия не загрузилась; настройки целы, нажмите «Обновить» ещё раз")
}

/// Процесс кончился сам, не кодом 0.
pub(super) fn ended_reason(status: Option<ExitStatus>) -> Reason {
    let how = |code| Reason::new(code, crate::sys::process::ended(status));
    match (status.and_then(|s| s.code()), status.and_then(|s| s.signal())) {
        (Some(c), _) => how(ReasonCode::Exited).with_details(json!({ "code": c })),
        (None, Some(s)) => how(ReasonCode::Killed).with_details(json!({ "signal": s })),
        (None, None) => how(ReasonCode::ExitUnknown),
    }
}
