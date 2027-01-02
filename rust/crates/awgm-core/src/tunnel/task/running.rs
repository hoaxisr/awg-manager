//! Поднятый включённый: WAN, перенацеливание, endpoint.

use super::*;

impl Task {
    /// Поднятый включённый (задача 14): условие — `enabled && admin_up`, рукопожатие не
    /// нужно (ревью I1).
    pub(super) async fn running(&mut self, ev: &Event, t: &Tunnel, map: &BTreeMap<String, Iface>) {
        // Правка nativewg не применена: на роутере прежний сервер, события — о нём. Что там, неизвестно
        // (возврат не удался) — перенацеливание завело бы пира без сетей.
        let was = t.on_router();
        if was.is_some() && t.stale() {
            return;
        }
        let t = was.as_ref().unwrap_or(t);
        // После перезагрузки роутера его подняла прошивка, раньше ядра.
        if matches!(ev, Event::Boot) && t.backend() == Backend::NativeWg {
            native::put_extra(&self.w, &self.id).await;
        }
        if t.relay_port().is_some() {
            return self.relayed(ev, t, map).await;
        }
        let kernel = t.backend() == Backend::Kernel;
        match ev {
            // B6, B23: приём работающего — `syncconf`, адреса, сверка маршрута; POST нет.
            // nativewg: запись и есть конфигурация — принимать нечего.
            Event::Boot if kernel && !t.restart_pending() => self.start(t, map, DevKind::Amneziawg, true, false, false).await,
            // DDNS мог смениться, пока ядро не работало: один перерезолв (финальное ревью).
            // Активный WAN nativewg ядру после рестарта неизвестен — текущий выбор, иначе
            // failback (I4) не с чем сравнить (ре-ревью). Сюда же — kernel, чья правка ждёт
            // DNS: приём поставил бы запись, которой туннель ещё не соответствует.
            Event::Boot => {
                let picked = self.wan.lock().unwrap_or_else(PoisonError::into_inner).pick(t.wan()).ok();
                self.change_mem(|m| {
                    let fill = m.active_wan.is_none() && picked.is_some();
                    if fill {
                        m.active_wan = picked;
                    }
                    fill
                });
                self.reresolve(t, map).await
            }
            Event::Wan(WanChange::Down(id)) if kernel => self.wan_down(id, t, map).await,
            Event::Wan(WanChange::Down(id)) => {
                self.relead(ev, t, map).await;
                self.v6_wan_down(id, t, map).await
            }
            Event::RouteFreed if !kernel => self.relead(ev, t, map).await,
            // Q8, Р6: перерезолв по смене WAN; kernel — только авто-режим или привязка к этому
            // WAN (ре-ревью: маршрут туннеля на другом WAN событие не касается).
            Event::Wan(WanChange::Up(id) | WanChange::Addr(id)) => {
                if !kernel || relay::wan_ours(t, id) {
                    self.reresolve(t, map).await
                }
            }
            // B18, F806: маршрут ребёнка — в поднявшегося родителя.
            Event::ParentUp(_) if kernel && !self.routed => match self.endpoint(t).await {
                Ok(ep) => self.retarget(t, map, ep).await,
                Err(e) => crate::log::warn(format_args!("туннель {}: адрес endpoint: {e}", self.id)),
            },
            Event::Hook(_) if !kernel => self.v6_guard(t).await,
            _ => {}
        }
    }

    /// Q4: в авто-режиме упал активный WAN — маршрут сразу на другой поднятый; поднятых нет
    /// или привязка явная — причина `WanDown`, интерфейс не опускается.
    async fn wan_down(&mut self, id: &str, t: &Tunnel, map: &BTreeMap<String, Iface>) {
        match t.wan() {
            WanRef::Auto => {
                if self.active_wan(t).as_deref() != Some(id) {
                    return;
                }
                match self.endpoint(t).await {
                    Ok(ep) => self.retarget(t, map, ep).await,
                    Err(e) => crate::log::warn(format_args!("туннель {}: адрес endpoint: {e}", self.id)),
                }
            }
            WanRef::Iface(bound) if bound == id => self.set_reason(Some(Reason::WanDown)),
            WanRef::Iface(_) | WanRef::Tunnel(_) => {}
        }
    }

