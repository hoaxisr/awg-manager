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
    /// От версии остался один манифест (П9): её срезали ради новой, а та не встала. Запускать нечего.
    pub bare: bool,
    /// Страницы модуля — куски одной сборки с оболочкой (входа `ui/index.js` нет): открываются только под ядром того же
    /// выпуска.
    pub shell_pages: bool,
}

impl Installed {
    /// Чем модуль не годится этому ядру.
    pub(crate) fn misfit(&self) -> Option<Misfit> {
        let parted = self.shell_pages && self.manifest.version != crate::VERSION;
        self.manifest.misfit(crate::VERSION).or(parted.then_some(Misfit::Contract))
    }

    /// Запускается под этим ядром.
    pub(super) fn fits(&self) -> bool {
        !self.bare && self.misfit().is_none()
    }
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
    /// Манифест целиком не разобрать, но он — не для этого ядра (Q11): в списке модуль `outdated`.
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
            Found::Foreign(f) => reason::outdated_reason(&f.name, &f.why),
        }
    }
}

pub(super) const NO_KMOD: &str = "компоненту нужен модуль ядра роутера: это не поддерживается";

/// Чем негодный модуль не подошёл, словами.
pub(crate) fn misfit_text(why: &Misfit) -> String {
    match why {
        Misfit::Core(v) => format!("нужен AWG Manager не старее {v}"),
        Misfit::Contract => format!("нужна версия компонента для контракта {CONTRACT}"),
    }
}
