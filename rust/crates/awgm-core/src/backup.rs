//! Части резервной копии настроек (docs/rust/behavior/backup.md): что в них входит, проверка и запись. Файл копии и
//! порядок частей — у компонента `backup`, ручки — `coresock::backup`.

pub(crate) mod archive;
mod data;
mod files;
pub(crate) mod modules;
pub(crate) mod reason;
mod slot;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use awgm_store::StoreHandle;

use crate::data::CoreData;
use crate::log;
use crate::module::Registry;
use crate::module::unrestored::Unrestored;
pub use slot::Held;

#[derive(Clone)]
pub struct Backup(Arc<Inner>);

struct Inner {
    /// Корень путей из манифестов (`--sys-root`).
    root: PathBuf,
    unrestored: Unrestored,
    slot: slot::Slot,
}

impl Backup {
    /// Под замком spool и до запуска модулей: убрать временные файлы прерванной записи и прочитать отметки о
    /// ней. `read` — каталог модулей прочитан.
    pub async fn start(store: StoreHandle<CoreData>, reg: Registry, root: PathBuf, read: bool) -> Backup {
        let (all, at) = (reg.manifests(), root.clone());
        if let Err(e) = tokio::task::spawn_blocking(move || all.iter().filter_map(|m| m.backup.as_ref()).for_each(|d| files::sweep(&at, d))).await {
            log::error(format_args!("уборка после восстановления: {e}"));
        }
        Backup::new(root, Unrestored::load(store, reg, read).await)
    }

    pub fn new(root: PathBuf, unrestored: Unrestored) -> Backup {
        Backup(Arc::new(Inner { root, unrestored, slot: Default::default() }))
    }

    pub fn unrestored(&self) -> &Unrestored {
        &self.0.unrestored
    }

    /// Слот операций, занятый компонентом.
    pub fn slot(&self) -> &slot::Slot {
        &self.0.slot
    }

    fn root(&self) -> &Path {
        &self.0.root
    }
}
