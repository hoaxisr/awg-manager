//! Проверка туннеля (pingcheck): проба, её счёт и лечение.

use super::*;

impl Task {
    /// Проверка идёт, пока включены она и туннель, а интерфейс поднят (pingcheck B3, B4). Карта — как
    /// есть: список ради проверки не спрашивается.
    pub(super) async fn sync_check(&mut self) {
        let Ok(map) = self.w.ndms.ifaces().current().await else { return };
        let snap = self.w.store.get();
        let Some(t) = snap.tunnels.get(&self.id) else { return };
        let up = t.link().is_some_and(|l| admin_up(t, map.get(l.ndms()), &self.dev(t)));
        if !(up && t.enabled()) {
            self.w.speed.halt(&self.id);
        }
        // Правка ждёт холодного старта — туннель работает на прежнем сервере, о новом проба не скажет.
        // Проба ещё идёт — событие правки в пути, её снимет оно (`check_edited`).
        let waits = t.restart_pending() && self.prober.is_none();
        if !(up && t.enabled() && t.check().enabled) || waits {
            self.prober = None;
            let paused = self.checker.pause(crate::unix_now());
            return self.note(paused);
        }
        if self.prober.is_none() {
            let generation = self.checker.reset(std::mem::take(&mut self.server_changed));
            self.checked = Some(t.probe());
            self.prober = Some(Prober { generation, flying: None, next: Instant::now() });
            self.probe();
            self.note(None);
        }
    }

    /// Правка сервера, адресов, пути или самой проверки: счёт — заново, проба по старой записи брошена
    /// (pingcheck П2); новую начнёт `sync_check`. `true` — правили только проверку: системе применять нечего.
    pub(super) fn check_edited(&mut self, old: &Tunnel, t: &Tunnel) -> bool {
        let (check, wan) = (t.check() != old.check(), t.wan() != old.wan());
        let body = t.interface() != old.interface() || t.peer() != old.peer() || t.relay_port() != old.relay_port();
        if check || wan || body {
            self.prober = None;
            self.server_changed |= t.peer().endpoint != old.peer().endpoint;
        }
        check && !wan && !body && t.name() == old.name() && t.default_route() == old.default_route()
    }

    /// Проба с настройками записи; период — от начала предыдущей (pingcheck B5).
    pub(super) fn probe(&mut self) {
        let snap = self.w.store.get();
        let (Some(p), Some(t)) = (&mut self.prober, snap.tunnels.get(&self.id)) else { return };
        p.next = Instant::now() + Duration::from_secs(t.check().interval_sec.into());
        let Some(spec) = ProbeSpec::of(t, t.check(), &snap.settings.checks.url) else { return };
        let (probe, tx, generation) = (self.w.probe.clone(), self.probed.0.clone(), p.generation);
        let run = async move {
            let o = probe.run(spec).await;
            // Приёмника нет — нет и задачи туннеля.
            let _ = tx.send((generation, o)).await;
        };
        p.flying = Some(tokio::spawn(run).abort_handle());
    }

    pub(super) async fn probe_done(&mut self, generation: u64, o: Outcome) {
        let Some(p) = self.prober.as_mut().filter(|p| p.generation == generation) else { return };
        p.flying = None;
        // Интерфейс опустился, а хук ещё в пути: провал — его след, а не отказ туннеля (pingcheck B4).
        self.sync_check().await;
        if self.prober.is_none() {
            return self.load.changed();
        }
        let path_ok = o.cause != Some(CheckCause::NoLink) || self.path_ok().await;
        let Some(t) = self.still_checked() else { return };
        let before = self.checker.clone();
        let Some(step) = self.checker.result(generation, o, path_ok, crate::unix_now(), t.check().fail_threshold) else { return };
        if step.action == Some(CheckEvent::Failed) {
            self.hold(&t).await;
            if step.entry.cause == Some(CheckCause::NoLink) && self.still_checked().is_some() {
                self.repair(&t).await;
            }
        } else if self.checker.steady() {
            self.unhold().await;
        }
        if self.still_checked().is_none() {
            // Этого итога не было: провал дал бы новому серверу `recovered` без `failed`, а удача — `recovered` прежнего.
            // Снятое разрешение остаётся в записи: вернут его удачи новой проверки или само выключение.
            self.checker = before;
            self.undo_repair_reason();
            return;
        }
        tell(&step.entry, before.state(), self.checker.state());
        self.note(Some(step.entry));
        if step.action == Some(CheckEvent::Recovered) {
            self.undo_repair_reason();
        }
        if step.state_changed || step.turned || step.action.is_some() {
            self.load.changed();
        }
        if let Some(e) = step.action {
            let _ = self.notify.send(Notice::Check(self.id.clone(), e));
        }
    }

