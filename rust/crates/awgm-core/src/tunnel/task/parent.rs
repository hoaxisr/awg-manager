//! Туннель через родителя (B18): хуки родителя — у обоих бэкендов; у nativewg (Р26) — ещё ожидание и привязка
//! пира. Поднят ли родитель, решает `target`.

use super::*;

impl Task {
    /// Родитель поднялся: сообщила его задача (`proven`) или хук — решает то, что пришло первым, второе уже ни
    /// при чём. Ничего не шлётся, если он не падал, а ребёнок его не ждал; задача родителя — повод и своей
    /// причине ребёнка. Прежнему родителю ждущей правки — `rejoin`.
    pub(super) async fn parent_up(&mut self, p: TunnelId, t: &Tunnel, proven: bool) {
        let own = *t.wan() == WanRef::Tunnel(p.clone());
        let down = Some(Reason::ParentDown);
        let reason = self.mem.borrow().reason.clone();
        let refused = self.refusal == down && t.restart_pending();
        let waits = own && (reason == down || refused || (proven && reason.is_some()));
        if !waits && !self.fallen.contains(&p) {
            return;
        }
        if !own {
            return self.rejoin(&p, t, proven).await;
        }
        // У kernel поднятой записи мало: нужно и устройство. Нет карты — причину поставит шаг.
        if !proven && self.w.ndms.ifaces().snapshot(Duration::MAX).await.is_ok_and(|m| self.parent_dev(&p, &m, false).is_none()) {
            return;
        }
        self.fallen.remove(&p);
        self.step(&Event::ParentUp(p), t).await;
    }

    /// Старт ядра: хука о падении лежащего родителя уже не будет.
    pub(super) async fn boot_fallen(&mut self, t: &Tunnel) {
        let Ok(map) = self.w.ndms.ifaces().snapshot(Duration::MAX).await else { return };
        let snap = self.w.store.get();
        let lies = |p: &TunnelId| record::goes_via(t, p) && self.parent_dev(p, &map, false).is_none();
        let fallen: Vec<TunnelId> = snap.tunnels.iter().map(|(p, _)| p).filter(|p| lies(p)).cloned().collect();
        self.fallen.extend(fallen);
    }

    /// Путь поднятого — снова через прежнего родителя `p`: правка ждёт нового, а роутер ведёт туннель через
    /// `p`. Правка и её причина не трогаются, отказ — в журнал. Что на роутере, неизвестно (`stale`) — ничего.
    pub(super) async fn rejoin(&mut self, p: &TunnelId, t: &Tunnel, proven: bool) {
        if !record::goes_via(t, p) || t.stale() || self.conf_up(t).await != Some(true) {
            return;
        }
        let Ok(map) = self.w.ndms.ifaces().snapshot(Duration::MAX).await else { return };
        let Some(dev) = self.parent_dev(p, &map, proven) else { return };
        let on = t.on_router();
        let t = on.as_ref().unwrap_or(t);
        let r = match self.endpoint(t).await {
            Err(e) => Err(Reason::Dns(e)),
            Ok(ep) if t.backend() == Backend::Kernel => kernel::retarget(&self.w, &self.id, ep, None, Some(&dev)).await.result,
            Ok(ep) => match via_of(&self.w.store.get(), t) {
                Ok(via) => {
                    let r = native::retarget(&self.w, &self.id, ep, via.as_deref()).await;
                    self.stepped(r.sent, t);
                    r.result
                }
                Err(e) => Err(e),
            },
        };
        match r {
            Ok(()) => drop(self.fallen.remove(p)),
            Err(e) => crate::log::warn(format_args!("туннель {}: путь через прежнего родителя {p}: {e}", self.id)),
        }
    }

    /// Родитель лёг под работающим: видна причина, команд нет. Прежнюю причину не перекрывает — у неё свои
    /// поводы повтора. Не поднятому (ждёт `Boot`, остановлен) причину поставит его старт.
    pub(super) async fn parent_fell(&mut self, p: TunnelId, t: &Tunnel) {
        self.fallen.insert(p.clone());
        let on = t.on_router();
        let free = self.mem.borrow().reason.is_none();
        if !free || !t.enabled() || *on.as_ref().unwrap_or(t).wan() != WanRef::Tunnel(p) {
            return;
        }
        if self.window.unconfirmed_up() == Some(true) || self.conf_up(t).await == Some(true) {
            self.set_reason(Some(Reason::ParentDown));
        }
    }

    /// nativewg, чей родитель лежит. Интерфейс самого туннеля при этом бывает поднят.
    pub(super) fn orphan(&self, t: &Tunnel, map: &BTreeMap<String, Iface>) -> bool {
        t.backend() == Backend::NativeWg && matches!(self.target(t, map, false), Err(Reason::ParentDown))
    }

    /// Правка уводит поднятый туннель к лежащему родителю: как и у kernel, до его подъёма
    /// (повод бывает и его доказательством) туннель работает прежним путём.
    pub(super) async fn parent_first(&self, ev: &Event, from: &Tunnel, t: &Tunnel) -> bool {
        if t.wan() == from.wan() || ev.proves(t) || self.conf_up(t).await != Some(true) {
            return false;
        }
        self.w.ndms.ifaces().snapshot(Duration::MAX).await.is_ok_and(|map| self.orphan(t, &map))
    }

    /// Привязка пира и WAN для памяти. WAN выбирает прошивка (`connect`); в память — выбор модели, как у
    /// старта (`started`): иначе failback (I4) повторялся бы на каждый `Wan(Up)`. Поднятых нет — прежний.
    pub(super) fn native_path(
        &self,
        t: &Tunnel,
        map: &BTreeMap<String, Iface>,
        parent_proven: bool,
    ) -> Result<(Option<String>, Option<String>), Reason> {
        let wan = match self.target(t, map, parent_proven) {
            Ok(tg) => tg.wan_id,
            Err(Reason::ParentDown) => return Err(Reason::ParentDown),
            Err(_) => self.mem.borrow().active_wan.clone(),
        };
        Ok((via_of(&self.w.store.get(), t)?, wan))
    }
}
