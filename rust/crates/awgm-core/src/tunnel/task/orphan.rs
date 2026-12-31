//! Туннель nativewg через родителя (Р26). Путь ведёт прошивка, по привязке пира (`connect`): лёг родитель — она
//! снимает пира, поднялся — возвращает сама. Не держит она одного: запись родителя снесли — привязку стирает и через
//! ~5 с ведёт ребёнка напрямую, мимо туннеля (стенд KN-1810).

use super::*;
use crate::ndms::ifaces::Map;
use crate::ndms::transport::RciError;

fn entry<'m>(d: &CoreData, p: &TunnelId, map: &'m BTreeMap<String, Iface>) -> Option<&'m Iface> {
    d.tunnels.get(p).and_then(Tunnel::link).and_then(|l| map.get(l.ndms()))
}

/// Есть ли на роутере запись туннеля `p`: номер и метка — освободившийся номер мог занять чужой интерфейс, и без
/// описания тоже. Карта хуков — через `labelled`.
pub(super) fn listed(d: &CoreData, p: &TunnelId, map: &BTreeMap<String, Iface>) -> bool {
    entry(d, p, map).is_some_and(|i| link::owner(&i.description).as_ref() == Some(p))
}

impl Task {
    /// nativewg, которого роутер ведёт через родителя, — каким он на роутере (правка к другому пути может ждать), и
    /// этот родитель.
    fn led(&self, t: &Tunnel) -> Option<(Tunnel, TunnelId)> {
        let on = t.on_router().unwrap_or_else(|| t.clone());
        let ours = t.backend() == Backend::NativeWg && t.link().is_some();
        let WanRef::Tunnel(p) = on.wan().clone() else { return None };
        ours.then_some((on, p))
    }

    /// Пир привязан к нынешней записи родителя `p`.
    fn holds(&self, p: &TunnelId) -> bool {
        let d = self.w.store.get();
        self.bound.is_some() && self.bound.as_deref() == d.tunnels.get(p).and_then(Tunnel::link).map(link::Link::ndms)
    }

    /// Карта хуков, годная для `listed`. Описания хуки не несут: у только что импортированного родителя его в карте
    /// ещё нет, и чужой он или наш, скажет свежий список — метка ушла роутеру раньше, чем `link` в хранилище.
    pub(super) async fn labelled(&self, t: &Tunnel, map: Result<Map, RciError>) -> Result<Map, RciError> {
        let bare = |m: &Map, p| entry(&self.w.store.get(), p, m).is_some_and(|i| i.description.is_empty());
        match (map, t.wan()) {
            (Ok(m), WanRef::Tunnel(p)) if t.backend() == Backend::NativeWg && bare(&m, p) => self.w.ndms.ifaces().confirm_all().await,
            (map, _) => map,
        }
    }

    /// Старт ядра: к чему привязан пир, говорят настройки роутера — прошлое ядро могло не дождаться ответа. Не
    /// прочитаны — ни к чему: поднятый привяжется заново, повтор той же привязки связь не рвёт.
    pub(super) async fn read_binding(&mut self, t: &Tunnel) {
        let (Some((on, _)), Some(l)) = (self.led(t), t.link()) else { return };
        self.bound = self.w.ndms.peer_via(l.ndms(), &on.peer().public_key).await.unwrap_or_else(|e| {
            crate::log::warn(format_args!("туннель {}: привязка пира не прочитана: {e}", self.id));
            None
        });
    }

    /// Родитель `p` поднялся, а выключенный ребёнок привязан не к нынешней его записи: привязка — сразу, иначе
    /// включённый в веб-морде пошёл бы мимо родителя. Поднятого не нами не трогаем (Р5).
    pub(super) async fn follow_down(&mut self, p: &TunnelId, t: &Tunnel) {
        let Some((on, _)) = self.led(t).filter(|(_, on)| on == p) else { return };
        if t.enabled() || t.stale() || self.holds(p) || self.raised(t).await != Some(false) {
            return;
        }
        let sent = self.bind(&on, p).await;
        self.stepped(sent, t);
    }

