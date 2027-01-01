//! Компоненты, у которых восстановление внешних файлов оборвалось посреди (backup B18): файлы — смесь прежних и
//! новых, поэтому компонент не запускается, пока восстановление не повторят или его не удалят.

use std::collections::BTreeSet;

use awgm_store::StoreHandle;

use super::*;
use crate::data::CoreData;

/// Отметки: на диске — `core.json`, для владельцев модулей — в реестре.
#[derive(Clone)]
pub struct Unrestored {
    store: StoreHandle<CoreData>,
    reg: Registry,
}

pub(super) fn reason() -> Reason {
    Reason::new(ReasonCode::RestoreIncomplete, "восстановление настроек не закончено: повторите его в компоненте „Резервное копирование“ (установите, если его нет) или удалите этот компонент")
}

impl Registry {
    pub(super) fn unrestored(&self, name: &ModuleName) -> bool {
        self.lock().unrestored.contains(name)
    }
}

#[cfg(test)]
impl Modules {
    pub(crate) fn unrestored(&self, store: StoreHandle<CoreData>) -> Unrestored {
        Unrestored::new(store, self.x.reg.clone())
    }
}

impl Unrestored {
    /// Отметки из `core.json` — в реестр.
    pub fn new(store: StoreHandle<CoreData>, reg: Registry) -> Unrestored {
        reg.lock().unrestored = store.get().restoring.clone();
        Unrestored { store, reg }
    }

    /// До запуска модулей. `read` — каталог модулей прочитан: отметка того, кого в нём нет, снимается, чтобы
    /// не достаться установленному заново.
    pub async fn load(store: StoreHandle<CoreData>, reg: Registry, read: bool) -> Unrestored {
        let u = Unrestored::new(store, reg);
        let absent: BTreeSet<_> = u.store.get().restoring.iter().filter(|n| read && u.reg.slot(n.as_str()).is_none()).cloned().collect();
        if !absent.is_empty()
            && let Err(e) = u.edit(move |s| s.retain(|n| !absent.contains(n))).await
        {
            log::warn(format_args!("отметки о восстановлении: {e}"));
        }
        u
    }

    pub fn has(&self, name: &ModuleName) -> bool {
        self.reg.unrestored(name)
    }

    pub async fn set(&self, name: &ModuleName) -> Result<(), String> {
        let name = name.clone();
        self.edit(|s| _ = s.insert(name)).await
    }

    pub async fn clear(&self, name: &ModuleName) -> Result<(), String> {
        let name = name.clone();
        self.edit(move |s| _ = s.remove(&name)).await
    }

    /// Модулей больше нет (`cleanup`).
    pub async fn clear_all(&self) -> Result<(), String> {
        self.edit(BTreeSet::clear).await
    }

    /// Сначала запись: не вышла — отметки прежние.
    async fn edit(&self, f: impl FnOnce(&mut BTreeSet<ModuleName>) + Send + 'static) -> Result<(), String> {
        let r = self.store.update(move |c| {
            f(&mut c.restoring);
            Ok::<(), std::convert::Infallible>(())
        });
        r.await.map_err(|e| format!("core.json: {e}"))?;
        self.reg.lock().unrestored = self.store.get().restoring.clone();
        Ok(())
    }
}
