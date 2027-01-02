//! Шаг по поводу: выбор между запуском, остановкой и уходом поднятого.

use super::*;
use super::retry::dns_retry;

impl Task {
    pub(super) async fn stop(&mut self, t: &Tunnel) -> Report<()> {
        self.w.speed.halt(&self.id);
        let r = match t.backend() {
            Backend::Kernel => kernel::stop(&self.w, &self.id).await,
            Backend::NativeWg => native::stop(&self.w, &self.id).await,
        };
        self.stepped(r.sent, t);
        r
    }

    /// Шаг по событию: только повод запускает `start`/`stop`; у поднятого включённого —
    /// WAN, родитель, приём, страж endpoint (`running`); остальное — наблюдение.
    pub(super) async fn step(&mut self, ev: &Event, t: &Tunnel) {
        self.routed = false;
        let reason = self.mem.borrow().reason.clone();
        let retry = reason.as_ref().is_some_and(|r| r.retry_on(ev, self.busy()));
        let kernel = t.backend() == Backend::Kernel;
        // nativewg: правка — раньше полного применения, иначе отказ оставил бы без прежнего (R092). Она
        // стоит в записи раньше своего `Edited`, и повод повтора применяет её, не дожидаясь его.
        let swapped = match self.swap(ev, t, retry || self.again(ev)).await {
            Some(false) => return,
            done => done.is_some(),
        };
        let now = if swapped { self.w.store.get().tunnels.get(&self.id).cloned() } else { None };
        let t = now.as_ref().unwrap_or(t);
        let reason = if swapped { self.mem.borrow().reason.clone() } else { reason };
        // Неприменённая правка (`stale`, переживает рестарт) и пир без сетей (`bare`): полное применение из
        // записи — по событию таблицы причин и по поводам шага (CARRY 11/12).
        let bare = self.bare(ev, t).await;
        let reapplied = (t.stale() || bare)
            && t.on_router().is_none()
            && (bare || swapped || retry || matches!(ev, Event::Enable | Event::Disable | Event::Boot | Event::Edited(_) | Event::KmodLoaded))
            && !self.external(t).await
            && self.reapplied(t).await;
        let mut done = false;
        // Правка (Р14) — по различиям с прежней записью, если NDMS её держит. После полного
        // применения у kernel различия ещё нужны: перезапуск (`interface`/`peer`), WAN.
        if let Event::Edited(old) = ev
            && !swapped
            && (!t.stale() || (reapplied && kernel))
        {
            match self.edit(old, t).await {
                Err(r) => {
                    self.set_stale(true).await;
                    return self.set_reason(Some(r));
                }
                Ok(d) => done = d,
            }
        }
        if kernel && t.restart_pending() && (retry || self.again(ev)) && self.catch_up(ev, t).await {
            return;
        }
        if done {
            return;
        }
        if !t.enabled() {
            // Поднятый не нами без `Disable` не трогается (Р5). Решение «гасить ли» — внутри
            // `stop` по свежему списку (rci B8): по карте с потерянным хуком нужный стоп
            // пропустился бы. Гасить нечего — команд нет, причина снимается.
            if matches!(ev, Event::Disable) || retry {
                let r = self.stop(t).await;
                match r.result {
                    // Запись чужая (переименована, Р24) — команд не было; выключенному
                    // туннелю это не ошибка: W, состояние `Stopped`.
                    Err(Reason::Foreign(n)) => {
                        crate::log::warn(format_args!("туннель {}: запись {n} не наша — остановка без команд", self.id));
                        self.set_reason(None);
                    }
                    // Отказ — причина; намерение не меняется (F1020).
                    res => {
                        // Устройства больше нет: следующий старт и так холодный.
                        if kernel && res.is_ok() && t.working_peer().is_some() {
                            self.save("ожидание правки не снято", |d, id| record::set_working(d, id, None)).await;
                        }
                        self.step_failed(res.err(), r.sent)
                    }
                }
            } else if matches!(ev, Event::Boot) {
                self.boot_external(t).await;
            }
            // Устройства нет — с прежней конфигурацией работать нечему: старт и так холодный.
            if kernel && t.working_peer().is_some() && self.dev(t) != DevKind::Amneziawg {
                self.save("ожидание правки не снято", |d, id| record::set_working(d, id, None)).await;
            }
            return;
        }
        let trigger = reapplied
            || swapped
            || match &reason {
                Some(_) => retry,
                // Правка одного имени, маршрута по умолчанию или проверки (у kernel — и WAN) лежащего не поднимает:
                // выключить его могли не мы, а хук ещё в пути (R074).
                None => match ev {
                    Event::Edited(old) => old.config() != t.config(),
                    _ => matches!(ev, Event::Enable | Event::Boot | Event::KmodLoaded),
                },
            };
        // События поднятого (задача 14): `RouteFreed` — обычному nativewg без своей строки (B54); хук — страж endpoint nativewg вне своего окна и пир за реле, которому
        // обещан повтор: второго хука о пропавшей связи не будет, а повторённому обещания уже нет.
        let watch = match ev {
            Event::ParentUp(_) => kernel,
            Event::Wan(_) => true,
            Event::RouteFreed => !t.needs_route(),
            Event::Hook(h) => !kernel && (!self.busy() || self.nudge) && t.link().is_some_and(|l| l.ndms() == h.id),
            _ => false,
        };
        if !trigger && !watch {
            return;
        }
        // Предпроверка — по карте хуков (B14: хуки не превращаются в списки; грязная карта —
        // один общий список). Свежая проверка записи — у бэкенда в точке записи (rci B8).
        // Своя запись карту не грязнит (П1): пока эхо нашей `up`/`down` не пришло, уровень в
        // карте прежний — тогда свежий список (быстрые «Стоп»→«Старт»). Карта уже в
        // направлении команды — прежним уровень быть не может: так `down` батча настроек
        // только что импортированной записи (в карте `disabled`, П5) эха не даёт и списка
        // не стоит.
        let mut map = self.w.ndms.ifaces().snapshot(Duration::MAX).await;
        if let Some(up) = self.window.unconfirmed_up()
            && map.as_ref().map_or(true, |m| t.link().and_then(|l| m.get(l.ndms())).map(|i| i.conf == "running") != Some(up))
        {
            map = self.w.ndms.ifaces().confirm_all().await;
        }
        let map = match self.labelled(t, map).await {
            Ok(m) => m,
            // Наблюдению поднятого карта не досталась — он работает как работал.
            Err(_) if !trigger && !matches!(ev, Event::ParentUp(_)) => return,
            Err(e) => return self.set_reason(Some(Reason::Ndms(e.to_string()))),
        };
        // Запись NDMS по `link` пропала, пока ядро не работало: как снос не нами (B21) —
        // `RemovedExternally`, пересоздания нет (финальное ревью). Решение — по свежему
        // списку, не по карте.
        if matches!(ev, Event::Boot)
            && let Some(l) = t.link()
            && !map.contains_key(l.ndms())
            && let Ok(None) = self.w.ndms.ifaces().confirm(l.ndms()).await
        {
            return self.forget(t, l.ndms()).await;
        }
        let dev = self.dev(t);
        let iface = t.link().and_then(|l| map.get(l.ndms()));
        let up = admin_up(t, iface, &dev);
        // Родитель лежал под работающим и поднялся: заново нужен только путь, на прежнем адресе и без DNS. Адреса
        // в памяти нет — старт ядра застал родителя лежащим: ребёнка принимает `start`.
        let rejoined = kernel && matches!(ev, Event::ParentUp(_)) && !self.routed && self.mem.borrow().endpoint.is_some();
        // Поднят и запись применена заново — приём (`syncconf`; причину снимет факт старта,
        // ревью I3); повтор причины — старт (ревью T6); иначе — события поднятого.
        if up && reapplied {
            return self.start(t, &map, dev, true, false, relay::moving(ev)).await;
        }
        if up && (rejoined || !(trigger && reason.is_some())) {
            return self.running(ev, t, &map).await;
        }
        if !trigger {
            return;
        }
        if matches!(ev, Event::Boot) && iface.is_some_and(|i| i.conf != "running") {
            crate::log::info(format_args!("туннель {}: намерение «включён», интерфейс выключен — поднимаю", self.id));
        }
        let cold = matches!(ev, Event::Enable | Event::Edited(_) | Event::KmodLoaded) || reapplied;
        self.start(t, &map, dev, up, cold, relay::moving(ev)).await;
    }

    /// Повод повторить ждущую правку — её собственный отказ, а не показанная причина: ту могла поставить
    /// неудача пути.
    fn again(&self, ev: &Event) -> bool {
        self.refusal.as_ref().map_or_else(|| dns_retry(ev, self.busy()), |r| r.retry_on(ev, self.busy()))
            || matches!(ev, Event::Boot | Event::KmodLoaded | Event::Enable)
    }

    /// Р5 на старте ядра: выключен по намерению, а интерфейс поднят — одна W, команд нет.
    async fn boot_external(&self, t: &Tunnel) {
        let Some(l) = t.link() else { return };
        let Ok(map) = self.w.ndms.ifaces().snapshot(Duration::MAX).await else { return };
        if map.get(l.ndms()).is_some_and(|i| i.conf == "running") {
            self.external_up(l.ndms());
        }
    }
}
