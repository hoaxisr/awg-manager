//! Применение правки записи: nativewg и kernel, догон неприменённой (`stale`).

use super::*;

impl Task {
    /// Маршрут до `ip` по пути `tg` никто другой не держит. У nativewg без реле маршрута нет.
    pub(super) fn path_free(&self, t: &Tunnel, tg: &Target, ip: IpAddr) -> Result<(), Reason> {
        match t.backend() {
            Backend::NativeWg if t.relay_port().is_none() => Ok(()),
            _ => kernel::path_free(&self.w, &self.id, ip, tg.wan(), tg.parent()),
        }
    }

    /// «Перезапустить»: после остановки есть с чем подняться. DNS отказом не служит: он бывает и за самим
    /// туннелем, а перезапуском чинят как раз его.
    pub(super) async fn restartable(&self, t: &Tunnel) -> Result<(), Reason> {
        let map = self.w.ndms.ifaces().snapshot(Duration::MAX).await.map_err(|e| Reason::Ndms(e.to_string()))?;
        let tg = self.ready(t, &map)?;
        let ip = match t.relay_port() {
            Some(_) => native::server_ip(&self.w, t, self.known_server(t)).await,
            None => peer::server(&self.w, t).await.map(|ep| ep.ip()),
        };
        match ip {
            Ok(ip) => self.path_free(t, &tg, ip),
            Err(Reason::Dns(_)) => Ok(()),
            Err(r) => Err(r),
        }
    }

    /// Правка (Р14). `Ok(true)` — шаг сделан здесь; `Ok(false)` — дальше обычный шаг.
    pub(super) async fn edit(&mut self, old: &Tunnel, t: &Tunnel) -> Result<bool, Reason> {
        match t.backend() {
            Backend::Kernel => self.kernel_edit(old, t).await,
            // Запись NDMS и есть конфигурация nativewg — правится и у выключенного.
            // `confirm` → `prove` — внутри `apply_edit`, до первой команды (ревью I4).
            Backend::NativeWg => self.native_edit(old, t).await.map(|()| false),
        }
    }

    /// Смена WAN у поднятого nativewg применена: в память — новый, иначе состояние показывало бы
    /// прежний, а в авто-режиме первое событие WAN дало бы лишнее перенацеливание (I4). `Auto` — WAN
    /// привязки, у реле — выбор модели, как у старта; поднятых нет — прежний, как у `retarget`: `Wan(Up)` его заменит. Через
    /// родителя — никакого.
    pub(super) fn rebound(&mut self, t: &Tunnel) {
        let wan = match t.wan() {
            WanRef::Tunnel(_) => None,
            WanRef::Iface(w) => Some(w.clone()),
            WanRef::Auto if self.bound.is_some() => self.bound.clone(),
            auto => match self.wan.lock().unwrap_or_else(PoisonError::into_inner).pick(auto) {
                Ok(w) => Some(w),
                Err(_) => return,
            },
        };
        self.change_mem(|m| std::mem::replace(&mut m.active_wan, wan.clone()) != wan);
    }

    /// Запись по `link`, доказанно наша, и поднят ли интерфейс. Ревью I4: до любой
    /// команды; обращение к отсутствующей создало бы её (rci B8).
    pub(super) async fn proved(&self, t: &Tunnel, l: &link::Link) -> Result<(own::OwnedIface, bool), Reason> {
        let iface = kernel::confirm(&self.w, l.ndms()).await?.ok_or(Reason::RemovedExternally)?;
        let dev = self.dev(t);
        let up = admin_up(t, Some(&iface), &dev);
        let own = own::prove(iface, &self.id, Claim::Link { link: l, amneziawg: dev == DevKind::Amneziawg })?;
        Ok((own, up))
    }

    /// Описание и маршрут по умолчанию записи kernel. Маршрут (ревью I2, Р16): снятие —
    /// всегда (снятие отсутствующего тихо, стенд); постановка — только у поднятого
    /// включённого с маршрутом до endpoint, иначе её сделает шаг 11 старта.
    pub(super) async fn kernel_record(&mut self, t: &Tunnel, own: &own::OwnedIface, up: bool, name: bool, dr: bool) -> Result<(), Reason> {
        let set = t.default_route() && t.enabled() && up && t.endpoint_route().is_some();
        let dr = dr && (set || !t.default_route());
        let op = kernel::Op::new(&self.w, &self.id);
        let r = async {
            if name {
                op.write(&own.set_description(&link::description(t.name(), &self.id)), tolerate_none).await?;
            }
            if dr {
                let no = !t.default_route();
                op.write(&own.default_route(no), tolerate_none).await?;
                if kernel::has_v6(t) {
                    op.write(&own.default_route6(no), tolerate_none).await?;
                }
            }
            Ok(())
        }
        .await;
        let r = op.report(r);
        self.stepped(r.sent, t);
        r.result
    }

