//! Туннели и настройки из резервной копии (backup B13, B15): проверка на копии снимка и восстановление.

use awgm_proto::backup::{CorePlan, Named};

use super::check_url::check_url;
use super::*;
use crate::data::CoreBackup;
use crate::tunnel::guest;
use crate::tunnel::record::Merged;

/// Почему восстановление не кончилось; сделанное остаётся, повтор доводит.
#[derive(Debug, PartialEq, thiserror::Error)]
pub enum RestoreError {
    /// Копия негодна.
    #[error(transparent)]
    Invalid(#[from] RecordError),
    /// Человек согласился удалить не то, что пришлось бы; нынешний список — внутри.
    #[error("список туннелей, которые удалит восстановление, изменился")]
    Changed(Vec<Named>),
    /// Сбой: текст готов, туннель назван.
    #[error("{0}")]
    Failed(String),
}

impl From<TunnelError> for RestoreError {
    fn from(e: TunnelError) -> RestoreError {
        RestoreError::Failed(e.to_string())
    }
}

impl Tunnels {
    /// Проверка без изменений (B12).
    pub fn restore_plan(&self, want: &CoreBackup) -> Result<CorePlan, RecordError> {
        check_url(want.settings.checks.url.clone()).map_err(|e| RecordError::Invalid(e.to_owned()))?;
        let mut d = CoreData::clone(&self.x.w.store.get());
        let deletes = record::doom(&mut d, &want.tunnels)?;
        let m = record::merge(&mut d, &want.tunnels)?;
        guest::record::restore(&mut d, &want.guest_checks)?;
        let restarts = m.edited.into_iter().filter_map(|(id, old)| {
            let now = d.tunnels.get(&id)?;
            let cut = old.enabled() && now.enabled() && (old.config() != now.config() || old.wan() != now.wan());
            cut.then(|| Named { id, name: now.name().to_owned() })
        });
        Ok(CorePlan { tunnels: want.tunnels.len(), deletes, restarts: restarts.collect() })
    }

    /// B13: удаления → одна запись `core.json` (туннели и настройки) → события задачам. `deletes` — список, с
    /// которым согласился человек. Тело — в своей задаче (`detached`).
    pub async fn restore(&self, want: CoreBackup, deletes: BTreeSet<TunnelId>) -> Result<(), RestoreError> {
        let me = self.clone();
        self.x.detached(async move { Ok(me.restore_body(want, deletes).await) }).await.unwrap_or_else(|e| Err(e.into()))
    }

    async fn restore_body(&self, want: CoreBackup, deletes: BTreeSet<TunnelId>) -> Result<(), RestoreError> {
        let plan = self.restore_plan(&want)?;
        if plan.doomed() != deletes {
            return Err(RestoreError::Changed(plan.deletes));
        }
        for Named { id, name } in plan.deletes {
            let failed = |e| RestoreError::Failed(format!("туннель «{}» не удалён: {e}", crate::ndms::write::escape(&name)));
            self.delete_body(&id).await.map_err(failed)?;
        }
        self.merge(want).await
    }

    async fn merge(&self, want: CoreBackup) -> Result<(), RestoreError> {
        self.x.open()?;
        let CoreBackup { schema: _, tunnels, settings, exclusive: _, guest_checks, adopted } = want;
        let (tx, rx) = oneshot::channel();
        let write = move |d: &mut CoreData| {
            // Пока шли удаления, мог появиться ещё один: на него человек не соглашался.
            let more = record::doom(d, &tunnels)?;
            if !more.is_empty() {
                return Err(RestoreError::Changed(more));
            }
            let _ = tx.send(record::merge(d, &tunnels)?);
            d.settings.restore(settings);
            d.adopted.extend(adopted);
            guest::record::restore(d, &guest_checks)?;
            Ok(())
        };
        self.x.w.store.update(write).await.map_err(|e| match e {
            UpdateError::Rejected(e) => e,
            UpdateError::Io(e) => TunnelError::Store(e.to_string()).into(),
            UpdateError::Closed => TunnelError::Closed.into(),
        })?;
        let Merged { created, edited, toggled } = rx.await.map_err(|_| TunnelError::Closed)?;
        for (id, on) in created {
            self.x.add_task(&id)?;
            self.x.send(&id, if on { Event::Enable } else { Event::Created })?;
        }
        for (id, old) in edited {
            self.x.send(&id, Event::Edited(Box::new(old)))?;
        }
        for (id, on) in toggled {
            self.x.send(&id, if on { Event::Enable } else { Event::Disable })?;
        }
        Ok(())
    }
}