    /// Привязка выключенного к нынешней записи родителя, одной командой. Не встала — строка в журнал, причины нет.
    async fn bind(&mut self, on: &Tunnel, p: &TunnelId) -> Sent {
        let Ok(via) = via_of(&self.w.store.get(), on) else { return Sent::default() };
        let r = native::bind(&self.w, &self.id, on, via.as_deref()).await;
        match r.result {
            Ok(()) => self.bound = via,
            Err(e) => crate::log::warn(format_args!("туннель {}: привязка к родителю {p}: {e}", self.id)),
        }
        r.sent
    }

    /// Записи родителя, через которого туннель идёт, на роутере нет — поднятый гасится, первой же командой;
    /// намерение прежнее, поднимет его `ParentUp`. Доказательство — только свежий список: не прочитан — туннель
    /// работает, а спросит снова повтор причины. Запись есть, а привязан не к ней (`bound`) — поднятый
    /// привязывается заново; не вышло — гасится, причина — отказ. `true` — погашен или не прочитано.
    ///
    /// Выключенного только что включили в веб-морде (хук `conf running`, проба впереди), а записи родителя нет:
    /// гасится сразу, намерение — «включён». Пробу здесь заменяет свежий список: запоздавший хук и отскок он
    /// покажет выключенными. Родитель есть — намерение решит проба, а привязан не к нему — привязывается сразу.
    /// Список не прочитан — всё решит проба.
    pub(super) async fn orphaned(&mut self, t: &Tunnel) -> bool {
        let (Some((on, p)), Some(l)) = (self.led(t).filter(|_| t.enabled() || self.window.raising()), t.link()) else { return false };
        let map = match self.w.ndms.ifaces().confirm_all().await {
            Ok(m) => m,
            Err(_) if !t.enabled() => return false,
            Err(e) => {
                crate::log::warn(format_args!("туннель {}: есть ли запись родителя {p}, не узнать: {e}", self.id));
                self.set_reason(Some(Reason::Ndms(e.to_string())));
                return true;
            }
        };
        let up = map.get(l.ndms()).is_some_and(|i| i.conf == "running") || self.awaits(true);
        let there = listed(&self.w.store.get(), &p, &map);
        if !there {
            self.bound = None;
        }
        if !t.enabled() {
            // Мимо `stepped`: своё окно отменило бы пробу.
            if there && up && !t.stale() && !self.holds(&p) {
                self.bind(&on, &p).await;
                self.prebound = self.holds(&p);
            }
            if there || !up {
                return false;
            }
            // Не записалось или намерение только что сменили: гасится всё равно, а решит событие о смене.
            self.enabled_outside(l.ndms()).await;
        }
        if !up {
            // Старт отвергнут или без ответа как раз потому, что родителя сносили: поднимет `ParentUp`.
            let start = matches!(self.mem.borrow().reason, Some(Reason::Rejected(_) | Reason::Ndms(_)));
            if !there && start && on.wan() == t.wan() {
                self.set_reason(Some(Reason::ParentGone));
            }
            return false;
        }
        if self.holds(&p) {
            return false;
        }
        let why = if there { self.rebind(&on, &p, &map).await } else { Some(Reason::ParentGone) };
        let Some(why) = why else { return false };
        let r = native::stop_now(&self.w, &self.id, &map).await;
        crate::log::warn(format_args!("туннель {}: к записи родителя {p} не привязан ({why}) — останавливаю: пошёл бы мимо него", self.id));
        self.w.speed.halt(&self.id);
        self.stepped(r.sent, t);
        // Не `step_failed`: `down`, чей ответ пропал, причину снял бы своим хуком, а без неё `ParentUp` — не повод.
        // Отвергнутый — причина с поводами `Ndms`: туннель поднят, и `Rejected` его так и оставил бы.
        self.set_reason(Some(match r.result {
            Ok(()) => why,
            Err(Reason::Rejected(m)) => Reason::Ndms(format!("интерфейс не остановился: {m}")),
            Err(r) => r,
        }));
        true
    }