    /// kernel: имя — описание; `default_route` — снять/поставить (`kernel_record`); `wan` у
    /// поднятого — перенацеливание, сразу и на прежнем адресе: DNS для этого не нужен.
    /// `interface`/`peer` — `kernel_catch_up`.
    async fn kernel_edit(&mut self, old: &Tunnel, t: &Tunnel) -> Result<bool, Reason> {
        let name = t.name() != old.name();
        // Постановку у выключенного делает старт (Р16): запись для неё не нужна.
        let dr = t.default_route() != old.default_route() && (t.enabled() || !t.default_route());
        let wan = t.wan() != old.wan();
        let Some(l) = t.link() else { return Ok(false) };
        // Выключен в веб-морде: устройство и маршрут живы, и включение там же пошло бы прежним путём, пока
        // его не примет задача. Своё снимается, как «Стоп»; повтор отказа — таблица причин.
        let off = wan && !t.enabled() && self.dev(t) == DevKind::Amneziawg;
        if !(name || dr || off || (t.enabled() && wan)) {
            return Ok(false);
        }
        let (own, up) = self.proved(t, l).await?;
        self.kernel_record(t, &own, up, name, dr).await?;
        // Поднятого не нами не трогаем (Р5).
        if off && !up {
            self.stop(t).await.result?;
        }
        if t.enabled() && wan && up {
            let ep = self.endpoint(t).await.map_err(Reason::Dns)?;
            let map = self.w.ndms.ifaces().snapshot(Duration::MAX).await.map_err(|e| Reason::Ndms(e.to_string()))?;
            // Отказ перенацеливания ставит причину пути сам и правку неприменённой не делает:
            // запись NDMS правка не трогает, путь повторит таблица причин (`start(Adopt)`).
            self.retarget(t, &map, ep).await;
            return Ok(true);
        }
        Ok(false)
    }

    /// Адрес сервера ждущей правки. DNS молчит, а имя — то же, с которым устройство работает, —
    /// его нынешний адрес (порт — из записи).
    async fn pending_endpoint(&self, t: &Tunnel) -> Result<SocketAddr, Reason> {
        let new = &t.peer().endpoint;
        let e = match route::resolve_endpoint(&*self.w.dns, new).await {
            Ok(ep) => return Ok(ep),
            Err(e) => e,
        };
        let was = t.working_peer().and_then(|p| p.endpoint.rsplit_once(':'));
        if let (Some((host, port)), Some((was, _))) = (new.rsplit_once(':'), was)
            && host == was
            && let Ok(port) = port.parse()
            && let Some(ep) = self.working_endpoint(t).await
        {
            crate::log::warn(format_args!("туннель {}: DNS при правке: {e}; адрес прежний", self.id));
            return Ok(SocketAddr::new(ep.ip(), port));
        }
        Err(Reason::Dns(e))
    }

    /// Стоп и холодный старт kernel; `ep` есть у работающего. Отказ старта — причина, как у любого старта; `Err` —
    /// работающему не готов новый путь, адрес или маршрут (он остаётся на прежнем) или не прошла остановка.
    async fn kernel_restart(&mut self, t: &Tunnel, ep: Option<SocketAddr>) -> Result<(), Reason> {
        if let Some(ep) = ep {
            let map = self.w.ndms.ifaces().snapshot(Duration::MAX).await.map_err(|e| Reason::Ndms(e.to_string()))?;
            let tg = self.ready(t, &map)?;
            self.path_free(t, &tg, ep.ip())?;
        }
        let r = self.stop(t).await;
        // Отвергнутый `down` не применился: интерфейс выключит уже не он.
        self.restarting |= r.sent.updown == Some(false);
        r.result?;
        let map = self.w.ndms.ifaces().snapshot(Duration::MAX).await.map_err(|e| Reason::Ndms(e.to_string()))?;
        // Адрес работавшего уже проверен, а путь за время остановки мог пропасть.
        let tg = if ep.is_some() { self.target(t, &map) } else { self.ready(t, &map) };
        let tg = match tg {
            Ok(tg) => tg,
            Err(r) => {
                self.set_reason(Some(r));
                return Ok(());
            }
        };
        let ep = ep.map(|ep| (t.peer().endpoint.as_str(), ep));
        let report = kernel::start(&self.w, &self.id, tg.wan(), tg.parent(), ep, StartMode::Cold).await;
        self.started(t, report, tg.wan_id).await;
        Ok(())
    }

