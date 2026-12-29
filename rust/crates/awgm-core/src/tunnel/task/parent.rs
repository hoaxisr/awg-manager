//! Туннель через родителя (B18): хуки родителя — у обоих бэкендов; у nativewg (Р26) — ещё ожидание и привязка
//! пира. Поднят ли родитель, решает `target`.

use super::*;

impl Task {
    /// Родитель поднялся: `ParentUp` ждавшему его. Ребёнка могли включить раньше этого хука, но позже подъёма —
    /// тогда `ParentUp` от задачи родителя он уже пропустил. Не ждавшему — ничего.
    pub(super) async fn parent_raised(&mut self, p: TunnelId, t: &Tunnel) {
        let down = Some(Reason::ParentDown);
        let waits = self.mem.borrow().reason == down || self.refusal == down;
        if !waits || *t.wan() != WanRef::Tunnel(p.clone()) {
            return;
        }
        // У kernel поднятой записи мало: `ParentUp` доказывает и устройство. Нет карты — причину поставит шаг.
        let map = self.w.ndms.ifaces().snapshot(Duration::MAX).await;
        if map.map_or(true, |m| self.parent_dev(&p, &m, false).is_some()) {
            self.step(&Event::ParentUp, t).await;
        }
    }

    /// Родитель лёг под работающим: видна причина, команд нет. Прежнюю причину не перекрывает — у неё свои
    /// поводы повтора. Не поднятому (ждёт `Boot`, остановлен) причину поставит его старт.
    pub(super) async fn parent_fell(&mut self, p: TunnelId, t: &Tunnel) {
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
    /// (`Event::ParentUp` доказывает его сам) туннель работает прежним путём.
    pub(super) async fn parent_first(&self, ev: &Event, from: &Tunnel, t: &Tunnel) -> bool {
        if t.wan() == from.wan() || matches!(ev, Event::ParentUp) || self.conf_up(t).await != Some(true) {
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
