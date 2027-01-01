//! Туннель пользователя, отданный модулю: править его может и модуль. Создатель записи от этого не меняется.

use serde::Deserializer;

use super::edit::record_mut;
use super::*;

impl Tunnel {
    pub fn adopted_by(&self) -> Option<&ModuleName> {
        self.adopted_by.as_ref()
    }

    /// Вправе ли модуль править туннель: создал его или принял.
    pub(super) fn run_by(&self, m: &ModuleName) -> bool {
        [self.created_by(), self.adopted_by()].contains(&Some(m))
    }
}

/// Отдать туннель пользователя модулю каталога; повтор тем же модулем — успех.
pub fn adopt(d: &mut CoreData, id: &TunnelId, by: &ModuleName) -> Result<(), RecordError> {
    if by.is_third_party() {
        return Err(RecordError::ThirdParty);
    }
    let t = record_mut(d, id)?;
    if let Some(holder) = t.created_by().or(t.adopted_by().filter(|m| *m != by)) {
        return Err(RecordError::Taken { id: id.clone(), holder: holder.clone() });
    }
    t.adopted_by = Some(by.clone());
    Ok(())
}

/// Вернуть принятый туннель пользователю. Не принят или его уже нет — успех.
pub fn forget(d: &mut CoreData, id: &TunnelId, by: &ModuleName) -> Result<(), RecordError> {
    match d.tunnels.get(id).and_then(Tunnel::adopted_by) {
        None => Ok(()),
        Some(m) if m != by => Err(RecordError::NotOwned(id.clone())),
        Some(_) => {
            record_mut(d, id)?.adopted_by = None;
            Ok(())
        }
    }
}

/// Вернуть пользователю все принятые модулем.
pub fn forget_all(d: &mut CoreData, by: &ModuleName) {
    for t in d.tunnels.0.values_mut().filter(|t| t.adopted_by() == Some(by)) {
        t.adopted_by = None;
    }
}

/// Держатель из резервной копии: стороннего, как и в [`adopt`], не бывает — туннель остаётся пользователю.
pub(super) fn from_copy<'de, D: Deserializer<'de>>(d: D) -> Result<Option<ModuleName>, D::Error> {
    Ok(Option::<ModuleName>::deserialize(d)?.filter(|m| !m.is_third_party()))
}
