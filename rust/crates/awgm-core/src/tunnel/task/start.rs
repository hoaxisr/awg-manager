//! Запуск: предпроверки, цель маршрута и разбор итога старта.

use super::*;

impl Task {
    /// Старт; `up` — интерфейс уже поднят (повтор причины у работающего, ревью T6): kernel —
    /// `start(Adopt)` без POST, nativewg — `retarget`. `cold` — повод требует холодного
    /// старта kernel (`Enable`, правка, модуль); `parent_proven` — повод `ParentUp`.
    pub(super) async fn start(
        &mut self,
        t: &Tunnel,
        map: &BTreeMap<String, Iface>,
        dev: DevKind,
        up: bool,
        cold: bool,
        parent_proven: bool,
    ) {
        let tg = match self.ready(t, map, parent_proven) {
            Ok(tg) => tg,
            Err(r) => return self.set_reason(Some(r)),
        };
        let via = match via_of(&self.w.store.get(), t) {
            Ok(v) => v,
            Err(r) => return self.set_reason(Some(r)),
        };
        let report = match t.backend() {
            Backend::Kernel => {
                let cold = cold || dev != DevKind::Amneziawg;
                // Ревью I3: подъём WAN, повтор по причине, `Boot` не рвут сессию.
                let mode = if up || !cold { StartMode::Adopt } else { StartMode::Cold };
                kernel::start(&self.w, &self.id, tg.wan(), tg.parent.as_deref(), None, mode).await
            }
            Backend::NativeWg if up => {
                let ep = match route::resolve_endpoint(&*self.w.dns, &t.peer().endpoint).await {
                    Ok(ep) => ep,
                    // Родитель поднялся, а DNS молчит: пир работал и вернётся на прежнем адресе.
                    Err(e) => match self.known_endpoint(t).await.filter(|_| parent_proven) {
                        Some(ep) => ep,
                        None => return self.set_reason(Some(Reason::Dns(e))),
                    },
                };
                let r = native::retarget(&self.w, &self.id, ep, via.as_deref()).await;
                Report { result: r.result.map(|()| Started::Up(Some(ep))), sent: r.sent }
            }
            Backend::NativeWg => native::start(&self.w, &self.id, via.as_deref(), &mut self.applied).await,
        };
        self.started(t, report, tg.wan_id).await;
    }

    /// Предпроверка старта: есть куда вести (`target`) и адрес свободен (B24).
    pub(super) fn ready(&self, t: &Tunnel, map: &BTreeMap<String, Iface>, parent_proven: bool) -> Result<Target, Reason> {
        let tg = self.target(t, map, parent_proven)?;
        self.address_taken(t, map).map_or(Ok(tg), Err)
    }

    /// WAN (B27) или родитель туннеля; у kernel — и имя ядра WAN в момент действия (Q12).
    /// `parent_proven` — `ParentUp` сам доказывает подъём родителя.
    pub(super) fn target(&self, t: &Tunnel, map: &BTreeMap<String, Iface>, parent_proven: bool) -> Result<Target, Reason> {
        let picked = self.wan.lock().unwrap_or_else(PoisonError::into_inner).pick(t.wan());
        match picked {
            Ok(id) => {
                let dev = match t.backend() {
                    Backend::NativeWg => None,
                    Backend::Kernel => {
                        let iface = map.get(&id);
                        let name = iface.and_then(|i| self.w.ndms.ifaces().kernel_name(i)).ok_or(Reason::WanDown)?;
                        Some((name, iface.and_then(|i| i.address.parse::<IpAddr>().ok())))
                    }
                };
                Ok(Target { wan_id: Some(id), dev, parent: None })
            }
            Err(WanWait::NoneUp | WanWait::BoundDown(_)) => Err(Reason::WanDown),
            Err(WanWait::ViaTunnel(p)) => match self.parent_dev(&p, map, parent_proven) {
                Some(d) => Ok(Target { wan_id: None, dev: None, parent: Some(d) }),
                None => Err(Reason::ParentDown),
            },
        }
    }

    pub(super) async fn started(&mut self, t: &Tunnel, report: Report<Started>, wan_id: Option<String>) {
        self.stepped(report.sent, t);
        match report.result {
            Ok(Started::Up(ep)) => {
                // Причина снимается мимо `set_reason` — и отметка о ней здесь.
                self.before_repair = None;
                self.restarting = false;
                self.change_mem(|m| {
                    let before = m.clone();
                    m.reason = None;
                    m.active_wan = wan_id;
                    // `None` — приём работающего без DNS: живёт на прежнем адресе.
                    if ep.is_some() {
                        m.endpoint = ep;
                    }
                    *m != before
                });
                let _ = self.notify.send(Notice::Up(self.id.clone()));
            }
            Ok(Started::Withdrawn) => self.set_reason(None),
            Err(r) => {
                // Батч старта nativewg: отвергнут элемент до `up` либо ответа нет, а `up` мог
                // примениться — запись могла подняться недонастроенной; гасится (CARRY
                // задачи 11). У kernel `up` — после всех настроек, его поздний отказ (маршрут,
                // Р16) не гасится.
                if t.backend() == Backend::NativeWg
                    && matches!(r, Reason::Rejected(_) | Reason::Ndms(_))
                    && report.sent.updown == Some(true)
                    && let Err(e) = self.stop(t).await.result
                {
                    crate::log::warn(format_args!("туннель {}: остановка недонастроенной записи: {e}", self.id));
                }
                self.step_failed(Some(r), report.sent);
            }
        }
    }

    /// Имя устройства родителя, если он поднят (`admin_up` по его записи, карте и
    /// устройству — рукопожатие и причина родителя не нужны, ревью I1).
    pub(super) fn parent_dev(&self, p: &TunnelId, map: &BTreeMap<String, Iface>, proven: bool) -> Option<String> {
        let snap = self.w.store.get();
        let pt = snap.tunnels.get(p)?;
        let l = pt.link()?;
        let up = proven || admin_up(pt, map.get(l.ndms()), &netdev::kind(&self.w.sysfs, l.kernel()));
        up.then(|| l.kernel().to_owned())
    }

    /// B24: адрес туннеля у поднятого интерфейса карты — отказ без команд; у опущенного —
    /// W, старт идёт.
    fn address_taken(&self, t: &Tunnel, map: &BTreeMap<String, Iface>) -> Option<Reason> {
        let own = t.link().map(|l| l.ndms());
        let ips = t.interface().addresses.iter().filter_map(|a| a.split_once('/')?.0.parse::<IpAddr>().ok());
        for ip in ips {
            let taken = map.values().filter(|i| Some(i.id.as_str()) != own && i.address.parse::<IpAddr>().ok() == Some(ip));
            for i in taken {
                if i.state == "up" {
                    return Some(Reason::AddressConflict(i.id.clone()));
                }
                crate::log::warn(format_args!("туннель {}: адрес {ip} занят опущенным интерфейсом {}", self.id, i.id));
            }
        }
        None
    }
}
