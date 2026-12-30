//! Туннель nativewg через родителя (Р26). Путь ведёт прошивка, по привязке пира (`connect`): лёг родитель — она
//! снимает пира, поднялся — возвращает сама. Не держит она одного: запись родителя снесли — привязку стирает и через
//! ~5 с ведёт ребёнка напрямую, мимо туннеля (стенд KN-1810).

use super::*;

/// Есть ли на роутере запись туннеля `p`: номер и метка — освободившийся номер мог занять чужой интерфейс. Описания
/// у только что импортированной в карте ещё нет: пустое — не чужое.
pub(super) fn listed(d: &CoreData, p: &TunnelId, map: &BTreeMap<String, Iface>) -> bool {
    let i = d.tunnels.get(p).and_then(Tunnel::link).and_then(|l| map.get(l.ndms()));
    i.is_some_and(|i| i.description.is_empty() || link::owner(&i.description).as_ref() == Some(p))
}

impl Task {
    /// Включённый nativewg, которого роутер ведёт через родителя, — каким он на роутере (правка к другому пути может
    /// ждать), и этот родитель.
    fn led(&self, t: &Tunnel) -> Option<(Tunnel, TunnelId)> {
        let on = t.on_router().unwrap_or_else(|| t.clone());
        let ours = t.backend() == Backend::NativeWg && t.enabled() && t.link().is_some();
        let WanRef::Tunnel(p) = on.wan().clone() else { return None };
        ours.then_some((on, p))
    }

    /// Записи родителя, через которого туннель идёт, на роутере нет — поднятый гасится, первой же командой;
    /// намерение прежнее, поднимет его `ParentUp`. Доказательство — только свежий список: не прочитан — туннель
    /// работает, а спросит снова повтор причины. Запись есть, а привязку к прежней снос уже стёр (`lost`) —
    /// поднятый привязывается заново. `true` — погашен или не прочитано.
    pub(super) async fn orphaned(&mut self, t: &Tunnel, lost: bool) -> bool {
        let (Some((on, p)), Some(l)) = (self.led(t), t.link()) else { return false };
        let map = match self.w.ndms.ifaces().confirm_all().await {
            Ok(m) => m,
            Err(e) => {
                crate::log::warn(format_args!("туннель {}: есть ли запись родителя {p}, не узнать: {e}", self.id));
                self.set_reason(Some(Reason::Ndms(e.to_string())));
                return true;
            }
        };
        let up = map.get(l.ndms()).is_some_and(|i| i.conf == "running") || self.window.unconfirmed_up() == Some(true);
        let there = listed(&self.w.store.get(), &p, &map);
        if up && there && lost {
            self.rebind(&on, &map).await;
        }
        if !up || there {
            return false;
        }
        let r = native::stop_now(&self.w, &self.id, &map).await;
        crate::log::warn(format_args!("туннель {}: запись родителя {p} снесена — останавливаю: пошёл бы мимо него", self.id));
        self.w.speed.halt(&self.id);
        self.stepped(r.sent, t);
        // Не `step_failed`: `down`, чей ответ пропал, причину снял бы своим хуком, а без неё `ParentUp` — не повод.
        // Отвергнутый — причина с поводами `Ndms`: туннель поднят, и `Rejected` его так и оставил бы.
        self.set_reason(Some(match r.result {
            Ok(()) => Reason::ParentGone,
            Err(Reason::Rejected(m)) => Reason::Ndms(format!("интерфейс не остановился: {m}")),
            Err(r) => r,
        }));
        true
    }

    /// Хук о сносе записи `p`; ребёнку, который ждёт её правкой, а идёт другим путём, — ничего.
    pub(super) async fn parent_lost(&mut self, p: &TunnelId, t: &Tunnel) {
        if self.led(t).is_some_and(|(_, on)| on == *p) {
            self.orphaned(t, true).await;
        }
    }

    /// Привязка к нынешней записи родителя, на прежнем адресе.
    async fn rebind(&mut self, on: &Tunnel, map: &BTreeMap<String, Iface>) {
        let ep = match self.known_endpoint(on).await {
            Some(ep) => Ok(ep),
            None => peer::server(&self.w, on).await,
        };
        match ep {
            Ok(ep) => self.retarget(on, map, ep).await,
            Err(r) => self.set_reason(Some(r)),
        }
    }

    /// После каждого события: туннель показан «родителя нет», а поднят и идёт через него — что бы ни поставило
    /// причину и кто бы его ни включил, решает `orphaned`. Идёт другим путём, пока ждёт правка к родителю, — работает.
    pub(super) async fn keep_parent(&mut self) {
        if self.mem.borrow().reason != Some(Reason::ParentGone) {
            return;
        }
        let Some(t) = self.w.store.get().tunnels.get(&self.id).cloned() else { return };
        if self.led(&t).is_some_and(|(on, _)| on.wan() == t.wan()) && self.raised(&t).await == Some(true) {
            // Окажется, что родитель есть, — отказ ждущей правки за ним вернулся бы причиной, и так на каждое событие.
            self.refusal.take_if(|r| *r == Reason::ParentGone);
            self.orphaned(&t, true).await;
        }
    }

    /// Повод спросить о родителе, кроме его сноса и включения не нами: старт ядра, «Включить» и повтор после
    /// молчания NDMS.
    pub(super) fn asks_parent(&self, ev: &Event) -> bool {
        self.silent_again(ev) || matches!(ev, Event::Boot | Event::Enable)
    }

    /// Правка ведёт к родителю, чьей записи на роутере нет: к чужому интерфейсу под его номером не привязываем.
    pub(super) async fn leads_nowhere(&self, t: &Tunnel) -> bool {
        let WanRef::Tunnel(p) = t.wan() else { return false };
        let map = self.w.ndms.ifaces().snapshot(Duration::MAX).await;
        map.is_ok_and(|m| !listed(&self.w.store.get(), p, &m))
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
