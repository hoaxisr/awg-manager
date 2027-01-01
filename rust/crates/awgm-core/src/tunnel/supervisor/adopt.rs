//! Принятие туннеля пользователя модулем с правом `tunnels.write`. Меняется только запись: задаче туннеля делать
//! нечего, `tunnel.changed` даёт сравнение снимков (`tunnel::events`).

use super::*;
use crate::ndms::facade::Ndms;

impl Tunnels {
    pub async fn adopt_by(&self, _g: &Granted<TunnelsWrite>, module: &ModuleName, id: &TunnelId) -> Result<(), TunnelError> {
        self.x.open()?;
        let (id, by) = (id.clone(), module.clone());
        self.x.w.store.update(move |d| record::adopt(d, &id, &by)).await?;
        Ok(())
    }

    pub async fn forget_by(&self, _g: &Granted<TunnelsWrite>, module: &ModuleName, id: &TunnelId) -> Result<(), TunnelError> {
        self.x.open()?;
        let (id, by) = (id.clone(), module.clone());
        self.x.w.store.update(move |d| record::forget(d, &id, &by)).await?;
        Ok(())
    }

    /// Канал NDMS: принятое модулем ведёт он — и серверы, и туннели (`Ndms::forget_all_adopted`).
    pub fn ndms(&self) -> &Ndms {
        &self.x.w.ndms
    }
}
