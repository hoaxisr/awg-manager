//! Туннель nativewg через родителя (Р26). Путь ведёт прошивка, по привязке пира (`connect`): лёг родитель — она
//! снимает пира, поднялся — возвращает сама. Не держит она одного: запись родителя снесли — привязку стирает и через
//! ~5 с ведёт ребёнка напрямую, мимо туннеля (стенд KN-1810).

use super::*;

/// Есть ли на роутере запись туннеля `p`.
pub(super) fn listed(d: &CoreData, p: &TunnelId, map: &BTreeMap<String, Iface>) -> bool {
    d.tunnels.get(p).and_then(Tunnel::link).is_some_and(|l| map.contains_key(l.ndms()))
}

impl Task {
    /// Записи родителя, через которого туннель идёт, на роутере нет — поднятый гасится, первой же командой;
    /// намерение прежнее, поднимет его `ParentUp`. Доказательство — только свежий список: не прочитан — туннель
    /// работает, а спросит снова повтор причины. `true` — погашен или не прочитано.
    pub(super) async fn orphaned(&mut self, t: &Tunnel) -> bool {
        let on = t.on_router();
        let (WanRef::Tunnel(p), Some(l)) = (on.as_ref().unwrap_or(t).wan(), t.link()) else { return false };
        if t.backend() != Backend::NativeWg || !t.enabled() {
            return false;
        }
        let map = match self.w.ndms.ifaces().confirm_all().await {
            Ok(m) => m,
            Err(e) => {
                crate::log::warn(format_args!("туннель {}: есть ли запись родителя {p}, не узнать: {e}", self.id));
                self.set_reason(Some(Reason::Ndms(e.to_string())));
                return true;
            }
        };
        let up = map.get(l.ndms()).is_some_and(|i| i.conf == "running") || self.window.unconfirmed_up() == Some(true);
        if !up || listed(&self.w.store.get(), p, &map) {
            return false;
        }
        let r = native::stop_now(&self.w, &self.id, &map).await;
        crate::log::warn(format_args!("туннель {}: запись родителя {p} снесена — останавливаю: пошёл бы мимо него", self.id));
        self.w.speed.halt(&self.id);
        self.stepped(r.sent, t);
        // Не `step_failed`: `down`, чей ответ пропал, причину снял бы своим хуком, а без неё `ParentUp` — не повод.
        self.set_reason(Some(r.result.err().unwrap_or(Reason::ParentGone)));
        true
    }

    /// Повод спросить о родителе, кроме его сноса и включения не нами: старт ядра, «Включить» и повтор после
    /// молчания NDMS.
    pub(super) fn asks_parent(&self, ev: &Event) -> bool {
        let silent = matches!(&self.mem.borrow().reason, Some(r @ Reason::Ndms(_)) if r.retry_on(ev, self.busy()));
        silent || matches!(ev, Event::Boot | Event::Enable)
    }

    /// Привязка пира и WAN для памяти. WAN выбирает прошивка (`connect`); в память — выбор модели, как у
    /// старта (`started`): иначе failback (I4) повторялся бы на каждый `Wan(Up)`. Поднятых нет — прежний.
    pub(super) fn native_path(
        &self,
        t: &Tunnel,
        map: &BTreeMap<String, Iface>,
    ) -> Result<(Option<String>, Option<String>), Reason> {
        let wan = match self.target(t, map) {
            Ok(tg) => tg.wan_id,
            Err(Reason::ParentGone) => return Err(Reason::ParentGone),
            Err(_) => self.mem.borrow().active_wan.clone(),
        };
        Ok((via_of(&self.w.store.get(), t)?, wan))
    }
}
