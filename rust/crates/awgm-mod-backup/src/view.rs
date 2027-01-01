//! Ответы модуля (BEHAVIOR.md «Ручки»).

use awgm_proto::backup::CorePlan;
use awgm_proto::error::{ErrorBody, WireCode};
use awgm_proto::manifest::L10n;
use awgm_proto::name::ModuleName;
use serde::Serialize;

/// Часть ядра: туннели и настройки.
pub const CORE: &str = "core";

/// `GET /state`.
#[derive(Clone, Default, Serialize)]
pub struct View {
    pub operation: Option<Operation>,
    pub last: Option<Last>,
}

#[derive(Clone, Serialize)]
pub struct Operation {
    pub kind: Kind,
    /// У создания копии частей нет.
    pub parts: Vec<Part>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Export,
    Restore,
}

/// Итог последнего восстановления; время — секунды Unix.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Last {
    pub finished_at: u64,
    pub exported_at: u64,
    pub parts: Vec<Part>,
}

/// Часть копии: `core` или имя компонента.
#[derive(Clone, Serialize)]
pub struct Part {
    pub id: String,
    /// Компонента; `core` называет панель.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<L10n>,
    pub state: PartState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<ErrorBody>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PartState {
    Pending,
    Running,
    Restored,
    Skipped,
    Failed,
    /// Связь с ядром прервалась посреди части: сделано ли что-то, неизвестно.
    Unknown,
}

impl PartState {
    /// Для журнала.
    pub fn said(self) -> &'static str {
        match self {
            PartState::Pending | PartState::Running => "не закончено",
            PartState::Restored => "восстановлено",
            PartState::Skipped => "пропущено",
            PartState::Failed => "отказ",
            PartState::Unknown => "итог неизвестен",
        }
    }
}

/// `POST /check`: что сделает восстановление.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub exported_at: u64,
    pub core_version: String,
    /// `tunnels`, `deletes`, `restarts`.
    #[serde(flatten)]
    pub plan: CorePlan,
    pub modules: Vec<Verdict>,
}

/// Компонент в копии.
#[derive(Serialize)]
pub struct Verdict {
    pub name: ModuleName,
    pub title: L10n,
    pub verdict: Will,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<ErrorBody>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Will {
    Restore,
    Skip,
}

/// Причины, которые ставит сам модуль; остальные приходят от ядра (MODULES.md §1 «Резервная копия»).
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    /// Туннели и настройки не восстановлены; чем — в тексте. У компонента — поэтому не начат.
    TunnelsFailed,
    /// Туннели, которые пришлось бы удалить, сменились уже после ответа человеку; часть прежних могла быть удалена.
    DeletesChanged,
    /// Ядро останавливается, часть не начата.
    Stopping,
    /// Связь с ядром прервалась: у идущей части — итог неизвестен, остальные не начаты.
    ConnectionLost,
}

impl WireCode for ReasonCode {}
