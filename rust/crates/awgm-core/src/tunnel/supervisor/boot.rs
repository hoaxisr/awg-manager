//! Цикл супервизора: старт ядра по устоявшемуся шлюзу (B22) и чтение хуков.

use super::*;
use crate::tunnel::own::foreign::foreign;

/// Читатель приёмника хуков (контракт `facade::start`): NDMS не ждёт, только перекладывает
/// в очередь цикла — иначе медленный разбор остановил бы насос, а с ним и карту.
pub(super) async fn read_hooks(mut hooks: mpsc::Receiver<Hook>, out: mpsc::UnboundedSender<Msg>) {
    while let Some(h) = hooks.recv().await {
        if out.send(Msg::Hook(h)).is_err() {
            return;
        }
    }
}

/// Старт ядра (B22): `started` — список прочитан и модель WAN построена; `waiting` ждут
/// `Boot` до `deadline` (устоявшийся шлюз).
#[derive(Default)]
struct Boot {
    started: bool,
    /// id своих записей, снесённых до снятия `link` (B21): о сносе задачам уже сказано.
    gone: BTreeSet<String>,
    waiting: Vec<TunnelId>,
    /// Не наши записи Wireguard, какими их видела прошлая пачка (router-tunnels B4).
    router: BTreeSet<String>,
    deadline: Option<Instant>,
    /// Чужие MTU, какими их показал прошлый список (`mtu_listed`).
    mtu: BTreeMap<TunnelId, u16>,
}

