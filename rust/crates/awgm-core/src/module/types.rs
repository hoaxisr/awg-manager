//! Что известно о модуле на носителе: откуда он, годен ли и чем негоден.

use super::*;

/// Откуда модуль.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Каталог модулей (`disk`).
    Disk,
    /// `serve --module` dev-сборки.
    #[cfg(feature = "dev")]
    Flag,
}

/// Установленный модуль: манифест и каталог распакованного архива.
#[derive(Debug, Clone)]
pub struct Installed {
    pub manifest: Arc<Manifest>,
    pub dir: PathBuf,
    pub source: Source,
    /// От прежней версии остался один манифест (П9): запускать нечего.
    pub bare: bool,
}

/// Модуль установлен, но файлы его негодны (B14): в списке он `failed` с этой причиной.
#[derive(Debug, Clone)]
pub struct Broken {
    pub name: ModuleName,
    /// `None` — манифест не прочитан.
    pub version: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub enum Found {
    Ok(Installed),
    Broken(Broken),
    /// Сторонний под другой контракт, манифест целиком не разобрать (Q11): в списке он `outdated`.
    Foreign(Foreign),
}

impl Found {
    pub fn name(&self) -> &ModuleName {
        match self {
            Found::Ok(i) => &i.manifest.name,
            Found::Broken(b) => &b.name,
            Found::Foreign(f) => &f.name,
        }
    }

    /// `None` — файлы повреждены или контракт чужой.
    pub(super) fn installed(&self) -> Option<&Installed> {
        if let Found::Ok(i) = self { Some(i) } else { None }
    }

    /// Хук удаления запустить нечем.
    pub(super) fn hookless(&self) -> bool {
        self.installed().is_none_or(|i| i.bare)
    }

    /// `None` — не прочитана.
    pub(super) fn version(&self) -> Option<&str> {
        match self {
            Found::Ok(i) => Some(&i.manifest.version),
            Found::Broken(b) => b.version.as_deref(),
            Found::Foreign(f) => f.version.as_deref(),
        }
    }

    /// Чем негоден; у исправного — `None`.
    pub(super) fn reason(&self) -> Option<Reason> {
        match self {
            Found::Ok(_) => None,
            Found::Broken(b) => Some(Reason::new(ReasonCode::FilesDamaged, &b.reason)),
            Found::Foreign(_) => Some(reason::wrong_contract_reason()),
        }
    }
}

pub(super) const NO_KMOD: &str = "компоненту нужен модуль ядра роутера: это не поддерживается";

/// Причина `outdated` стороннего модуля (Q11).
pub(crate) fn wrong_contract() -> String {
    format!("нужна версия компонента для контракта {CONTRACT}")
}
