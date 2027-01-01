//! Слот операций, занятый компонентом резервного копирования (B11). Владелец — процесс компонента: слот свободен по
//! его просьбе либо с его концом, а идущая в ядре часть держит слот до своего конца. Сроков нет: зависший компонент
//! останавливает человек.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};

use awgm_proto::backup::BackupKind;
use awgm_proto::name::ModuleName;

use super::modules::on_disk;
use crate::coresock::Caller;
use crate::http::App;
use crate::log;
use crate::module::install::{Refused, Reserved};
use crate::sys::sync::lock;

/// Занятый слот. Свободен он, когда брошена последняя ссылка.
pub struct Held {
    name: ModuleName,
    pid: i32,
    kind: BackupKind,
    /// Права групп из части ядра, восстановленной в этом слоте (Q4).
    rights: Mutex<BTreeMap<String, ModuleName>>,
    slot: Reserved,
}

impl Held {
    fn by(&self, who: &Caller) -> bool {
        self.pid == who.pid && self.name == who.name
    }

    /// Ядро останавливается: новую часть не начинать.
    pub fn stopping(&self) -> bool {
        self.slot.stopping()
    }

    pub fn rights(&self) -> BTreeMap<String, ModuleName> {
        lock(&self.rights).clone()
    }

    pub fn set_rights(&self, rights: BTreeMap<String, ModuleName>) {
        *lock(&self.rights) = rights;
    }
}

#[derive(Clone, Default)]
pub struct Slot(Arc<Mutex<Option<Arc<Held>>>>);

impl Slot {
    /// Занять слот; возврат — установленные компоненты без вызвавшего.
    pub fn hold(&self, a: &App, who: &Caller, kind: BackupKind) -> Result<Vec<ModuleName>, Refused> {
        let slot = a.installer.reserve(kind.as_str())?;
        let held = Arc::new(Held { name: who.name.clone(), pid: who.pid, kind, rights: Mutex::default(), slot });
        let bound = Bound { slot: self.clone(), held: Arc::downgrade(&held) };
        // Слот установщика свободен — прежняя запись здесь уже снята.
        *lock(&self.0) = Some(held);
        if a.modules.until_exit(&who.name, who.pid, Box::new(bound)).is_err() {
            return Err(Refused::Conflict("процесс компонента завершился"));
        }
        Ok(on_disk(&a.modules).map(|m| m.name).filter(|n| *n != who.name).collect())
    }

    /// Отдать слот; держит его не вызвавший или никто — ничего.
    pub fn free(&self, who: &Caller) {
        drop(self.take(|h| h.by(who)));
    }

    /// Ссылка на время работы над частью: пока жива, слот занят.
    pub fn held(&self, who: &Caller) -> Option<Arc<Held>> {
        lock(&self.0).clone().filter(|h| h.by(who))
    }

    /// Запись уходит из-под замка: последняя ссылка зовёт установщик и шину.
    fn take(&self, is: impl FnOnce(&Held) -> bool) -> Option<Arc<Held>> {
        lock(&self.0).take_if(|h| is(h))
    }
}

/// Привязка к процессу компонента: с его концом слот отдаётся, если компонент не отдал его сам.
struct Bound {
    slot: Slot,
    held: Weak<Held>,
}

impl Drop for Bound {
    fn drop(&mut self) {
        let Some(h) = self.slot.take(|h| std::ptr::eq(h, self.held.as_ptr())) else { return };
        let what = match h.kind {
            BackupKind::Backup => "создание копии",
            BackupKind::Restore => "восстановление из копии",
        };
        log::error(format_args!("{what} прервано: компонент {} завершился", h.name));
    }
}