    /// Ждущая правка (`restart_pending`) — единственное место, где запись `interface`/`peer`
    /// сводится с живым устройством: стоп и холодный старт. Адрес сервера — до остановки, как у
    /// nativewg (B13): нет его — туннель работает на прежнем. `Ok(false)` — устройства нет:
    /// обычный шаг.
    async fn kernel_catch_up(&mut self, ev: &Event, t: &Tunnel) -> Result<bool, Reason> {
        let Some(l) = t.link() else { return Ok(false) };
        let asked = matches!(ev, Event::Enable | Event::Boot | Event::Edited(_) | Event::KmodLoaded);
        let up = match self.proved(t, l).await {
            Ok((_, up)) => up,
            Err(Reason::RemovedExternally) => return Ok(false),
            Err(r) => {
                // Работающему включать нечего: выключат его позже — это не мы (Р25). Хук нашего `down`
                // ещё в пути — карта от него отстаёт.
                let map = self.w.ndms.ifaces().current().await.unwrap_or_default();
                let down = self.window.unconfirmed_up() == Some(false) || map.get(l.ndms()).is_none_or(|i| i.conf != "running");
                self.restarting |= asked && down;
                return Err(r);
            }
        };
        if !up {
            if self.dev(t) != DevKind::Amneziawg {
                return Ok(false);
            }
            // Устройство живо, а интерфейс выключен, и остановка не наша — выключили из
            // веб-морды: это сильнее правки (Р25), намерение решит проба. Включает только
            // действие пользователя или старт ядра.
            if self.restarting || asked {
                self.restarting = true;
                self.kernel_restart(t, None).await?;
            }
            return Ok(true);
        }
        let ep = self.pending_endpoint(t).await?;
        // Пока шёл резолв, запись могли сменить, а интерфейс выключить: решит событие об этом,
        // оно в очереди.
        let same = |n: &Tunnel| n.enabled() && n.interface() == t.interface() && n.peer() == t.peer();
        if self.w.store.get().tunnels.get(&self.id).is_some_and(same) && self.proved(t, l).await?.1 {
            self.kernel_restart(t, Some(ep)).await?;
        }
        Ok(true)
    }

    /// `kernel_catch_up` с показом отказа; `false` — нужен обычный шаг.
    pub(super) async fn catch_up(&mut self, ev: &Event, t: &Tunnel) -> bool {
        let r = match self.kernel_catch_up(ev, t).await {
            Ok(done) => {
                self.refusal = None;
                return done;
            }
            Err(r) => r,
        };
        // Имя с опечаткой не разрешится никогда — строка одна, а не на каждую пачку хуков.
        if self.refusal.as_ref() != Some(&r) {
            crate::log::warn(format_args!("туннель {}: правка не применена: {r}", self.id));
        }
        self.refusal = Some(r.clone());
        let dns = matches!(r, Reason::Dns(_));
        // Маршрут не встал: по хукам он не повторяется (таблица причин), его причина остаётся.
        let no_route = dns && matches!(self.mem.borrow().reason, Some(Reason::Kernel(_)));
        if no_route && matches!(ev, Event::World | Event::Hook(_)) {
            return true;
        }
        if !no_route {
            self.set_reason(Some(r));
        }
        // Работает на прежнем: его маршрут событие касается как обычно.
        if (dns || matches!(self.refusal, Some(Reason::AddressConflict(_) | Reason::Kernel(_)))) && let Ok(map) = self.w.ndms.ifaces().snapshot(Duration::MAX).await {
            self.running(ev, t, &map).await;
            if !self.routed
                && (no_route || self.off_route(t, &map))
                && let Some(ep) = self.working_endpoint(t).await
            {
                self.retarget(t, &map, ep).await;
            }
        }
        true
    }
}
