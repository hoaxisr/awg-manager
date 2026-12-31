//! Вызовы `bin uninstall` и `bin backup-scope`, его снятие перед удалением и `release` после конца без перезапуска.

use super::*;

mod verb;

pub(super) use verb::version;
pub(in crate::module) use verb::{Said, Verb};

/// Ждавшим конца процесса.
pub(super) fn answer(waiters: Vec<oneshot::Sender<Result<(), ActionError>>>) {
    for w in waiters {
        let _ = w.send(Ok(()));
    }
}

/// `prior` повреждённого; живой процесс снимается.
pub(super) async fn oust_broken(slot: &Slot, paths: &Paths, bus: &Bus, gone: &mut Option<oneshot::Receiver<()>>) -> Result<(), Left> {
    let res = match prior(paths, slot.name()) {
        // Иначе номер не наш (`holder`): сигнал слать нельзя.
        Err(Left::Pid(pid)) if pid > 1 => evict(paths, slot.name(), pid, gone).await,
        res => res,
    };
    if let Err(Left::Pid(_)) = res {
        // Ждать нечем — причину сменит следующее занятие.
        let _ = waiting(gone, &lock_path(paths, slot.name()));
    }
    broken_reason(slot, bus, res.as_ref().err());
    res
}

/// Причина повреждённого: рядом с повреждением — почему прежний процесс не снят.
pub(super) fn broken_reason(slot: &Slot, bus: &Bus, left: Option<&Left>) {
    let mut reason = slot.found.reason();
    if let (Some(r), Some(l)) = (&mut reason, left) {
        r.message = format!("{}; {}", r.message, l.reason().message);
        log::error(format_args!("модуль {}: {}", slot.name(), r.message));
    }
    if std::mem::replace(&mut lock(&slot.sh).reason, reason.clone()) != reason {
        bus.publish(Event::Core(CoreEvent::ModuleChanged { name: slot.name().clone(), state: slot.state() }));
    }
}

impl Owner {
    /// Идёт вызов занявшего модуль.
    pub(super) fn hooking(&self) -> bool {
        self.run.as_ref().is_some_and(|r| matches!(r.kind, Kind::Hook(..)))
    }

    /// Модуль кончился, и ядро его не перезапускает: один вызов `bin release` — «сними правила»
    /// (MODULES.md §4), только у объявившего `release` в манифесте, срок как у хука удаления.
    /// Владелец дожидается его здесь: команды встают в очередь за ним, так что «Запустить»,
    /// занятие и остановка ядра идут после снятия.
    pub(super) async fn release(&mut self) {
        if !self.me.manifest.release {
            return;
        }
        self.last_e = None;
        match self.spawn_proc(Some(&Verb::Release), HOOK_BOUND) {
            Ok(run) => self.track(run, Kind::Release),
            Err(e) => log::error(format_args!("модуль {}: release: {}", self.name(), e.message)),
        }
        while let Some(run) = self.run.as_mut() {
            let ev = run.next().await;
            self.on_run(ev);
        }
    }

    /// Занятие модуля: остановить, что запущено (и хук, брошенный прежним занявшим), снять
    /// ожидание; ответ — когда процесса нет. Процесса не было — `failed` и `outdated` остаются:
    /// они нужны панели, если модуль отпустят. Просьба, которую уже не ждут, не исполняется.
    pub(super) fn vacate(&mut self, reply: oneshot::Sender<Result<(), ActionError>>) {
        if reply.is_closed() {
            return;
        }
        if self.closed() {
            let _ = reply.send(Err(ActionError::Closed));
            return;
        }
        let Some(reply) = self.stop_for_user(reply) else { return };
        // Прежний процесс, не снятый на старте, мог выйти сам: его файлы больше никто не уберёт.
        if let Err(l) = self.prior() {
            self.stay(&l);
            let _ = reply.send(Err(l.refusal(self.state())));
            return;
        }
        if matches!(self.state(), ModuleState::Waiting | ModuleState::Starting) {
            self.wait = None;
            self.set(ModuleState::Stopped, None);
        }
        let _ = reply.send(Ok(()));
    }

    /// Вызов занявшего: `bin uninstall` (Q3) или `bin backup-scope` по тем же правилам, что модуль, — окружение, группа,
    /// замок, stderr в журнал. Вызвавшего хук не требует: брошенный идёт до конца или срока, и
    /// повторный вызов ждёт его же. Брошенный раньше запуска — не запускается. Чужой версии и чужого
    /// контракта — тоже выполняется: форма `bin uninstall` у всех номеров контракта одна.
    pub(super) fn hook(&mut self, reply: oneshot::Sender<Said>, verb: Verb) {
        if reply.is_closed() {
            return;
        }
        if self.closed() {
            let _ = reply.send(Err(HookError::Closed));
            return;
        }
        if let Some(Kind::Hook(now, acks)) = self.run.as_mut().map(|r| &mut r.kind) {
            if *now == verb {
                acks.push(reply);
            } else {
                let _ = reply.send(Err(HookError::Failed(format!("ещё идёт {}", now.title()))));
            }
            return;
        }
        if self.me.bare {
            let _ = reply.send(verb.no_bin(self.name(), "от прежней версии остался один манифест"));
            return;
        }
        self.last_e = None;
        push_tail(&mut lock(&self.slot.sh).tail, format!("--- {} ---", verb.title()));
        match self.spawn_proc(Some(&verb), HOOK_BOUND) {
            Ok(run) => self.track(run, Kind::Hook(verb, vec![reply])),
            Err(e) => {
                let _ = reply.send(Err(verb.refused(self.name(), e.message)));
            }
        }
    }
}
