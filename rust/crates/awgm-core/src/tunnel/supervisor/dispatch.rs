//! Разбор сообщений супервизора: задачи по туннелям, WAN, хуки, уведомления в шину.

use super::*;
use crate::bus::Resource;

impl Inner {
    /// Тело вызова — в своей задаче, вызывающий только ждёт её: отмена вызова (разрыв HTTP)
    /// не рвёт снос, забывание записи, уборку `deleting`, подъём после `Suspend` и событие
    /// задаче после записи в хранилище (правка, намерение). Снять тело может только остановка
    /// ядра по своей границе (`shutdown`).
    pub(super) async fn detached<T: Send + 'static>(
        &self,
        f: impl Future<Output = Result<T, TunnelError>> + Send + 'static,
    ) -> Result<T, TunnelError> {
        let (alive, done) = watch::channel(());
        let h = tokio::spawn(async move {
            let _alive = alive;
            f.await
        });
        {
            let mut b = lock(&self.bodies);
            b.retain(|(h, _)| !h.is_finished());
            b.push((h.abort_handle(), done));
        }
        match h.await {
            Ok(r) => r,
            // Паника тела — паника вызова, как без задачи.
            Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
            // Снято остановкой ядра или рантайма.
            Err(_) => Err(TunnelError::Closed),
        }
    }
}

/// Проверки записи, какой она ляжет: значения (`record`) и версия прошивки (`conf`).
pub(super) fn check(d: &CoreData, id: &TunnelId, release: Option<&crate::ndms::firmware::Release>) -> Result<(), RecordError> {
    let t = d.tunnels.get(id).ok_or_else(|| RecordError::NotFound(id.clone()))?;
    conf::check(t, release).map_err(RecordError::Invalid)
}

impl Inner {
    pub(super) fn open(&self) -> Result<(), TunnelError> {
        lock(&self.tasks).as_ref().map(drop).ok_or(TunnelError::Closed)
    }

    pub(super) fn add_task(&self, id: &TunnelId) -> Result<(), TunnelError> {
        let mut g = lock(&self.tasks);
        let tasks = g.as_mut().ok_or(TunnelError::Closed)?;
        tasks.insert(id.clone(), task::spawn(id.clone(), self.w.clone(), self.wan.clone(), self.notify.clone()));
        Ok(())
    }

    /// Задачи нет (запись удалена) или она кончилась — событие некому разбирать.
    pub(super) fn send(&self, id: &TunnelId, ev: Event) -> Result<(), TunnelError> {
        let g = lock(&self.tasks);
        let tasks = g.as_ref().ok_or(TunnelError::Closed)?;
        if let Some(h) = tasks.get(id) {
            let _ = h.send(ev);
        }
        Ok(())
    }

    /// Событие задачам, чья память отвечает `pick`.
    pub(super) fn send_where(&self, pick: impl Fn(&TunnelId, &Mem) -> bool, ev: impl Fn() -> Event) {
        if let Some(tasks) = lock(&self.tasks).as_ref() {
            for (_, h) in tasks.iter().filter(|(id, h)| pick(id, &h.mem.borrow())) {
                let _ = h.send(ev());
            }
        }
    }

    pub(super) fn mem(&self, id: &TunnelId) -> Mem {
        lock(&self.tasks).as_ref().and_then(|t| t.get(id)).map(TaskHandle::observed_mem).unwrap_or_default()
    }

    pub(super) fn admin_up(&self, t: &Tunnel, map: &BTreeMap<String, Iface>) -> bool {
        let Some(l) = t.link() else { return false };
        admin_up(t, map.get(l.ndms()), &netdev::kind(&self.w.sysfs, l.kernel()))
    }

    /// Модель WAN по карте (B26) и пачке хуков, после которой она прочитана; `own` — id NDMS всех туннелей.
    pub(super) fn update_wan(&self, map: &BTreeMap<String, Iface>, batch: &[Hook]) -> Vec<WanChange> {
        let snap = self.w.store.get();
        let own: BTreeSet<String> = snap.tunnels.iter().filter_map(|(_, t)| t.link().map(|l| l.ndms().to_owned())).collect();
        let ifaces = self.w.ndms.ifaces();
        let mut wan = lock(&self.wan);
        for h in batch {
            wan.fell(h, map);
        }
        let changes = wan.update(map, &own, &|i| ifaces.kernel_name(i));
        let now = wan.global();
        self.wans.send_if_modified(|was| std::mem::replace(was, now.clone()) != now);
        changes
    }

    pub(super) fn count_ups(&self, changes: &[WanChange]) {
        let ups = changes.iter().filter(|c| matches!(c, WanChange::Up(_))).count() as u64;
        if ups > 0 {
            self.wan_ups.send_modify(|n| *n += ups);
        }
    }

    pub(super) fn gateway_up(&self) -> bool {
        lock(&self.wan).preferred().is_some()
    }