    /// Q4 у nativewg с сервером IPv6: на другой WAN пира уводит прошивка, но с заглушкой вместо адреса, а своего хука не
    /// шлёт. Путь повторяется сразу, без сверки с устройством: к этому хуку прошивка могла до пира ещё не дойти. DNS не
    /// ждём — с упавшим WAN лежит и он. Другого поднятого нет — адрес вернёт подъём (`v6_lost`).
    async fn v6_wan_down(&mut self, id: &str, t: &Tunnel, map: &BTreeMap<String, Iface>) {
        if *t.wan() != WanRef::Auto || self.active_wan(t).as_deref() != Some(id) || !self.wan_picked(t) {
            return;
        }
        if let Some(ep) = self.known_endpoint(t).await.filter(SocketAddr::is_ipv6) {
            self.retarget(t, map, ep).await;
        }
    }

    /// Туннелю есть через что идти.
    fn wan_picked(&self, t: &Tunnel) -> bool {
        self.wan.lock().unwrap_or_else(PoisonError::into_inner).pick(t.wan()).is_ok()
    }

    /// Q8: адрес endpoint заново; сменился IP — перенацеливание, тот же — команд нет. Отказ
    /// резолва — W без причины: туннель работает на прежнем адресе.
    ///
    /// Кроме того перенацеливание идёт и на том же IP: у kernel — всегда (финальное ревью
    /// C1: устройство WAN пересоздано — строка маршрута ушла вместе с ним, а хуки пачки
    /// дают `Up`/`Addr`); в авто-режиме — когда выбор WAN сменился (I4: вернулся
    /// предпочтительный, failback); у nativewg — когда ядро потеряло адрес IPv6 (`v6_lost`). Резолв не удался —
    /// тогда на известном адресе. Повтор на живом связь не рвёт (строка заменяется, а не снимается) и на флеш
    /// не пишет.
    pub(super) async fn reresolve(&mut self, t: &Tunnel, map: &BTreeMap<String, Iface>) {
        if t.relay_port().is_some() {
            self.reroute(t, map, None).await;
            return;
        }
        let kernel = t.backend() == Backend::Kernel;
        let failback = *t.wan() == WanRef::Auto && {
            let picked = self.wan.lock().unwrap_or_else(PoisonError::into_inner).pick(t.wan()).ok();
            // Активный неизвестен (nativewg после рестарта ядра) — сравнивать не с чем.
            let active = self.active_wan(t);
            picked.is_some() && active.is_some() && picked != active
        };
        // Память пуста (рестарт ядра): kernel — адрес маршрута до endpoint; nativewg — адрес
        // пира в ядре (без DNS), он же — в память.
        let mut known = self.mem.borrow().endpoint.map(|e| e.ip());
        if known.is_none() {
            known = match t.backend() {
                Backend::Kernel => t.endpoint_route().map(|r| r.ip),
                Backend::NativeWg => {
                    let live = self.live_endpoint(t).await;
                    self.change_mem(|m| {
                        let fill = m.endpoint.is_none() && live.is_some();
                        if fill {
                            m.endpoint = live;
                        }
                        fill
                    });
                    live.map(|e| e.ip())
                }
            };
        }
        // Правка не применена — туннель работает на сервере, которого в записи уже нет.
        let server = &t.working_peer().unwrap_or(t.peer()).endpoint;
        let ep = match route::resolve_keeping(&*self.w.dns, server, known).await {
            Ok(ep) => ep,
            Err(e) => {
                crate::log::warn(format_args!("туннель {}: перерезолв endpoint: {e}", self.id));
                let known = if kernel { self.working_endpoint(t).await } else { self.mem.borrow().endpoint };
                match known {
                    Some(ep) => ep,
                    None => return,
                }
            }
        };
        if peer::v6_via_tunnel(t, ep) {
            return crate::log::warn(format_args!("туннель {}: у сервера остался один IPv6, адрес прежний: {}", self.id, record::V6_VIA_TUNNEL));
        }
        if known != Some(ep.ip()) || kernel || failback || self.v6_lost(t, ep).await {
            self.retarget(t, map, ep).await;
        } else {
            // Строка могла уйти вместе с устройством WAN, как у kernel.
            self.lead(t, map, ep.ip()).await;
        }
    }

