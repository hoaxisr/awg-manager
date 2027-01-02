//! Строки списка компонентов в `GET /api/modules/catalog`.

use awgm_proto::catalog::Catalog;
use awgm_proto::manifest::Misfit;

use super::*;
use crate::module::ModuleInfo;
use crate::module::install::Usage;

/// Компонент, у которого есть архив под это железо (В1). Версию не для этого ядра показывает тоже: поставить её нельзя.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct EntryOut<'a> {
    name: &'a ModuleName,
    title: &'a L10n,
    description: &'a L10n,
    group: ShellSection,
    /// Адреса страниц.
    routes: &'a [String],
    requires: &'a [ModuleName],
    #[serde(skip_serializing_if = "Option::is_none")]
    exclusive: Option<&'a str>,
    version: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<&'a L10n>,
    /// Какой AWG Manager нужен этой версии; нынешний годен — ключа нет.
    #[serde(skip_serializing_if = "Option::is_none")]
    needs_core: Option<String>,
    /// Версия — под другой контракт: для этого AWG Manager её нет. Обычно ключа нет.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    no_version: bool,
    /// Сколько скачает установка или обновление сейчас.
    size: u64,
    unpacked_size: u64,
    /// Сколько займёт на этом накопителе.
    disk_bytes: u64,
    installed: bool,
    /// Не установлен или версия не прочитана — ключа нет.
    #[serde(skip_serializing_if = "Option::is_none")]
    installed_version: Option<&'a str>,
    /// «Обновить все» поставит `version` вместо `installedVersion`.
    update: bool,
}

/// Сторонний из нашего списка (B29): только с архивом под это железо. Ссылка — из репозитория, целиком.
#[derive(Serialize)]
pub(super) struct ExternalOut<'a> {
    name: &'a ModuleName,
    title: &'a L10n,
    description: &'a L10n,
    group: ShellSection,
    author: &'a str,
    url: &'a str,
    installed: bool,
}

pub(super) fn entries<'a>(c: &'a Catalog, list: &'a [ModuleInfo], usage: &Usage) -> Vec<EntryOut<'a>> {
    let of = |e: &'a awgm_proto::catalog::Entry| {
        let ar = e.archives.get(ARCH)?;
        let own = list.iter().find(|m| m.name == e.name);
        let misfit = e.misfit(crate::VERSION);
        Some(EntryOut {
            name: &e.name,
            title: &e.title,
            description: &e.description,
            group: e.group,
            routes: &e.routes,
            requires: &e.requires,
            exclusive: e.exclusive.as_deref(),
            version: &e.version,
            notes: e.notes.as_ref(),
            no_version: misfit == Some(Misfit::Contract),
            needs_core: if let Some(Misfit::Core(v)) = misfit { Some(v) } else { None },
            size: usage.light.get(&e.name).copied().unwrap_or(ar.size),
            unpacked_size: ar.unpacked_size,
            disk_bytes: disk::packed(ar.unpacked_size, usage.ubifs),
            installed: own.is_some(),
            installed_version: own.and_then(|m| m.version.as_deref()),
            update: usage.updates.contains(&e.name),
        })
    };
    c.modules.iter().filter_map(of).collect()
}

pub(super) fn external<'a>(c: &'a Catalog, list: &[ModuleInfo]) -> Vec<ExternalOut<'a>> {
    let of = |e: &'a awgm_proto::catalog::External| {
        Some(ExternalOut {
            url: e.archives.get(ARCH)?,
            name: &e.name,
            title: &e.title,
            description: &e.description,
            group: e.group,
            author: &e.author,
            installed: list.iter().any(|m| m.name == e.name),
        })
    };
    c.external.iter().filter_map(of).collect()
}
