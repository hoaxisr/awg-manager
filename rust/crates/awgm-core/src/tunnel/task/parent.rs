//! Туннель через родителя (B18): хуки родителя — у обоих бэкендов; у nativewg (Р26) — ещё ожидание и привязка
//! пира. Поднят ли родитель, решает `target`.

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
        let refused = self.refusal == down && t.working_peer().is_some();
        let failed = reason.is_some() && reason != self.refusal;
        if !(own && (reason == down || refused || failed)) && !self.fallen.contains(&p) {
            return false;
        }
        let map = match self.w.ndms.ifaces().snapshot(Duration::MAX).await {
            Ok(m) => m,
            Err(e) => {
                self.fallen.insert(p);
                if t.enabled() {
                    self.set_reason(Some(Reason::Ndms(e.to_string())));
                } else {
                    self.unbound(t, Reason::Ndms(e.to_string())).await;
                }
                return true;
            }
        };
        // Не поднят: и падение, и ожидание остаются, повод повторить — следующий хук.
        let Some(dev) = self.parent_dev(&p, &map) else { return false };
        // Карта вернулась: причина — снова та, что была до молчания.
        if matches!(reason, Some(Reason::Ndms(_))) {
            self.set_reason(self.refusal.clone().filter(|_| t.working_peer().is_some()).or(down));
        }
        if !t.enabled() {
            self.rebind(&p, t).await;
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

    /// Выключенный nativewg под поднявшимся `p`: запись родителя могла смениться, а включить ребёнка могут и без
    /// нашего старта. Привязывается тот пир, что в записи есть, — правка может ждать.
    async fn rebind(&mut self, p: &TunnelId, t: &Tunnel) {
        let on = t.on_router();
        let held = on.as_ref().unwrap_or(t);
        if t.backend() != Backend::NativeWg || *held.wan() != WanRef::Tunnel(p.clone()) {
            return;
        }
        let r = native::rebind(&self.w, &self.id, held).await;
        self.stepped(r.sent, t);
        match r.result {
            Ok(()) => drop(self.fallen.remove(p)),
            Err(e) => self.unbound(t, e).await,
        }
    }

    /// Привязка лежащей записи не поставлена: её повторит полное применение, по таблице причин.
    async fn unbound(&mut self, t: &Tunnel, e: Reason) {
        if t.backend() == Backend::NativeWg {
            self.set_stale(true).await;
            self.set_reason(Some(e));
        }
    }

    /// Показано молчание NDMS.
    fn silent(&self) -> bool {
        matches!(self.mem.borrow().reason, Some(Reason::Ndms(_)))
    }

    /// Повод повторить `Ndms`: подъёмы, на которых NDMS промолчал, — раньше обычного шага: он путь через прежнего
    /// родителя и при ждущей правке не ставит. Запись — каждый раз свежая: подъём мог применить правку.
    /// `true` — попытка была, и он молчит по-прежнему.
    pub(super) async fn reread(&mut self, ev: &Event) -> bool {
        let mut tried = false;
        let again = matches!(&self.mem.borrow().reason, Some(r @ Reason::Ndms(_)) if r.retry_on(ev, self.busy()));
        for p in if again { self.fallen.clone() } else { BTreeSet::new() } {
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
    /// туннель через `p`. Правка и её причина не трогаются, отказ — в журнал, кроме молчания NDMS. Что на роутере, неизвестно
    /// (`stale`) — ничего.
    async fn rejoin(&mut self, p: &TunnelId, dev: &str, t: &Tunnel) {
        if !record::goes_via(t, p) || t.stale() || self.conf_up(t).await != Some(true) {
            return;
        }
        let on = t.on_router();
        let t = on.as_ref().unwrap_or(t);
        let r = match self.endpoint(t).await {
            Err(e) => Err(Reason::Dns(e)),
            Ok(ep) if t.backend() == Backend::Kernel => kernel::retarget(&self.w, &self.id, ep, None, Some(ParentDev { id: p, dev })).await.result,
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
            // Повторит `reread`, он же вернёт причину правки.
            Err(e @ Reason::Ndms(_)) => self.set_reason(Some(e)),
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
        t.backend() == Backend::NativeWg && matches!(self.target(t, map), Err(Reason::ParentDown))
    }

    /// Правка уводит поднятый туннель к лежащему родителю: как и у kernel, до его подъёма
    /// туннель работает прежним путём.
    pub(super) async fn parent_first(&self, from: &Tunnel, t: &Tunnel) -> bool {
        if t.wan() == from.wan() || self.raised(t).await != Some(true) {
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
    ) -> Result<(Option<String>, Option<String>), Reason> {
        let wan = match self.target(t, map) {
            Ok(tg) => tg.wan_id,
            Err(Reason::ParentDown) => return Err(Reason::ParentDown),
            Err(_) => self.mem.borrow().active_wan.clone(),
        };
        Ok((via_of(&self.w.store.get(), t)?, wan))
    }
}