    /// Запись туннеля, если счёт — о ней. Правка ложится в хранилище раньше, чем её событие — в очередь: до
    /// него итог пробы ещё может прийти, но он о прежнем сервере. Новую проверку начнёт само событие.
    pub(super) fn still_checked(&self) -> Option<Tunnel> {
        let snap = self.w.store.get();
        let t = snap.tunnels.get(&self.id)?;
        (t.enabled() && self.checked.as_ref().is_some_and(|c| *c == t.probe())).then(|| t.clone())
    }

    /// Порог без связи (pingcheck B11): адрес сервера — заново, у kernel — новый исходный порт. Интерфейс не
    /// опускается; отказ — в журнал, событие модулям уйдёт и так.
    async fn repair(&mut self, t: &Tunnel) {
        let Ok(map) = self.labelled(t, self.w.ndms.ifaces().current().await).await else { return };
        let was = self.mem.borrow().reason.clone();
        let earlier = self.before_repair.take();
        self.reresolve(t, &map).await;
        let now = self.mem.borrow().reason.clone();
        let new = now.as_ref().filter(|r| Some(*r) != was.as_ref());
        if let Some(r) = new {
            crate::log::warn(format_args!("туннель {}: проверка: адрес сервера не применён: {r}", self.id));
        }
        // Та же причина — от прошлой серии лечения или чужая.
        self.before_repair = if new.is_some() { earlier.or(Some(was)) } else { earlier.filter(|_| now.is_some()) };
        if t.backend() == Backend::Kernel
            && let Err(e) = kernel::renew_port(&self.w, &self.id).await.result
        {
            crate::log::warn(format_args!("туннель {}: проверка: порт не сменён: {e}", self.id));
        }
    }

    /// Связь есть, а таблица повторов причину лечения не снимет: `Kernel` ждёт WAN или правку. Чужая причина
    /// остаётся, в том числе перекрытая лечением.
    pub(super) fn undo_repair_reason(&mut self) {
        if let Some(r) = self.before_repair.take() {
            self.set_reason(r);
        }
    }

    /// Здоров ли путь до сервера (pingcheck П4): есть WAN, а у туннеля через туннель родитель поднят, его
    /// последняя проба связь нашла и здоров его собственный путь. Запросов в NDMS нет.
    async fn path_ok(&self) -> bool {
        let Ok(map) = self.w.ndms.ifaces().current().await else { return false };
        let snap = self.w.store.get();
        let mut next = snap.tunnels.get(&self.id);
        // Круг из родителей возможен только в правленном руками файле.
        for _ in 0..snap.tunnels.len() {
            let Some(t) = next else { return false };
            let picked = self.wan.lock().unwrap_or_else(PoisonError::into_inner).pick(t.wan());
            match picked {
                Ok(_) => return true,
                Err(WanWait::ViaTunnel(p)) if self.parent_dev(&p, &map).is_some() && self.w.checks.healthy(&p) => {
                    next = snap.tunnels.get(&p);
                }
                Err(_) => return false,
            }
        }
        false
    }

    /// Состояние проверки — в книгу, `e` — в журнал и, пока есть зритель, в поток панели (pingcheck B18).
    /// Удалённого за время шага туннеля там быть не должно.
    pub(super) fn note(&self, e: Option<LogEntry>) {
        let snap = self.w.store.get();
        let Some(t) = snap.tunnels.get(&self.id) else { return };
        // Проверка стоит, а запись с её начала правили: последняя проба — о прежнем сервере.
        let common = &snap.settings.checks.url;
        let check = shown(&self.id, t, common, self.checked.as_ref().map(|c| (c, self.checker.view(t.check(), common, crate::unix_now()))));
        self.w.checks.set(&self.id, t.probe(), check.clone());
        let Some(e) = e else { return };
        let entry = self.w.checks.push(e);
        if self.w.bus.viewers() {
            let data = serde_json::json!({ "entry": entry, "check": check });
            self.w.bus.publish(BusEvent::Stream { name: "pingcheck".to_owned(), data });
        }
    }
}
