//! Отказы готовности, действий и хука.

use super::*;

#[derive(Debug, PartialEq, Eq)]
pub enum ReadyError {
    /// Модуль собран не с этой версией ядра, сторонний — не с этим контрактом (MODULES.md §4): 409 `version_mismatch`.
    VersionMismatch,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ActionError {
    NotFound,
    Conflict(ModuleState),
    /// Прежний процесс держит замок и не снялся; готовая причина.
    Prior(ModuleState, String),
    /// Модули остановлены (`shutdown`).
    Closed,
    /// Отказ системы: файл данных не удалён; не проверить, жив ли прежний процесс.
    Io(String),
}

/// Чем не удался хук удаления (`Claim::hook`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookError {
    /// Причина — для панели: последняя строка `E ` хука, иначе код, сигнал, срок или отказ
    /// запуска.
    Failed(String),
    /// Ядро останавливается.
    Closed,
}
