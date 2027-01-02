//! Поднятый туннель через локальное реле (tunnels B35–B38). Маршрут до сервера ведём мы, пира — прошивка, и она
//! опускает его вместе с WAN и на `127.0.0.1`: после смены выхода пиру не на связи повторяются прежние адрес и
//! привязка.

use super::*;

/// Переносится сам путь: ждать DNS нельзя — с упавшим WAN лежит и он.
pub(super) fn moving(ev: &Event) -> bool {
    matches!(ev, Event::Wan(WanChange::Down(_)) | Event::RouteFreed)
}

impl Task {
    /// События поднятого; остальные путь до сервера не меняют.
    pub(super) async fn relayed(&mut self, ev: &Event, t: &Tunnel, map: &BTreeMap<String, Iface>) {
        let id = match ev {
            // Что было с WAN, пока ядро не работало, неизвестно.
            Event::Boot => None,
            Event::Wan(WanChange::Up(id) | WanChange::Addr(id)) if wan_ours(t, id) => Some(id),
            Event::Wan(WanChange::Down(id)) if self.led_by(t, id) => Some(id),
            // Связь со сменой WAN могла пропасть позже неё: роутер говорит об этом своим хуком.
            Event::Hook(_) if self.nudge && !linked(t, map) => return self.repeat_peer(t, map).await,
            _ => return,
        };
        let was = exit(t);
        let ip = self.known_server(t).filter(|_| moving(ev));
        if !self.reroute(t, map, ip).await {
            return;
        }
        // Чужой WAN пира не касается: повтор ему — запись в роутер.
        let now = self.w.store.get().tunnels.get(&self.id).and_then(exit);
        if id.is_none() || now != was || now.as_ref() == id {
            self.nudge = true;
            if !linked(t, map) {
                self.repeat_peer(t, map).await;
            }
        }
    }

    /// Правка `t` вместо `from` ведёт к другому серверу или другим путём: есть ли адрес и свободен ли маршрут — до
    /// первой команды, иначе работающий остался бы без прежнего (R092). `None` — адрес прежний или правка не о нём.
    pub(super) async fn relay_ready(&mut self, ev: &Event, from: &Tunnel, t: &Tunnel) -> Result<Option<IpAddr>, Reason> {
        let server = from.relay_port().is_none() || t.peer().endpoint != from.peer().endpoint;
        if t.relay_port().is_none() || !(server || t.wan() != from.wan()) {
            return Ok(None);
        }
        let ip = match self.remembered_server(t).filter(|_| moving(ev)) {
            Some(ip) => ip,
            None if server => native::server_ip(&self.w, t, from.endpoint_route().map(|r| r.ip)).await?,
            // Сменился один WAN: DNS правку не держит.
            None => match self.known_server(t) {
                Some(ip) => ip,
                None => return Ok(None),
            },
        };
        if t.enabled() && self.conf_up(t).await == Some(true) {
            let map = self.w.ndms.ifaces().snapshot(Duration::MAX).await.map_err(|e| Reason::Ndms(e.to_string()))?;
            // WAN лежит — правка применяется, а путь его ждёт (B27).
            if let Ok(tg) = self.target(t, &map)
                && let Err(r) = self.path_free(t, &tg, ip)
            {
                self.resolved = Some((t.peer().endpoint.clone(), ip));
                return Err(r);
            }
        }
        Ok(Some(ip))
    }

    /// Правку применили: сервер, WAN или само реле могли смениться; `ip` — из `relay_ready`. Лежащему маршрут
    /// поставит старт.
    pub(super) async fn relay_edited(&mut self, t: &Tunnel, ip: Option<IpAddr>) {
        if t.relay_port().is_some()
            && t.enabled()
            && self.conf_up(t).await == Some(true)
            && let Ok(map) = self.w.ndms.ifaces().snapshot(Duration::MAX).await
        {
            let ip = ip.or_else(|| self.known_server(t));
            self.reroute(t, &map, ip).await;
        }
    }

    /// Маршрут до сервера по нынешнему WAN; `ip` — адрес, если он уже известен, иначе имя разрешается заново, а DNS
    /// молчит — остаётся прежний (B37). `false` — не встал, причина показана.
    pub(super) async fn reroute(&mut self, t: &Tunnel, map: &BTreeMap<String, Iface>, mut ip: Option<IpAddr>) -> bool {
        let r = match self.target(t, map) {
            Ok(tg) => match self.server_or_known(t, ip).await {
                Ok(to) => {
                    ip = Some(to);
                    native::reroute(&self.w, &self.id, t, to, tg.wan()).await
                }
                Err(r) => Err(r),
            },
            Err(r) => Err(r),
        };
        let Err(r) = r else {
            self.resolved.take_if(|(name, _)| *name == t.peer().endpoint);
            return true;
        };
        if let Some(ip) = ip {
            self.resolved = Some((t.peer().endpoint.clone(), ip));
        }
        self.set_reason(Some(r));
        false
    }

    async fn server_or_known(&self, t: &Tunnel, ip: Option<IpAddr>) -> Result<IpAddr, Reason> {
        if let Some(ip) = ip {
            return Ok(ip);
        }
        let known = self.known_server(t);
        match (native::server_ip(&self.w, t, known).await, known) {
            (Err(e), Some(ip)) => {
                crate::log::warn(format_args!("туннель {}: адрес сервера прежний: {e}", self.id));
                Ok(ip)
            }
            (r, _) => r,
        }
    }

    /// Адрес сервера записи, с которой туннель работает.
    pub(super) fn known_server(&self, t: &Tunnel) -> Option<IpAddr> {
        self.remembered_server(t).or_else(|| t.endpoint_route().map(|r| r.ip))
    }

    fn remembered_server(&self, t: &Tunnel) -> Option<IpAddr> {
        self.resolved.as_ref().filter(|(name, _)| *name == t.peer().endpoint).map(|(_, ip)| *ip)
    }

    async fn repeat_peer(&mut self, t: &Tunnel, map: &BTreeMap<String, Iface>) {
        self.nudge = false;
        if let Ok(ep) = peer::server(&self.w, t).await {
            self.retarget(t, map, ep).await;
        }
    }

    /// Не поднимался только путь, а пир за реле на связи: ему ничего не повторяется, пока она есть.
    pub(super) fn spares_peer(&mut self, t: &Tunnel, map: &BTreeMap<String, Iface>) -> bool {
        let path = matches!(self.mem.borrow().reason, Some(Reason::WanDown | Reason::Kernel(_)));
        self.nudge = t.relay_port().is_some() && path && linked(t, map);
        self.nudge
    }

    /// Маршрут до сервера — через WAN `id`, или туннель привязан к нему.
    fn led_by(&self, t: &Tunnel, id: &str) -> bool {
        match t.wan() {
            WanRef::Auto => exit(t).as_deref() == Some(id),
            _ => wan_ours(t, id),
        }
    }
}

/// Туннель ходит через WAN `id` или через любой.
pub(super) fn wan_ours(t: &Tunnel, id: &str) -> bool {
    match t.wan() {
        WanRef::Auto => true,
        WanRef::Iface(w) => w == id,
        WanRef::Tunnel(_) => false,
    }
}

/// WAN, через который стоит маршрут до сервера.
pub(super) fn exit(t: &Tunnel) -> Option<String> {
    t.endpoint_route().and_then(|r| r.wan.clone())
}

/// Пир на связи по счёту роутера.
fn linked(t: &Tunnel, map: &BTreeMap<String, Iface>) -> bool {
    t.link().and_then(|l| map.get(l.ndms())).is_some_and(|i| i.link_up)
}
