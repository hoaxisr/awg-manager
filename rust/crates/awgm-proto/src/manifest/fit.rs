//! Годность модуля ядру: номер контракта и нужная версия ядра (MODULES.md §3).

use serde::Deserialize;
use serde_json::Value;

use super::{Manifest, version_ok};
use crate::CONTRACT;
use crate::name::ModuleName;
use crate::opkg::compare_versions;

/// Чем модуль не годится ядру.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Misfit {
    /// Нужно ядро не старее названного.
    Core(String),
    /// Номер контракта другой или не назван.
    Contract,
}

/// Одно правило манифесту и записи каталога; `core_version` — версия ядра. Нужное ядро смотрится первым: «обновите
/// ядро» говорит человеку, что делать, а номер контракта — нет.
pub(crate) fn misfit(contract: Option<u32>, core: Option<&str>, core_version: &str) -> Option<Misfit> {
    if let Some(need) = core.filter(|need| compare_versions(need, core_version).is_gt()) {
        return Some(Misfit::Core(need.to_owned()));
    }
    (contract != Some(CONTRACT)).then_some(Misfit::Contract)
}

impl Manifest {
    /// `None` — ядру версии `core_version` модуль годен. Версия самого модуля значения не имеет.
    pub fn misfit(&self, core_version: &str) -> Option<Misfit> {
        misfit(self.contract, self.requires.core.as_deref(), core_version)
    }
}

/// Модуль, которого это ядро не понимает: форма такого манифеста ему неизвестна, поэтому здесь только то, что
/// прочитано наверняка.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Foreign {
    pub name: ModuleName,
    /// `None` — поля нет или это не версия в нашем смысле.
    pub version: Option<String>,
    pub why: Misfit,
}

impl Foreign {
    /// Нестрогое чтение: незнакомые поля не мешают. `None` — модуль ядру годен либо имени с номером не прочитать;
    /// тогда судит `Manifest::parse`. Без номера контракта — компонент каталога бет 3–6; стороннему номер обязателен.
    pub fn read(bytes: &[u8], core_version: &str) -> Option<Foreign> {
        #[derive(Deserialize)]
        struct Head {
            name: ModuleName,
            #[serde(default)]
            contract: Option<u32>,
            #[serde(default)]
            version: Value,
            #[serde(default)]
            requires: Value,
        }
        let h: Head = serde_json::from_slice(bytes).ok()?;
        if h.contract.is_none() && h.name.is_third_party() {
            return None;
        }
        let version = |v: &Value| v.as_str().filter(|v| version_ok(v)).map(str::to_owned);
        let why = misfit(h.contract, version(&h.requires["core"]).as_deref(), core_version)?;
        Some(Foreign { name: h.name, version: version(&h.version), why })
    }
}

#[cfg(test)]
mod tests;
