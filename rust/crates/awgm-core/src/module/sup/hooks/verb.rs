//! Вызовы бинаря модуля с аргументом (MODULES.md §4): чем они отличаются друг от друга.

use awgm_proto::backup;

use super::super::*;

/// Чем кончился вызов; у `Scope` — «версия файлов», если её напечатали.
pub(crate) type Said = Result<Option<String>, HookError>;

#[derive(Clone, PartialEq)]
pub(crate) enum Verb {
    /// Снять правила за модулем, который кончился без перезапуска.
    Release,
    /// Хук удаления; кто ставится вместо модуля.
    Uninstall(Option<ModuleName>),
    /// Можно ли читать и писать файлы из `backup`; «версия файлов» из копии, если пишут.
    Scope(Option<String>),
}

impl Verb {
    /// Аргумент бинаря и переменная окружения сверх общих.
    pub(in crate::module::sup) fn call(&self) -> (&'static str, Option<(&'static str, &str)>) {
        match self {
            Verb::Release => ("release", None),
            Verb::Uninstall(by) => ("uninstall", by.as_ref().map(|n| (env::REPLACED_BY, n.as_str()))),
            Verb::Scope(v) => (backup::SCOPE_ARG, v.as_ref().map(|v| (env::BACKUP_VERSION, v.as_str()))),
        }
    }

    pub(in crate::module::sup) fn title(&self) -> &'static str {
        match self {
            Verb::Uninstall(_) => "хук удаления",
            _ => self.call().0,
        }
    }

    /// Отказ — в журнал и вызвавшему. У `Scope` это ответ модуля, а не сбой.
    pub(in crate::module::sup) fn refused(&self, name: &ModuleName, why: String) -> HookError {
        let line = format_args!("модуль {name}: {}: {why}", self.title());
        if let Verb::Scope(_) = self { log::info(line) } else { log::error(line) }
        HookError::Failed(why)
    }

    /// Запустить нечем. Удаление идёт без хука, остальные его шаги — как обычно (B14).
    pub(in crate::module::sup) fn no_bin(&self, name: &ModuleName, why: &str) -> Said {
        if let Verb::Uninstall(_) = self {
            log::warn(format_args!("модуль {name}: хук удаления пропущен: {why}"));
            return Ok(None);
        }
        Err(self.refused(name, why.to_owned()))
    }
}

/// «Версия файлов» — единственная строка stdout; пусто — её нет. Негодное не повторяется: что там, неизвестно.
pub(in crate::module::sup) fn version(name: &ModuleName, out: &[String]) -> Option<String> {
    match out {
        [] => None,
        [v] if backup::version_ok(v) => Some(v.clone()),
        _ => {
            log::warn(format_args!("модуль {name}: {}: в stdout не версия файлов, пропущено", backup::SCOPE_ARG));
            None
        }
    }
}
