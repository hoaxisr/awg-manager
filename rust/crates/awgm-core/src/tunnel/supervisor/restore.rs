//! Туннели и настройки из резервной копии (backup B13, B15): проверка на копии снимка и восстановление.

use super::check_url::check_url;
use super::*;
use crate::data::CoreBackup;
use crate::tunnel::guest;
use crate::tunnel::record::Merged;

/// Туннель в списке для человека.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Named {
    pub id: TunnelId,
    pub name: String,
}

/// Что сделает `restore`.
pub struct Plan {
    /// Дети раньше родителей.
    pub deletes: Vec<Named>,
    /// Включённые, у которых связь прервётся.
    pub restarts: Vec<Named>,
}

impl Plan {
    pub fn doomed(&self) -> BTreeSet<TunnelId> {
        self.deletes.iter().map(|n| n.id.clone()).collect()
    }
}

impl Tunnels {
    /// Проверка без изменений (B12).
    pub fn restore_plan(&self, want: &CoreBackup) -> Result<Plan, RecordError> {
        check_url(want.settings.checks.url.clone()).map_err(|e| RecordError::Invalid(e.to_owned()))?;
        let mut d = CoreData::clone(&self.x.w.store.get());
        let deletes = record::doom(&mut d, &want.tunnels)?.into_iter().map(|(id, name)| Named { id, name }).collect();
        let m = record::merge(&mut d, &want.tunnels)?;
        guest::record::restore(&mut d, &want.guest_checks)?;
        let restarts = m.edited.into_iter().filter_map(|(id, old)| {
            let now = d.tunnels.get(&id)?;
            let cut = old.enabled() && now.enabled() && (old.config() != now.config() || old.wan() != now.wan());
            cut.then(|| Named { id, name: now.name().to_owned() })
        });
        Ok(Plan { deletes, restarts: restarts.collect() })
    }

    /// B13: удаления → одна запись `core.json` (туннели и настройки) → события задачам. `deletes` — список, с
    /// которым согласился человек. Отказ — готовым текстом, с названием туннеля; сделанное остаётся: повтор
    /// доводит. Тело — в своей задаче (`detached`).
    pub async fn restore(&self, want: CoreBackup, deletes: BTreeSet<TunnelId>) -> Result<(), String> {
        let me = self.clone();
        self.x.detached(async move { Ok(me.restore_body(want, deletes).await) }).await.unwrap_or_else(|e| Err(e.to_string()))
    }

    async fn restore_body(&self, want: CoreBackup, deletes: BTreeSet<TunnelId>) -> Result<(), String> {
        let plan = self.restore_plan(&want).map_err(|e| e.to_string())?;
        if plan.doomed() != deletes {
            return Err("список туннелей, которых нет в копии, изменился: повторите восстановление".to_owned());
        }
        for Named { id, name } in plan.deletes {
            self.delete_body(&id).await.map_err(|e| format!("туннель «{}» не удалён: {e}", crate::ndms::write::escape(&name)))?;
        }
        self.merge(want).await.map_err(|e| e.to_string())
    }

    async fn merge(&self, want: CoreBackup) -> Result<(), TunnelError> {
        self.x.open()?;
        let CoreBackup { schema: _, tunnels, settings, exclusive: _, guest_checks, adopted } = want;
        let (tx, rx) = oneshot::channel();
        let write = move |d: &mut CoreData| {
            let _ = tx.send(record::merge(d, &tunnels)?);
            d.settings.restore(settings);
            d.adopted.extend(adopted);
            guest::record::restore(d, &guest_checks)?;
            Ok(())
        };
        self.x.w.store.update(write).await?;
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