    /// Хук о сносе записи `p` — и выключенному: включить его могут в веб-морде или уже включили. Ребёнку, который
    /// ждёт её правкой, а идёт другим путём, — ничего.
    pub(super) async fn parent_lost(&mut self, p: &TunnelId, t: &Tunnel) {
        if self.led(t).is_some_and(|(_, on)| on == *p) {
            self.bound = None;
            self.orphaned(t).await;
        }
    }

    /// Привязка к нынешней записи родителя `p`, на прежнем адресе. `Some` — не встала, и почему.
    async fn rebind(&mut self, on: &Tunnel, p: &TunnelId, map: &BTreeMap<String, Iface>) -> Option<Reason> {
        let ep = match self.known_endpoint(on).await {
            Some(ep) => ep,
            None => match peer::server(&self.w, on).await {
                Ok(ep) => ep,
                Err(r) => return Some(r),
            },
        };
        // Молчание или отказ прошлой попытки уходит с удачной; у `stale` это повод применить запись.
        let failed = matches!(self.mem.borrow().reason, Some(Reason::Ndms(_) | Reason::Rejected(_)));
        if failed && !on.stale() {
            self.set_reason(Some(Reason::ParentGone));
        }
        self.retarget(on, map, ep).await;
        (!self.holds(p)).then(|| self.mem.borrow().reason.clone().unwrap_or(Reason::ParentGone))
    }

    /// `ev` — хук «поднят» своего интерфейса.
    pub(super) fn rises(ev: &Event, t: &Tunnel) -> bool {
        matches!(ev, Event::Hook(h) if h.layer == "conf" && h.level == "running" && t.link().is_some_and(|l| l.ndms() == h.id))
    }

    /// После каждого события из счёта работы: туннель показан «родителя нет» или привязан не к нынешней его записи
    /// (снесли, завели под другим номером, а хук потерян), а поднят и идёт через него — что бы ни поставило причину и
    /// кто бы его ни включил, решает `orphaned`. Идёт другим путём, пока ждёт правка к родителю, — работает. NDMS
    /// промолчал — попытка уже была, следующая по его поводу или когда туннель включат (`risen`).
    pub(super) async fn keep_parent(&mut self, risen: bool) {
        let Some(t) = self.w.store.get().tunnels.get(&self.id).filter(|t| t.enabled()).cloned() else { return };
        let Some((on, p)) = self.led(&t) else { return };
        let gone = self.mem.borrow().reason == Some(Reason::ParentGone) && on.wan() == t.wan();
        let astray = !self.holds(&p) && (risen || !self.silent());
        if !gone && !astray {
            return;
        }
        let raised = self.raised(&t).await;
        // Поднят ли, не узнать: у `ParentGone` повода спросить снова нет, у молчания NDMS — есть.
        if gone && raised.is_none() {
            self.set_reason(Some(Reason::Ndms("список интерфейсов не прочитан".into())));
        }
        if raised == Some(true) {
            if gone {
                self.bound = None;
                // Окажется, что родитель есть, — отказ ждущей правки за ним вернулся бы причиной, и так на каждое событие.
                self.refusal.take_if(|r| *r == Reason::ParentGone);
            }
            self.orphaned(&t).await;
        }
    }

    /// Повод спросить о родителе, кроме его сноса и `keep_parent`: старт ядра, «Включить», повтор после
    /// молчания NDMS и включение выключенного в веб-морде.
    pub(super) fn asks_parent(&self, ev: &Event, t: &Tunnel) -> bool {
        let raised = !t.enabled() && self.window.raising() && Self::rises(ev, t);
        raised || self.silent_again(ev) || matches!(ev, Event::Boot | Event::Enable)
    }

    /// Правка ведёт к родителю, чьей записи на роутере нет: к чужому интерфейсу под его номером не привязываем.
    pub(super) async fn leads_nowhere(&self, t: &Tunnel) -> bool {
        let WanRef::Tunnel(p) = t.wan() else { return false };
        let map = self.labelled(t, self.w.ndms.ifaces().snapshot(Duration::MAX).await).await;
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