    /// Перерыв у WAN стёр в ядре адрес IPv6: у пира заглушка (B12) либо его там нет, а своего хука прошивка об этом не
    /// шлёт (R131). WAN лежит — ставить рано, поставит его подъём.
    async fn v6_lost(&self, t: &Tunnel, ep: SocketAddr) -> bool {
        ep.is_ipv6() && self.wan_picked(t) && self.live_endpoint(t).await.is_none()
    }

    /// WAN, на котором туннель работает: память шага; пуста (рестарт ядра) — WAN маршрута
    /// до endpoint.
    fn active_wan(&self, t: &Tunnel) -> Option<String> {
        self.mem.borrow().active_wan.clone().or_else(|| t.endpoint_route().and_then(|r| r.wan.clone()))
    }

    /// Пир записи в устройстве `nwgN`.
    pub(super) async fn live_peer(&self, t: &Tunnel) -> Option<PeerStat> {
        let l = t.link()?;
        let (wg, dev) = (self.w.wg.clone(), l.kernel().to_owned());
        let peers = tokio::task::spawn_blocking(move || wg.peers(Family::Wireguard, &dev)).await.ok()?.ok()?;
        let key = &t.peer().public_key;
        peers.into_iter().find(|p| awgm_proto::keys::base64(&p.public_key) == *key)
    }

    /// Адрес пира записи в устройстве; заглушка NDMS (B12) и `0.0.0.0`, пока NDMS адреса не
    /// поставил, — не адрес.
    async fn live_endpoint(&self, t: &Tunnel) -> Option<SocketAddr> {
        let ep = self.live_peer(t).await?.endpoint?;
        (ep.to_string() != conf::NDMS_ENDPOINT_PLACEHOLDER && !ep.ip().is_unspecified()).then_some(ep)
    }

    /// Адрес, на котором стоит пир nativewg; DNS нет. Литерал записи — раньше памяти: при
    /// неприменённой смене сервера в памяти ещё прежний. Память пуста (рестарт ядра) — адрес из
    /// устройства.
    pub(super) async fn known_endpoint(&self, t: &Tunnel) -> Option<SocketAddr> {
        match self.remembered_endpoint(t) {
            Some(ep) => Some(ep),
            None => self.live_endpoint(t).await,
        }
    }

    /// То же без устройства.
    pub(super) fn remembered_endpoint(&self, t: &Tunnel) -> Option<SocketAddr> {
        t.peer_endpoint().parse().ok().or(self.mem.borrow().endpoint)
    }

    /// Адрес, на котором работает поднятый kernel: память шага, пуста (рестарт ядра) — пир
    /// устройства. Он там один; по ключу записи не ищется — его могла сменить неприменённая правка.
    pub(super) async fn working_endpoint(&self, t: &Tunnel) -> Option<SocketAddr> {
        let known = self.mem.borrow().endpoint;
        if known.is_some() {
            return known;
        }
        let (wg, dev) = (self.w.wg.clone(), t.link()?.kernel().to_owned());
        let peers = tokio::task::spawn_blocking(move || wg.peers(Family::Amneziawg, &dev)).await.ok()?.ok()?;
        peers.into_iter().next()?.endpoint
    }

    /// Адрес, на котором туннель работает, иначе — резолв его сервера (не записи: `retarget` пишет
    /// адрес работающему пиру).
    pub(super) async fn endpoint(&self, t: &Tunnel) -> Result<SocketAddr, String> {
        match self.working_endpoint(t).await {
            Some(ep) => Ok(ep),
            None => route::resolve_endpoint(&*self.w.dns, &t.working_peer().unwrap_or(t.peer()).endpoint).await,
        }
    }

