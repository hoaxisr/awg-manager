//! Перевод с модуля ядра на средства Keenetic (B52): новый интерфейс заводится рядом с прежним, встаёт на его место
//! в политиках доступа и получает такие же маршруты и серверы DNS, прежний гаснет, запись меняется, прежний сносится. До
//! записи в `core.json` любой отказ возвращает всё как было; после — остаток прежнего доберёт старт ядра (`Event::Boot`).

use super::*;

impl Task {
    /// Удача — задача начинает заново, будто прочла такой туннель при старте ядра; поднимает его вызывающий. Очередь
    /// событий прежняя: правка и «Удалить», пришедшие по ходу, разбираются уже над новым.
    pub(super) async fn convert(&mut self, t: &Tunnel) -> Result<(), TunnelError> {
        let snap = self.w.store.get();
        let next = record::converted(&snap.tunnels, &self.id, self.w.release.as_ref()).map_err(TunnelError::Record)?;
        let mut stopped = false;
        if let Err(e) = self.replace(t, &next, &mut stopped).await {
            crate::log::warn(format_args!("туннель {}: не переведён на средства Keenetic: {e}", self.id));
            if stopped && t.enabled() {
                self.restarting = true;
                self.step(&Event::Enable, t).await;
            }
            return Err(e);
        }
        let (mem, load) = (self.mem.clone(), self.load.clone());
        mem.send_replace(Mem::default());
        *self = Task::new(self.id.clone(), self.w.clone(), self.wan.clone(), self.notify.clone(), mem, load);
        self.applied = Some(next);
        // Хук о падении прежнего к детям мог не дойти: запись держит уже другой интерфейс.
        let _ = self.notify.send(Notice::Fell(self.id.clone()));
        crate::log::info(format_args!("туннель {}: переведён на средства Keenetic", self.id));
        Ok(())
    }

    /// `stopped` — прежний гасили: при отказе его поднимать.
    async fn replace(&mut self, t: &Tunnel, next: &Tunnel, stopped: &mut bool) -> Result<(), TunnelError> {
        let (w, id) = (self.w.clone(), self.id.clone());
        let old = self.old_record(t).await.map_err(TunnelError::Failed)?;
        // Во флеш не должна попасть ни одна середина.
        let _hold = w.ndms.saver().hold_for_edit().await;
        // Место в политике считается по соседям, и пока в ней оба, считать его другим туннелям нельзя.
        let _turn = w.policy_lock.lock().await;
        let mut op = kernel::Op::new(&w, &id);
        let (l, new) = native::import_record(&mut op, next, None, self.auto_wan().as_deref()).await.map_err(TunnelError::Failed)?;
        let r = async {
            if let Some(old) = &old {
                self.permit_like(old.id(), &new).await.map_err(TunnelError::Failed)?;
                carry::carry(&mut op, t, old.id(), &new).await.map_err(TunnelError::Failed)?;
                *stopped = true;
                self.stop_old(t).await.map_err(TunnelError::Failed)?;
            }
            let (id, put, release) = (self.id.clone(), next.config(), w.release.clone());
            w.store.update(move |d| record::convert(d, &id, l, put, release.as_ref())).await?;
            Ok(())
        }
        .await;
        if r.is_err() {
            native::discard(&op, new.id()).await;
            return r;
        }
        if let Some(old) = old
            && let Err(e) = self.drop_old(old.id()).await
        {
            crate::log::warn(format_args!("туннель {}: прежний интерфейс {} не снесён, это сделает старт ядра: {e}", self.id, old.id()));
        }
        // Старт смотрит по карте, не занят ли адрес, а хуки о прежнем интерфейсе ещё в пути.
        if let Err(e) = w.ndms.ifaces().confirm_all().await {
            crate::log::warn(format_args!("туннель {}: список интерфейсов после перевода не прочитан: {e}", self.id));
        }
        Ok(())
    }

    /// Прежний интерфейс, доказанно наш и с меткой: по ней его узнает старт ядра, если перевод прервётся. `None` — на
    /// роутере его нет; своё вне него снято. Остатки прошлого перевода снимаются здесь же.
    async fn old_record(&self, t: &Tunnel) -> Result<Option<own::OwnedIface>, Reason> {
        let map = self.w.ndms.ifaces().confirm_all().await.map_err(|e| Reason::Ndms(e.to_string()))?;
        let Some((l, i)) = t.link().and_then(|l| Some((l, map.get(l.ndms())?.clone()))) else {
            kernel::remove(&self.w, &self.id).await.result?;
            return Ok(None);
        };
        let own = own::prove(i, &self.id, Claim::Link { link: l, amneziawg: self.dev(t) == DevKind::Amneziawg })?;
        let mut op = kernel::Op::new(&self.w, &self.id);
        kernel::remove_strays(&mut op, &map).await?;
        if link::owner(&own.iface().description).is_none() {
            op.write(&own.set_description(&link::description(t.name(), &self.id)), tolerate_none).await?;
        }
        Ok(Some(own))
    }

    /// Новый — на место прежнего во всех политиках, где тот разрешён: и в заведённых не веб-интерфейсом.
    async fn permit_like(&self, old: &str, new: &own::OwnedIface) -> Result<(), Reason> {
        let list = self.w.ndms.policies().await.map_err(|e| Reason::Ndms(e.to_string()))?;
        let op = kernel::Op::new(&self.w, &self.id);
        for p in list.iter().filter(|p| p.allows(old)) {
            let order = p.permits.iter().take_while(|i| *i != old).count();
            op.write(&new.policy_permit(&p.name, order), tolerate_none).await?;
        }
        Ok(())
    }

    /// Устройства нет (модуль не загружен, прошивку сменили) — гасить нечего, а `down` роутер отверг бы (стенд
    /// 5.02.C.2): снимается один маршрут до сервера.
    async fn stop_old(&mut self, t: &Tunnel) -> Result<(), Reason> {
        if self.dev(t) == DevKind::Absent {
            return kernel::release_route(&kernel::Op::new(&self.w, &self.id)).await;
        }
        self.stop(t).await.result
    }

    async fn drop_old(&self, name: &str) -> Result<(), Reason> {
        match kernel::confirm(&self.w, name).await? {
            Some(i) => kernel::remove_stray(&mut kernel::Op::new(&self.w, &self.id), i).await,
            None => Ok(()),
        }
    }

    /// Старт ядра: интерфейсы с меткой туннеля, кроме его собственного, — остаток прерванного перевода.
    pub(super) async fn sweep(&self, t: &Tunnel) {
        if t.link().is_none() || t.creating().is_some() {
            return;
        }
        let Ok(map) = self.w.ndms.ifaces().snapshot(Duration::MAX).await else { return };
        if let Err(e) = kernel::remove_strays(&mut kernel::Op::new(&self.w, &self.id), &map).await {
            crate::log::warn(format_args!("туннель {}: остаток перевода на средства Keenetic не снесён: {e}", self.id));
        }
    }
}
