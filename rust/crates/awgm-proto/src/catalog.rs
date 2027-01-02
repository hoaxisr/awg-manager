//! Каталог компонентов (installer.md): какие модули есть, откуда их качать и чем проверять. Версии у самого
//! каталога нет — она у каждой записи. Незнакомое поле разбору не мешает: каталог бывает новее ядра.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::lenient;
use crate::manifest::{L10n, Misfit, ShellSection, misfit};
use crate::name::ModuleName;

mod check;

/// Причина, с которой ядро без feature `dev` отвергает каталог; по ней его узнаёт `awgm-devkit up`.
pub const FILE_URL_DEV_ONLY: &str = "ссылка file:/// только в dev-сборке";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Catalog {
    pub modules: Vec<Entry>,
    /// Сторонние в нашем списке (B29): ядро только показывает, ставятся они по ссылке (`probe`).
    pub external: Vec<External>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct External {
    pub name: ModuleName,
    pub title: L10n,
    pub description: L10n,
    pub group: ShellSection,
    pub author: String,
    /// Архитектура → постоянная ссылка на последний выпуск автора.
    pub archives: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub name: ModuleName,
    pub version: String,
    /// Номер контракта, под который собран модуль.
    pub contract: u32,
    /// Наименьшая версия ядра (`requires.core` манифеста).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<String>,
    pub title: L10n,
    pub description: L10n,
    pub group: ShellSection,
    /// Адреса страниц (`ui.routes` манифеста): о модуле, который не установлен, панель узнаёт их отсюда.
    pub routes: Vec<String>,
    /// «Что нового», бывает в несколько строк.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<L10n>,
    pub requires: Vec<ModuleName>,
    /// Группа движков (`exclusive.group` манифеста): в группе установлен один модуль (B5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusive: Option<String>,
    /// Ключ — архитектура сборки модуля.
    pub archives: BTreeMap<String, Archive>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Archive {
    pub url: String,
    pub size: u64,
    pub unpacked_size: u64,
    pub sha256: String,
    /// Тот же архив без движка: для обновления, когда движок у стоящей версии тот же.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<Light>,
}

/// Облегчённый архив: он и файлы `reuse` вместе — ровно полный. `unpacked_size` — без `reuse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Light {
    pub url: String,
    pub size: u64,
    pub unpacked_size: u64,
    pub sha256: String,
    /// Путь пропущенного файла → его sha256.
    pub reuse: BTreeMap<String, String>,
}

impl Light {
    /// Чем качать: облегчённый архив как самостоятельный.
    pub fn archive(&self) -> Archive {
        Archive { url: self.url.clone(), size: self.size, unpacked_size: self.unpacked_size, sha256: self.sha256.clone(), light: None }
    }
}

impl Entry {
    /// `None` — ядру версии `core_version` модуль годен; правило то же, что у манифеста.
    pub fn misfit(&self, core_version: &str) -> Option<Misfit> {
        misfit(Some(self.contract), self.core.as_deref(), core_version)
    }
}

/// serde приводит негодное значение целиком, а в ссылке бывает строка запроса.
fn why(e: &serde_json::Error) -> String {
    Some(e.to_string()).filter(|e| !e.contains("://")).unwrap_or_else(|| "ссылка не на своём месте".to_owned())
}

/// Записи списка `list`; отказ называет запись: в полученном каталоге строка и столбец ничего не скажут.
fn entries<T: DeserializeOwned>(list: &str, from: Vec<Value>) -> Result<Vec<T>, String> {
    let one = |(i, v): (usize, Value)| {
        let name = v["name"].as_str().and_then(|n| n.parse::<ModuleName>().ok());
        lenient::from_value(v).map_err(|e| {
            let at = name.map_or_else(|| format!("{list}[{i}]"), |n| n.to_string());
            format!("каталог: {at}: {}", why(&e))
        })
    };
    from.into_iter().enumerate().map(one).collect()
}

impl Catalog {
    pub fn parse(bytes: &[u8]) -> Result<Catalog, String> {
        #[derive(Deserialize)]
        struct Lists {
            modules: Vec<Value>,
            #[serde(default)]
            external: Vec<Value>,
        }
        let l: Lists = serde_json::from_slice(bytes).map_err(|e| format!("каталог: {}", why(&e)))?;
        let c = Catalog { modules: entries("modules", l.modules)?, external: entries("external", l.external)? };
        c.check()?;
        Ok(c)
    }

    pub fn get(&self, name: &str) -> Option<&Entry> {
        self.modules.iter().find(|e| e.name.as_str() == name)
    }

    /// `names` и их зависимости без повторов, зависимости первыми. Имя вне каталога остаётся
    /// в списке как есть: решает вызывающий (`get` вернёт `None`).
    pub fn order(&self, names: &[ModuleName]) -> Vec<ModuleName> {
        fn visit(c: &Catalog, n: &ModuleName, out: &mut Vec<ModuleName>) {
            if out.contains(n) {
                return;
            }
            if let Some(e) = c.get(n.as_str()) {
                for d in &e.requires {
                    visit(c, d, out);
                }
            }
            out.push(n.clone());
        }
        let mut out = Vec::new();
        for n in names {
            visit(self, n, &mut out);
        }
        out
    }
}

#[cfg(test)]
mod tests;
