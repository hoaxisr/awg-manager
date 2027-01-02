//! Цикл событий задачи: очередь, сроки проб, разбор события по виду.

use super::*;

impl Task {
    pub(super) async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Event>) {
        // Правку застало новое ядро: что из неё роутер успел принять, неизвестно (R092). Повтор кончится
        // полным применением — нового сервера или возвращённого.
        if self.w.store.get().tunnels.get(&self.id).is_some_and(|t| t.on_router().is_some()) {
            self.set_stale(true).await;
        }
        let mut next = None;
        loop {
            // Наступившая проба — раньше очереди: поток событий не отодвигает её (ревью M5).
            let due = self.settle_at.filter(|(at, _)| *at <= Instant::now());
            if due.is_none() && next.is_none() {
                next = self.released();
            }
            let ev = match (due, next.take()) {
                (Some((_, g)), next_ev) => {
                    self.settle_at = None;
                    next = next_ev;
                    // Проба — тоже шаг: на её время задача не простаивает.
                    if self.load.enter() {
                        self.load.changed();
                    }
                    Event::Settle(g)
                }
                (None, Some(ev)) => ev,
                (None, None) => {
                    let settle = self.settle_at;
                    let due = async {
                        match settle {
                            Some((at, g)) => {
                                tokio::time::sleep_until(at).await;
                                g
                            }
                            None => std::future::pending().await,
                        }
                    };
                    let probe = prober::at(self.prober.as_ref().and_then(Prober::due));
                    tokio::select! {
                        biased;
                        ev = rx.recv() => match ev {
                            Some(ev) => ev,
                            None => return,
                        },
                        g = due => {
                            self.settle_at = None;
                            if self.load.enter() {
                                self.load.changed();
                            }
                            Event::Settle(g)
                        }
                        // Очередь пуста: итог пробы разбирается после всего, что случилось до него.
                        Some((g, o)) = self.probed.1.recv() => {
                            self.probe_done(g, o).await;
                            self.tell_error();
                            continue;
                        }
                        () = probe => {
                            self.probe();
                            continue;
                        }
                    }
                }
            };
            // Приём закрыт (`shutdown` бросил все отправители, B23): стоящее в очереди не
            // разбирается — `is_closed` верен и при непустом буфере (tokio: tx_count == 0).
            if rx.is_closed() {
                return;
            }
            // Р23: подряд стоящие в очереди `World` — одно.
            if matches!(ev, Event::World) {
                while let Ok(more) = rx.try_recv() {
                    if !matches!(more, Event::World) {
                        next = Some(more);
                        break;
                    }
                    // Слитое `World` разобрано вместе с этим (разбираемое ещё в счёте).
                    self.load.leave();
                }
            }
            let Some(t) = self.w.store.get().tunnels.get(&self.id).cloned() else { return };
            if self.waits_decision(&ev, &t) {
                self.held.push_back(ev);
                if self.load.leave() {
                    self.load.changed();
                }
                continue;
            }
            let counted = counted(&ev);
            let risen = Self::rises(&ev, &t);
            let flow = self.handle(ev, &t).await;
            if counted && flow.is_continue() {
                self.keep_parent(risen).await;
                if risen && t.backend() == Backend::NativeWg {
                    native::put_extra(&self.w, &self.id).await;
                }
            }
            self.route_freed(&t);
            let drained = counted && self.load.leave();
            if flow.is_break() {
                return;
            }
            self.tell_error();
            self.sync_check().await;
            self.sync_holds().await;
            // П2: очередь опустела — `busy` снят, состояние могло смениться. Кончившаяся
            // задача (снос) не шлёт: о ней скажет `tunnel.deleted`.
            if drained {
                self.load.changed();
            }
        }
    }

    async fn handle(&mut self, ev: Event, t: &Tunnel) -> ControlFlow<()> {
        let check_only = if let Event::Edited(old) = &ev { self.check_edited(old, t) } else { false };
        match ev {
            // Выключена сама проверка — `recovered`, с которым ушла бы причина лечения, не будет.
            Event::Edited(_) if check_only => {
                if !t.check().enabled {
                    self.undo_repair_reason();
                }
            }
            Event::CheckNow => match &self.prober {
                Some(p) if p.due().is_some() => self.probe(),
                None if t.check().enabled => self.note(Some(self.checker.skipped(crate::unix_now()))),
                _ => {}
            },
            Event::PathDead(by) => self.path_dead(&by).await,
            #[cfg(test)]
            Event::Probe(reply) => {
                let _ = reply.send(());
            }
            Event::Delete(reply) => {
                self.w.speed.halt(&self.id);
                let r = match t.backend() {
                    Backend::Kernel => kernel::remove(&self.w, &self.id).await,
                    Backend::NativeWg => native::remove(&self.w, &self.id).await,
                };
                // Отказ — отчёт в окно, как у любого шага (ревью T5).
                self.stepped(r.sent, t);
                let done = r.result.is_ok();
                let _ = reply.send(r.result);
                if done {
                    return ControlFlow::Break(());
                }
            }
            Event::Convert(reply) => {
                let r = self.convert(t).await;
                let done = r.is_ok();
                let _ = reply.send(r);
                if done
                    && let Some(t) = self.w.store.get().tunnels.get(&self.id).filter(|t| t.enabled()).cloned()
                {
                    self.step(&Event::Enable, &t).await;
                }
            }
            Event::Suspend(reply) => {
                // Ревью I2: повтор — только `KmodLoaded`/`Enable` (таблица); хуки собственной
                // остановки шага не дают.
                let r = self.stop(t).await.result;
                self.set_reason(Some(r.clone().err().unwrap_or_else(|| Reason::NoModule("модуль ядра перезагружается".into()))));
                let _ = reply.send(r);
            }
            // Выключили раньше, чем дошла очередь: поднятый не нами не роняем (Р5).
            Event::Restart if !t.enabled() => {}
            Event::Restart => {
                // Подняться не с чем — работающего не гасим.
                if let Err(r) = self.restartable(t).await {
                    self.set_reason(Some(r));
                    return ControlFlow::Continue(());
                }
                let r = self.stop(t).await;
                self.restarting |= r.sent.updown == Some(false);
                self.step_failed(r.result.err(), r.sent);
                if self.mem.borrow().reason.is_none() {
                    self.step(&Event::Enable, t).await;
                }
            }
            // Р13: запись nativewg — сразу при создании туннеля; kernel — при первом запуске.
            Event::Created if t.backend() == Backend::NativeWg => {
                let r = native::ensure_record(&self.w, &self.id, self.auto_wan().as_deref(), &mut self.applied).await;
                self.stepped(r.sent, t);
                self.set_reason(r.result.err());
            }
            Event::Created => {}
            Event::Settle(g) => self.settle(g, t).await,
            Event::ParentUp(p) | Event::Parent(p, true) if t.backend() == Backend::Kernel => drop(self.parent_up(p, t).await),
            Event::Parent(p, false) => self.parent_fell(p, t).await,
            Event::ParentLost(p) => self.parent_lost(&p, t).await,
            Event::Hook(h) if h.kind == HookKind::IfDestroyed && t.link().is_some_and(|l| l.ndms() == h.id) => {
                self.destroyed(t, &h.id).await;
            }
            ev => {
                if let Event::Hook(h) = &ev {
                    self.conf_hook(h, t);
                }
                if matches!(ev, Event::Hook(_) | Event::World) && self.undecided(t) {
                    // Есть ли у включённого запись родителя, скажет свежий список, а не проба (B18).
                    if Self::rises(&ev, t) {
                        self.orphaned(t).await;
                    }
                    return ControlFlow::Continue(());
                }
                if matches!(ev, Event::Boot) {
                    self.sweep(t).await;
                    match t.backend() {
                        Backend::Kernel => self.boot_fallen(t).await,
                        Backend::NativeWg => self.read_binding(t).await,
                    }
                }
                // NDMS промолчал — шаг по старой карте сменил бы `Ndms` причиной без повтора по хукам; привязка не
                // встала — «Включить» не пробует её второй раз. Правку не пропускаем.
                if self.asks_parent(&ev)
                    && self.orphaned(t).await
                    && (matches!(ev, Event::Boot | Event::World | Event::Hook(_)) || !(self.mem.borrow().reason == Some(Reason::ParentGone) || matches!(ev, Event::Edited(_))))
                {
                    return ControlFlow::Continue(());
                }
                // Попытка на хук — одна.
                if self.reread(&ev).await && matches!(ev, Event::World | Event::Hook(_)) {
                    return ControlFlow::Continue(());
                }
                // Подъём мог поставить и ждущую правку.
                let Some(t) = self.w.store.get().tunnels.get(&self.id).cloned() else { return ControlFlow::Break(()) };
                self.step(&ev, &t).await;
                if matches!(ev, Event::Boot) {
                    self.drop_line(&t).await;
                }
                if let Event::ParentUp(p) = &ev {
                    self.follow_down(p, &t).await;
                }
                // Ушёл от упавшего родителя — тот ему больше не путь.
                if let Some(t) = self.w.store.get().tunnels.get(&self.id) {
                    self.fallen.retain(|p| record::goes_via(t, p));
                }
            }
        }
        ControlFlow::Continue(())
    }
}