    /// Хуки пачки на шину: сверка часов — `clock.set`, прочие — `iface.changed`; хук интерфейса туннеля (любой слой,
    /// у nativewg `link` — переход `starting ↔ running`, В12) — ещё и `tunnel.changed`.
    /// Хук к этому моменту применён к карте (контракт насоса `facade::start`): читающий по
    /// событию видит новое состояние. `tunnel.changed` — только по интерфейсу из `link`
    /// записи; хуки интерфейса в `creating` (импорт nativewg, создание OpkgTun — `link` ещё
    /// нет) покрывают уведомления задачи: начало работы, смена памяти, опустение очереди.
    /// С уведомлением «начало работы» это событие не дублирует: занятая задача начала работы
    /// не шлёт, а хук должен дойти сразу, не после её очереди.
    pub(super) fn publish_hooks(&self, batch: &[Hook]) {
        let snap = self.w.store.get();
        for h in batch {
            let hook = match h.kind {
                HookKind::IfCreated => HookName::IfCreated,
                HookKind::IfDestroyed => HookName::IfDestroyed,
                HookKind::IfLayerChanged => HookName::IfLayerChanged,
                HookKind::IfIpChanged => HookName::IfIpChanged,
                HookKind::Time => {
                    self.w.bus.publish(BusEvent::Core(CoreEvent::ClockSet {}));
                    continue;
                }
            };
            self.w.bus.publish(BusEvent::Core(CoreEvent::IfaceChanged { id: h.id.clone(), hook }));
            if let Some((id, _)) = snap.tunnels.iter().find(|(_, t)| t.link().is_some_and(|l| l.ndms() == h.id)) {
                self.w.bus.publish(BusEvent::Core(CoreEvent::TunnelChanged { id: id.clone() }));
            }
        }
    }

    /// Туннели роутера: запись Wireguard не из наших сменила состояние, появилась или пропала (router-tunnels B4).
    pub(super) fn router_tunnels_changed(&self) {
        self.w.bus.publish(BusEvent::Invalidated { resource: Resource::RouterTunnels.into(), reason: "ndms".to_owned() });
    }

    /// Событие детям туннеля — и тем, чья правка уже ждёт другого родителя.
    fn send_children(&self, parent: &TunnelId, ev: impl Fn() -> Event) {
        self.each_child(parent, |id, _| drop(self.send(id, ev())));
    }

    fn each_child(&self, parent: &TunnelId, f: impl Fn(&TunnelId, &Tunnel)) {
        let snap = self.w.store.get();
        snap.tunnels.iter().filter(|(_, t)| record::goes_via(t, parent)).for_each(|(id, t)| f(id, t));
    }

    /// Порог проверки `root` — всем включённым, кто идёт через него, и через детей тоже (pingcheck B11).
    fn path_dead(&self, root: &TunnelId) {
        let snap = self.w.store.get();
        // Круг из родителей возможен только в правленном руками файле.
        let (mut seen, mut next) = (BTreeSet::from([root.clone()]), vec![root.clone()]);
        while let Some(p) = next.pop() {
            for (id, _) in snap.tunnels.iter().filter(|(_, t)| t.enabled() && record::goes_via(t, &p)) {
                if seen.insert(id.clone()) {
                    let _ = self.send(id, Event::PathDead(root.clone()));
                    next.push(id.clone());
                }
            }
        }
    }

    /// Хук `conf` туннеля или его снос — детям (B18): в порядке хуков, чтобы короткое падение не потерялось. Детей
    /// nativewg ведёт прошивка: у них сменилось одно состояние, а задаче дело только до сноса.
    pub(super) fn parent_hook(&self, id: &TunnelId, h: &Hook) {
        let up = match h.kind {
            HookKind::IfLayerChanged if h.layer == "conf" => h.level == "running",
            HookKind::IfDestroyed => false,
            _ => return,
        };
        self.each_child(id, |c, t| match (t.backend(), h.kind) {
            (Backend::Kernel, _) => drop(self.send(c, Event::Parent(id.clone(), up))),
            (Backend::NativeWg, HookKind::IfDestroyed) => drop(self.send(c, Event::ParentLost(id.clone()))),
            (Backend::NativeWg, _) => self.w.bus.publish(BusEvent::Core(CoreEvent::TunnelChanged { id: c.clone() })),
        });
    }

    /// Правка туннеля ждёт — и у выключенного, без показанной причины.
    pub(super) fn waits(&self, id: &TunnelId) -> bool {
        self.w.store.get().tunnels.get(id).is_some_and(|t| t.working_peer().is_some())
    }

    /// Туннель `by` снял свой маршрут до сервера: кому такой мешал, пробуют снова. Решает задача при разборе
    /// (`retry_on`): её отказ мог случиться только что, и в памяти его ещё нет.
    pub(super) fn route_freed(&self, by: &TunnelId) {
        self.send_where(|id, _| id != by, || Event::RouteFreed);
    }

    /// B18: родитель поднялся — детям `ParentUp`. Наблюдаемое туннеля сменилось (П2) —
    /// `tunnel.changed`.
    pub(super) fn notice(&self, n: Notice) {
        match n {
            Notice::Up(parent) => self.send_children(&parent, || Event::ParentUp(parent.clone())),
            Notice::Fell(parent) => self.send_children(&parent, || Event::Parent(parent.clone(), false)),
            Notice::RouteFreed(by) => self.route_freed(&by),
            Notice::Changed(id) => self.w.bus.publish(BusEvent::Core(CoreEvent::TunnelChanged { id })),
            Notice::Check(id, event) => {
                if matches!(event, CoreEvent::TunnelCheck { state: CheckEvent::Failed, .. }) {
                    self.path_dead(&id);
                }
                self.w.bus.publish(BusEvent::Core(event));
            }
        }
    }
}
