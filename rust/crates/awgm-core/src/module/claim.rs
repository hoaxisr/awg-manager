//! Захват модуля установщиком.

use super::*;

/// Занятый модуль (`Modules::claim`): процесса нет и без `hook` не будет. Брошен — модуль
/// свободен и остаётся остановленным, панель узнаёт об этом инвалидацией `modules`. О самом
/// занятии публикует вызвавший — вместе с началом своей операции.
pub struct Claim {
    pub(super) m: Modules,
    pub(super) slot: Arc<Slot>,
    /// Этой записи в реестре уже нет: владелец доживает занятым и ничего не запустит.
    pub(super) retired: bool,
}

impl Claim {
    /// Хук удаления (MODULES.md §4): `bin uninstall`, срок `HOOK_BOUND`, код 0 — `Ok`. Отмена
    /// хук не прерывает: он идёт под надзором владельца до конца или срока, до тех пор модуль
    /// не запустить; повторный вызов ждёт его же, `claim` и `retire` — снимают. Запустить
    /// нечем (`ModuleInfo::hookless`) — `Ok` и строка `W`. `by` — кто ставится вместо этого модуля.
    pub async fn hook(&self, by: Option<&ModuleName>) -> Result<(), HookError> {
        self.call(Verb::Uninstall(by.cloned())).await.map(drop)
    }

    /// `bin backup-scope` (MODULES.md §4) по правилам `hook`: `Ok` — файлы из `backup` манифеста сейчас
    /// модуля, их можно читать и писать; внутри — «версия файлов». `Failed` — нельзя, слова модуля;
    /// запустить нечем — тоже. `version` — версия файлов из копии, которую восстанавливают.
    pub async fn scope(&self, version: Option<String>) -> Said {
        self.call(Verb::Scope(version)).await
    }

    async fn call(&self, verb: Verb) -> Said {
        if self.m.x.reg.lock().closed {
            return Err(HookError::Closed);
        }
        // Владельца нет или он кончился, не ответив, — ядро останавливается.
        let owner = self.m.tx(self.slot.name().as_str()).ok_or(HookError::Closed)?;
        let (tx, rx) = oneshot::channel();
        let _ = owner.send(Cmd::Hook(tx, verb));
        rx.await.unwrap_or(Err(HookError::Closed))
    }

    /// Запись заменена одной операцией (П5), имя в `f` то же: ни список, ни право группы не видят
    /// модуль отсутствующим. Новый владелец запускает модуль, как при старте ядра. После
    /// `shutdown` — `Closed`, запись прежняя.
    pub async fn replace(mut self, f: Found) -> Result<(), ActionError> {
        let x = self.m.x.clone();
        // Записи без окружения занять нельзя: `claim` ждёт владельца.
        let Some(env) = &x.env else { return Err(ActionError::Closed) };
        let slot = Arc::new(Slot::new(f));
        {
            let mut r = x.reg.lock();
            if r.closed {
                return Err(ActionError::Closed);
            }
            let mut hands = lock(&x.hands);
            let old = hands.remove(slot.name());
            hands.insert(slot.name().clone(), env.owner(&slot, &x.reg, old));
            r.slots.insert(slot.name().clone(), slot.clone());
            self.retired = true;
        }
        slot.log_broken();
        env.bus.publish(Event::Invalidated { resource: Resource::Modules.into(), reason: "replaced".to_owned() });
        Ok(())
    }

    /// Модуля больше нет: владелец кончен, имя свободно. Право группы и файлы — дело
    /// вызвавшего. После `shutdown` — `Closed`, запись остаётся. Запись убирается одним
    /// участком после того, как процесса нет: до него отмена оставляет модуль установленным и
    /// свободным, после — ничего не меняет. Файлы сокета и замка прежний владелец больше не
    /// трогает — они уже могут быть у новой записи с тем же именем.
    pub async fn retire(mut self) -> Result<(), ActionError> {
        // Хук, брошенный вызвавшим.
        self.m.act(self.slot.name().as_str(), Cmd::Claim).await?;
        let x = self.m.x.clone();
        let hand = {
            let mut r = x.reg.lock();
            if r.closed {
                return Err(ActionError::Closed);
            }
            r.slots.remove(self.slot.name());
            self.retired = true;
            lock(&x.hands).remove(self.slot.name())
        };
        if let Some(env) = &x.env {
            env.bus.publish(Event::Invalidated { resource: Resource::Modules.into(), reason: "removed".to_owned() });
            // Манифеста в реестре уже нет, а процесс мог стоять и раньше: `module.changed` не будет.
            for key in self.slot.found.installed().into_iter().flat_map(|i| &i.manifest.shares) {
                env.bus.publish(Event::Core(awgm_proto::events::CoreEvent::SharedChanged { key: key.clone() }));
            }
        }
        if let Some(h) = hand {
            let _ = h.tx.send(Cmd::Shutdown);
            let _ = h.task.await;
        }
        Ok(())
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if !self.retired {
            lock(&self.slot.sh).claimed = false;
            if let Some(env) = &self.m.x.env {
                env.bus.publish(released());
            }
        }
    }
}
