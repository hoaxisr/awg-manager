//! Туннель kernel через родителя (B18): маршрут ребёнка живёт на устройстве родителя, и ставим его мы. Поднят ли
//! родитель, решает `target`. nativewg ведёт прошивка сама — `orphan`.

use super::*;

impl Task {
    /// Родитель поднялся: сообщила его задача или хук. Верят карте: задача кончает шаг и между хуками своего же
    /// перезапуска. Нет его там — путь поставит хук подъёма; есть — ставит то, что пришло первым. Ничего не
    /// шлётся, если он не падал, а ребёнок его не ждал; повод — и неудача пути, но не отказ ждущей правки: у
    /// того поводы свои. Прежнему родителю ждущей правки — `rejoin`. NDMS промолчал, всё равно где, — падение
    /// помнится, повторит `reread`. `true` — попытка была.
    pub(super) async fn parent_up(&mut self, p: TunnelId, t: &Tunnel) -> bool {
        let own = *t.wan() == WanRef::Tunnel(p.clone());
        let down = Some(Reason::ParentDown);
        let reason = self.mem.borrow().reason.clone();
        let failed = reason.is_some() && reason != self.refusal;
        if !(own && (reason == down || failed)) && !self.fallen.contains(&p) {
            return false;
        }
        let map = match self.w.ndms.ifaces().snapshot(Duration::MAX).await {
            Ok(m) => m,
            Err(e) => {
                self.fallen.insert(p);
                if t.enabled() {
                    self.set_reason(Some(Reason::Ndms(e.to_string())));
                }
                return true;
            }
        };
        // Не поднят: и падение, и ожидание остаются, повод повторить — следующий хук.
        let Some(dev) = self.parent_dev(&p, &map) else { return false };
        // Карта вернулась: причина — снова та, что была до молчания. Ушедшему от `p` ждать нечего, его новый путь
        // свободен — повторит шаг: причина прежняя.
        if matches!(reason, Some(Reason::Ndms(_))) {
            let waits = if own { down } else { self.target(t, &map).err() };
            if let Some(r) = self.refusal.clone().filter(|_| t.working_peer().is_some()).or(waits) {
                self.set_reason(Some(r));
            }
        }
        if !own {
            self.rejoin(&p, &dev, t).await;
            return true;
        }
        self.fallen.remove(&p);
        self.step(&Event::ParentUp(p.clone()), t).await;
        if self.silent() {
            self.fallen.insert(p);
        }
        true
    }

    /// Показано молчание NDMS.
    pub(super) fn silent(&self) -> bool {
        matches!(self.mem.borrow().reason, Some(Reason::Ndms(_)))
    }

    /// Показано молчание NDMS, и `ev` — повод его повторить.
    pub(super) fn silent_again(&self, ev: &Event) -> bool {
        matches!(&self.mem.borrow().reason, Some(r @ Reason::Ndms(_)) if r.retry_on(ev, self.busy()))
    }

    /// Повод повторить `Ndms`: подъёмы, на которых NDMS промолчал, — раньше обычного шага: он путь через прежнего
    /// родителя и при ждущей правке не ставит. Запись — каждый раз свежая: подъём мог применить правку.
    /// `true` — попытка была, и он молчит по-прежнему.
    pub(super) async fn reread(&mut self, ev: &Event) -> bool {
        let mut tried = false;
        for p in if self.silent_again(ev) { self.fallen.clone() } else { BTreeSet::new() } {
            let Some(t) = self.w.store.get().tunnels.get(&self.id).filter(|t| t.enabled()).cloned() else { return false };
            tried |= self.parent_up(p, &t).await;
        }
        tried && self.silent()
    }

    /// Старт ядра: хука о падении лежащего родителя уже не будет.
    pub(super) async fn boot_fallen(&mut self, t: &Tunnel) {
        let Ok(map) = self.w.ndms.ifaces().snapshot(Duration::MAX).await else { return };
        let snap = self.w.store.get();
        let lies = |p: &TunnelId| record::goes_via(t, p) && self.parent_dev(p, &map).is_none();
        let fallen: Vec<TunnelId> = snap.tunnels.iter().map(|(p, _)| p).filter(|p| lies(p)).cloned().collect();
        self.fallen.extend(fallen);
    }

    /// Путь поднятого — снова через прежнего родителя `p` (устройство `dev`): правка ждёт нового, а роутер ведёт
    /// туннель через `p`. Правка и её причина не трогаются, отказ — в журнал. Что на роутере, неизвестно
    /// (`stale`) — ничего.
    async fn rejoin(&mut self, p: &TunnelId, dev: &str, t: &Tunnel) {
        if !record::goes_via(t, p) || t.stale() || self.conf_up(t).await != Some(true) {
            return;
        }
        let r = match self.endpoint(t).await {
            Err(e) => Err(Reason::Dns(e)),
            Ok(ep) => kernel::retarget(&self.w, &self.id, ep, None, Some(ParentDev { id: p, dev })).await.result,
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
        let free = self.mem.borrow().reason.is_none();
        if !free || !t.enabled() || *t.wan() != WanRef::Tunnel(p) {
            return;
        }
        if self.window.unconfirmed_up() == Some(true) || self.conf_up(t).await == Some(true) {
            self.set_reason(Some(Reason::ParentDown));
        }
    }
}
