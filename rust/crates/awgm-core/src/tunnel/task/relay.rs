//! Поднятый туннель через локальное реле (tunnels B35–B38). Маршрут до сервера ведём мы, пира — прошивка, и она
//! опускает его вместе с WAN и на `127.0.0.1`: после смены выхода пиру не на связи повторяются прежние адрес и
//! привязка.

use super::*;

impl Task {
    /// События поднятого; остальные путь до сервера не меняют.
    pub(super) async fn relayed(&mut self, ev: &Event, t: &Tunnel, map: &BTreeMap<String, Iface>) {
        let wan = match ev {
            Event::Boot => false,
            Event::Wan(WanChange::Up(id) | WanChange::Addr(id)) if wan_ours(t, id) => true,
            Event::Wan(WanChange::Down(id)) if self.led_by(t, id) => true,
            // Связь со сменой WAN могла пропасть позже неё: роутер говорит об этом своим хуком.
            Event::Hook(_) if self.nudge && !linked(t, map) => return self.repeat_peer(t, map).await,
            _ => return,
        };
        if self.reroute(t, map).await && wan {
            self.nudge = true;
            if !linked(t, map) {
                self.repeat_peer(t, map).await;
            }
        }
    }

    /// Правку применили: сервер, WAN или само реле могли смениться. Лежащему маршрут поставит старт.
    pub(super) async fn relay_edited(&mut self, t: &Tunnel) {
        if t.relay_port().is_some()
            && t.enabled()
            && self.conf_up(t).await == Some(true)
            && let Ok(map) = self.w.ndms.ifaces().snapshot(Duration::MAX).await
        {
            self.reroute(t, &map).await;
        }
    }

    /// Маршрут до сервера по нынешним DNS и WAN; `false` — не встал, причина показана.
    pub(super) async fn reroute(&mut self, t: &Tunnel, map: &BTreeMap<String, Iface>) -> bool {
        let r = match self.target(t, map) {
            Ok(tg) => native::reroute(&self.w, &self.id, t, tg.wan()).await,
            Err(r) => Err(r),
        };
        let done = r.is_ok();
        if let Err(r) = r {
            self.set_reason(Some(r));
        }
        done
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
            WanRef::Auto => t.endpoint_route().and_then(|r| r.wan.as_deref()) == Some(id),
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

/// Пир на связи по счёту роутера.
fn linked(t: &Tunnel, map: &BTreeMap<String, Iface>) -> bool {
    t.link().and_then(|l| map.get(l.ndms())).is_some_and(|i| i.link_up)
}
