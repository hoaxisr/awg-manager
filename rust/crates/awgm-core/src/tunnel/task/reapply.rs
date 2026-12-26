//! Полное применение записи: неприменённая правка (`stale`) и пир nativewg, оставшийся в устройстве без
//! сетей между двумя запросами постановки (R062). Здесь же — правка nativewg: что уже применено целиком,
//! по различиям второй раз не применяется.

use super::*;

impl Task {
    /// Поднят ли пир без сетей: ядро упало между запросами постановки, а у поднятой записи сетей не
    /// досылает никто — ни старт, ни перенацеливание. Смотрят старт ядра и «Включить». Пира на
    /// старте ядра ещё не видно (устройства нет или роутер его туда не занёс) — смотрит каждый хук своего
    /// интерфейса, пока пир не появится или намерение не сменится; и в своём окне тоже: команду мог послать
    /// сам старт ядра. Признак — до применения: его отказ оставит повтор.
    pub(super) async fn bare(&mut self, ev: &Event, t: &Tunnel) -> bool {
        let boot = matches!(ev, Event::Boot) || (matches!(ev, Event::Hook(_)) && self.unseen == Some(t.intent_rev()));
        if t.backend() == Backend::Kernel || !t.enabled() || t.stale() || !(boot || matches!(ev, Event::Enable)) {
            return false;
        }
        let peer = self.live_peer(t).await;
        if boot {
            // Лежащую поднимет старт, он сети ставит сам.
            let wait = peer.is_none() && self.conf_up(t).await == Some(true);
            self.unseen = wait.then(|| t.intent_rev());
        }
        let bare = peer.is_some_and(|p| p.allowed_ips.is_empty());
        if bare {
            crate::log::warn(format_args!("туннель {}: пир без сетей — применяю запись заново", self.id));
            self.set_stale(true).await;
        }
        bare
    }

    /// Применить запись целиком. Это попытка: отказ — причина и W, шаг он не держит.
    pub(super) async fn reapplied(&mut self, t: &Tunnel) -> bool {
        match self.reapply(t).await {
            Ok(()) => true,
            Err(r) => {
                crate::log::warn(format_args!("туннель {}: запись не применена заново: {r}", self.id));
                self.set_reason(Some(r));
                false
            }
        }
    }

    /// Приём включённого не нами. Старт поднятой только перенацелит (kernel — примет устройство), поэтому
    /// неприменённое — сначала. Его отказ приёма не держит, но и после удачного виден: запись ещё `stale`.
    pub(super) async fn adopt_external(&mut self, mut t: Tunnel, map: &BTreeMap<String, Iface>) {
        let mut refused = None;
        if t.stale() || self.bare(&Event::Enable, &t).await {
            if !self.reapplied(&t).await {
                refused = self.mem.borrow().reason.clone();
            }
            // Пока применяли, запись могли сменить: старт — по нынешней.
            let Some(now) = self.w.store.get().tunnels.get(&self.id).cloned() else { return };
            t = now;
        }
        let dev = self.dev(&t);
        let up = admin_up(&t, t.link().and_then(|l| map.get(l.ndms())), &dev);
        self.start(&t, map, dev, up, false, false).await;
        if refused.is_some() && self.mem.borrow().reason.is_none() {
            self.set_reason(refused);
        }
    }

    /// Правка записи NDMS — она и есть конфигурация nativewg, правится и у выключенного. `confirm` →
    /// `prove` — внутри `apply_edit`, до первой команды (ревью I4).
    /// Различия — с применённой записью, а не с прежней из события: пока `Edited` стояло в очереди, эту
    /// правку могло поставить полное применение или соседнее `Edited` — `peer no` снятому ключу дал бы отказ.
    pub(super) async fn native_edit(&mut self, old: &Tunnel, t: &Tunnel) -> Result<(), Reason> {
        let applied = self.applied.take();
        let old = applied.as_ref().unwrap_or(old);
        let r = native::apply_edit(&self.w, &self.id, old, t, self.known_endpoint(t).await).await;
        self.stepped(r.sent, t);
        match r.result {
            // Новый адрес — в память: прежний сравнивал бы перерезолв не с тем (minor).
            Ok(Some(ep)) => self.change_mem(|m| m.endpoint.replace(ep) != Some(ep)),
            // Новый пир мог встать: адрес прежнего сервера повтор поставил бы ему.
            Err(_) if t.peer().endpoint != old.peer().endpoint => self.change_mem(|m| m.endpoint.take().is_some()),
            _ => {}
        }
        if r.result.is_ok() {
            if t.wan() != old.wan() && self.conf_up(t).await == Some(true) {
                self.rebound(t);
            }
            self.applied = Some(t.clone());
        }
        r.result.map(drop)
    }

    /// Полное применение записи (`stale`): всё из `t`, без прежней записи. Применено —
    /// `stale` снят.
    async fn reapply(&mut self, t: &Tunnel) -> Result<(), Reason> {
        let r = match t.backend() {
            // kernel: в NDMS только описание и маршрут по умолчанию; конфигурацию устройства
            // у поднятого применит приём (`syncconf`) шага, у лежащего — старт.
            Backend::Kernel => match t.link() {
                None => Ok(()),
                Some(l) => match self.kernel_own(t, l).await {
                    Ok((own, up)) => self.kernel_record(t, &own, up, true, true).await,
                    Err(e) => Err(e),
                },
            },
            Backend::NativeWg => {
                let r = native::reapply(&self.w, &self.id, t, self.known_endpoint(t).await).await;
                self.stepped(r.sent, t);
                self.applied = r.result.is_ok().then(|| t.clone());
                r.result
            }
        };
        if r.is_ok() {
            self.set_stale(false).await;
        }
        r
    }
}