pub(super) async fn run(x: Arc<Inner>, mut msgs: mpsc::UnboundedReceiver<Msg>, mut notices: mpsc::UnboundedReceiver<Notice>) {
    let mut boot = Boot::default();
    // WAN, поднятый к старту, — не подъём (`Tunnels::wan_ups`), а поднятый, пока ждали список, —
    // подъём: до ожидания модель молча строится по карте как есть.
    if let Ok(map) = x.w.ndms.ifaces().current().await {
        x.update_wan(&map, &[]);
    }
    let mut lists = x.w.ndms.ifaces().lists();
    boot.try_start(&x).await;
    loop {
        let at = boot.deadline;
        let stable = async move {
            match at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        // Ветви — только приём; разбор (с вызовами NDMS) идёт после выбора, не отменяется.
        tokio::select! {
            biased;
            m = msgs.recv() => {
                // Пачка: всё, что уже в очереди, — один список и одна модель на пачку, а не
                // на хук: при «грязной» карте и медленном NDMS очередь иначе росла бы.
                let mut batch = Vec::new();
                #[cfg(test)]
                let mut probes = Vec::new();
                let mut stop = false;
                let mut next = m;
                loop {
                    match next {
                        Some(Msg::Hook(h)) => batch.push(h),
                        #[cfg(test)]
                        Some(Msg::Probe(reply)) => probes.push(reply),
                        Some(Msg::Stop) | None => stop = true,
                    }
                    match msgs.try_recv() {
                        Ok(m) => next = Some(m),
                        Err(_) => break,
                    }
                }
                // С `Stop` в пачке список не спрашивается: остановку не держит медленный NDMS.
                if !batch.is_empty() && !stop {
                    boot.hooks(&x, batch).await;
                }
                #[cfg(test)]
                if !probes.is_empty() {
                    while let Ok(n) = notices.try_recv() {
                        x.notice(n);
                    }
                    for reply in probes {
                        let _ = reply.send(());
                    }
                }
                if stop {
                    return;
                }
            }
            Some(n) = notices.recv() => x.notice(n),
            Ok(()) = lists.changed() => boot.listed(&x).await,
            () = stable => boot.stable(&x),
        }
    }
}

impl Boot {
    /// Первый список. Не прочитан — задачам ничего (состояние `error` считает `observe`,
    /// Р19); повтор — по следующему хуку любого интерфейса, не по таймеру.
    async fn try_start(&mut self, x: &Inner) {
        let Ok(map) = x.w.ndms.ifaces().snapshot(Duration::MAX).await else { return };
        self.started = true;
        self.router = Boot::foreign(x, &map);
        // Задачам это не события: они ещё ничего не приняли, `Boot` впереди.
        x.count_ups(&x.update_wan(&map, &[]));
        let gateway = x.gateway_up();
        let snap = x.w.store.get();
        for (id, t) in snap.tunnels.iter() {
            // Запись пропала, пока ядро не работало: разберёт `Boot`.
            self.gone.extend(t.link().map(|l| l.ndms().to_owned()).filter(|n| !map.contains_key(n)));
            // Поднятый — приём без перезапуска (B23). Без WAN — `Boot` сразу: задача встаёт
            // в `WanDown`, повтор по `Wan(Up)`. Выключенным — сразу: шлюз им не нужен, а
            // `Boot` нужен ради Р5 (W «поднят не нами») и полного применения `stale`.
            if !gateway || !t.enabled() || x.admin_up(t, &map) {
                let _ = x.send(id, Event::Boot);
            } else {
                self.waiting.push(id.clone());
            }
        }
        if !self.waiting.is_empty() {
            self.deadline = Some(Instant::now() + GATEWAY_STABLE);
        }
    }

    /// Пачка хуков (Q2) в порядке приёмника. Карта — одна на пачку и без списка: её ведут
    /// хуки (B14, финальное ревью I2) — «грязная» от своей записи карта иначе давала бы GET
    /// на каждую пачку шторма. Список — только по хуку существования в пачке: запись
    /// нового интерфейса (WAN) кладёт только он.
    async fn hooks(&mut self, x: &Inner, batch: Vec<Hook>) {
        x.publish_hooks(&batch);
        if !self.started {
            // Список на старте не прочитался: сети тогда могло и не быть.
            self.try_start(x).await;
            // Открытая панель до этого получала отказ.
            if !self.router.is_empty() {
                x.router_tunnels_changed();
            }
            return;
        }
        let snap = x.w.store.get();
        // Список — только на появление чужой записи: модели WAN нужны её тип и уровень
        // безопасности. Свои (`link`/`creating`) WAN не бывают (П5); снос карта убирает сама.
        let linked = |id: &str| snap.tunnels.iter().any(|(_, t)| t.link().is_some_and(|l| l.ndms() == id));
        let creating = |id: &str| snap.tunnels.iter().any(|(_, t)| t.creating() == Some(id));
        // Своя запись, снесённая до снятия `link` (B21 впереди): новая с тем же id — уже не
        // наша (пользователь создал свою), модели WAN нужен список. `imported` — свой
        // `ifcreated` в полёте импорта nativewg, до `set_link`.
        self.gone.retain(|id| linked(id));
        let mut exist = false;
        for h in &batch {
            match h.kind {
                HookKind::IfDestroyed if linked(&h.id) => {
                    self.gone.insert(h.id.clone());
                }
                HookKind::IfCreated => {
                    let gone = self.gone.remove(&h.id);
                    exist |= !(creating(&h.id) || x.w.ndms.imported(&h.id) || (linked(&h.id) && !gone));
                }
                _ => {}
            }
        }
        let ifaces = x.w.ndms.ifaces();
        let map = if exist { ifaces.snapshot(Duration::MAX).await } else { ifaces.current().await };
        if let Ok(map) = map {
            let before = std::mem::replace(&mut self.router, Boot::foreign(x, &map));
            if before != self.router || batch.iter().any(|h| self.router.contains(&h.id)) {
                x.router_tunnels_changed();
            }
            self.wans(x, &map, &batch);
        }
        for h in batch {
            if let Some((id, _)) = snap.tunnels.iter().find(|(_, t)| t.link().is_some_and(|l| l.ndms() == h.id)) {
                x.parent_hook(id, &h);
                let _ = x.send(id, Event::Hook(h));
            }
        }
        // Р27: любой хук — повод для причин `Dns`/`Ndms` и ждущей правки, остальным не нужен; один
        // на пачку.
        x.send_where(|id, m| matches!(m.reason, Some(Reason::Dns(_) | Reason::Ndms(_))) || x.waits(id), || Event::World);
    }

    /// Модель WAN — по карте, её перемены — задачам.
    fn wans(&mut self, x: &Inner, map: &BTreeMap<String, Iface>, batch: &[Hook]) {
        let changes = x.update_wan(map, batch);
        x.count_ups(&changes);
        // Переход WAN внутри срока его перезапускает; поднятого не осталось — ждём `Up`.
        if !changes.is_empty() && !self.waiting.is_empty() {
            self.deadline = x.gateway_up().then(|| Instant::now() + GATEWAY_STABLE);
        }
        for c in changes {
            x.send_where(|_, _| true, || Event::Wan(c.clone()));
        }
    }

    /// Прочитан список, кем бы ни был запрошен. Приоритеты WAN — только в нём, хуки их не несут. Своей записи в нём нет,
    /// а хука о сносе не было — потерян (R131): дальше — как по хуку, снос доказывает разбор.
    async fn listed(&mut self, x: &Inner) {
        let Ok(map) = x.w.ndms.ifaces().current().await else { return };
        if self.started {
            self.wans(x, &map, &[]);
        }
        x.mtu_listed(&mut self.mtu, &map);
        for (id, t) in x.w.store.get().tunnels.iter() {
            let Some(l) = t.link().filter(|l| self.started && !map.contains_key(l.ndms())) else { continue };
            if self.gone.insert(l.ndms().to_owned()) {
                let h = Hook {
                    kind: HookKind::IfDestroyed,
                    id: l.ndms().to_owned(),
                    system_name: l.kernel().to_owned(),
                    layer: String::new(),
                    level: String::new(),
                    address: String::new(),
                };
                x.parent_hook(id, &h);
                let _ = x.send(id, Event::Hook(h));
            }
        }
    }

    fn foreign(x: &Inner, map: &BTreeMap<String, Iface>) -> BTreeSet<String> {
        let snap = x.w.store.get();
        map.values().filter(|i| foreign(&x.w.ndms, &snap.tunnels, i)).map(|i| i.id.clone()).collect()
    }

    fn stable(&mut self, x: &Inner) {
        self.deadline = None;
        for id in self.waiting.drain(..) {
            let _ = x.send(&id, Event::Boot);
        }
    }
}
