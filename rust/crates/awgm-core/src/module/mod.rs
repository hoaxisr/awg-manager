//! Модули ядра: реестр установленных (манифесты, pid процессов). Надзор за процессами,
//! действия и список — задача 9; здесь — то, что нужно `core.sock` для опознания.

use std::path::PathBuf;
use std::sync::Arc;

use awgm_proto::events::Dep;
use awgm_proto::manifest::Manifest;
use awgm_proto::name::ModuleName;

/// Установленный модуль: манифест и каталог распакованного архива.
pub struct Installed {
    pub manifest: Arc<Manifest>,
    #[expect(dead_code, reason = "`AWGM_MODULE_DIR` при запуске — надзор (задача 9)")]
    pub dir: PathBuf,
}

#[derive(Clone)]
pub struct Modules {
    x: Arc<Vec<(Installed, Option<i32>)>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReadyError {
    /// Модуль собран не с этой версией ядра (MODULES.md §4): 409 `version_mismatch`.
    VersionMismatch,
}

impl Modules {
    fn find(&self, name: &str) -> Option<&(Installed, Option<i32>)> {
        self.x.iter().find(|(i, _)| i.manifest.name.as_str() == name)
    }

    pub fn manifest(&self, name: &str) -> Option<Arc<Manifest>> {
        self.find(name).map(|(i, _)| i.manifest.clone())
    }

    /// pid процесса модуля, запущенного ядром; `None` — не запущен.
    pub fn pid(&self, name: &str) -> Option<i32> {
        self.find(name).and_then(|(_, pid)| *pid)
    }

    /// `POST /ready`: версия модуля — версия ядра (выпуск один). Переход в `running` — задача 9.
    pub async fn ready(&self, _name: &ModuleName, version: &str) -> Result<(), ReadyError> {
        if version == crate::VERSION { Ok(()) } else { Err(ReadyError::VersionMismatch) }
    }

    /// `POST /blocked`: регистрация ожидания зависимости — задача 9.
    pub async fn blocked(&self, _name: &ModuleName, _dep: Dep) {}

    /// Реестр без процессов: манифесты и заданные pid. Тесты `coresock_*`; задача 9 его сохраняет.
    #[cfg(test)]
    pub(crate) fn fixed(mods: Vec<(Installed, Option<i32>)>) -> Modules {
        Modules { x: Arc::new(mods) }
    }
}
