//! Принятие туннеля пользователя модулем с правом `tunnels.write`. Меняется только запись: задаче туннеля делать
//! нечего, `tunnel.changed` даёт сравнение снимков (`tunnel::events`).

use super::*;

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

    /// Сброс настроек модуля. Без права: зовёт ядро, а не модуль.
    pub async fn forget_all_by(&self, module: &ModuleName) -> Result<(), TunnelError> {
        let by = module.clone();
        let forget = move |d: &mut CoreData| {
            record::forget_all(d, &by);
            Ok::<(), RecordError>(())
        };
        self.x.w.store.update(forget).await?;
        Ok(())
    }
}
