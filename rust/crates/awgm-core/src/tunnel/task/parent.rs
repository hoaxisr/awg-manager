//! nativewg через туннель-родителя (B18, Р26): ожидание родителя и привязка пира. Родителя, как у kernel,
//! разбирает `target`.

use super::*;

impl Task {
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