    /// Новый адрес и/или путь до endpoint без перезапуска.
    pub(super) async fn retarget(&mut self, t: &Tunnel, map: &BTreeMap<String, Iface>, ep: SocketAddr) {
        self.routed = true;
        let (r, wan_id, via) = match t.backend() {
            Backend::Kernel => {
                let tg = match self.target(t, map) {
                    Ok(tg) => tg,
                    Err(r) => {
                        self.set_reason(Some(r));
                        return;
                    }
                };
                (kernel::retarget(&self.w, &self.id, ep, tg.wan(), tg.parent()).await, tg.wan_id, None)
            }
            Backend::NativeWg => match self.native_path(t, map) {
                Ok((via, wan_id)) => {
                    // Сначала маршрут на новый адрес, затем адрес пиру.
                    self.lead(t, map, ep.ip()).await;
                    (native::retarget(&self.w, &self.id, ep, via.as_deref()).await, wan_id, via)
                }
                Err(r) => return self.set_reason(Some(r)),
            },
        };
        // kernel: ушли только `awg set` и `ip route`, хуков NDMS они не дают — своё окно лишь
        // глушило бы повтор DNS.
        if t.backend() == Backend::NativeWg {
            self.stepped(r.sent, t);
        }
        match r.result {
            Ok(()) => {
                self.bound = via;
                // Снимаются только причины пути (ревью I4): отказ записи ретаргет не чинит.
                // Правка всё ещё ждёт — её причина возвращается.
                let path = matches!(
                    self.mem.borrow().reason,
                    Some(Reason::Kernel(_) | Reason::WanDown | Reason::ParentDown | Reason::ParentGone | Reason::Dns(_))
                );
                if path {
                    // По хранилищу: `t` может быть прежней записью (`running`).
                    let waits = self.w.store.get().tunnels.get(&self.id).is_some_and(Tunnel::restart_pending);
                    self.set_reason(self.refusal.clone().filter(|_| waits));
                }
                self.change_mem(|m| {
                    let changed = m.endpoint != Some(ep) || m.active_wan != wan_id;
                    m.endpoint = Some(ep);
                    m.active_wan = wan_id;
                    changed
                });
            }
            Err(e) => self.step_failed(Some(e), r.sent),
        }
    }

    /// Страж IPv6-endpoint nativewg (замена тикера Go): NDMS IPv6 не принимает, адрес в ядро
    /// ставит `wg set` (B12), а переподъём пира в NDMS кладёт заглушку. На хук своего
    /// интерфейса вне своего окна адрес пира сверяется и ставится заново; в NDMS — ничего,
    /// окно не открывается.
    async fn v6_guard(&self, t: &Tunnel) {
        let Some(l) = t.link() else { return };
        let Some(want) = self.known_endpoint(t).await.filter(SocketAddr::is_ipv6) else { return };
        let Some(p) = self.live_peer(t).await else { return };
        if p.endpoint == Some(want) {
            return;
        }
        let op = kernel::Op::new(&self.w, &self.id);
        if let Err(e) = peer::wg_endpoint(&op, l.kernel(), &t.peer().public_key, want).await {
            crate::log::warn(format_args!("туннель {}: страж endpoint: {e}", self.id));
        }
    }

    /// Маршрута до сервера нет или он не там, куда его ведёт запись: разбор смены WAN сорвался (NDMS
    /// молчал), перестановка упала.
    pub(super) fn off_route(&self, t: &Tunnel, map: &BTreeMap<String, Iface>) -> bool {
        let snap = self.w.store.get();
        let route = snap.tunnels.get(&self.id).and_then(Tunnel::endpoint_route);
        match (route, self.target(t, map)) {
            (route, Ok(tg)) => route.is_none_or(|r| r.wan != tg.wan_id || tg.parent.as_ref().is_some_and(|(_, dev)| *dev != r.dev)),
            _ => false,
        }
    }
}
