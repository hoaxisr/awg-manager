//! Задача туннеля: события по одному, в порядке прихода; шаг `start`/`stop` — только по
//! поводу; повтор отказа — только по событию из таблицы причин (Q3, ADR-0013), таймера
//! повтора нет. Своё окно и переключатель не от нас (задача 13) решает автомат `Window`;
//! единственный таймер — его проба `Settle`, она команд не шлёт.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::ops::ControlFlow;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

use super::kernel::{self, StartMode, Started, WanDev};
use super::native;
use super::observe::{Mem, admin_up};
use super::reason::Reason;
use super::record::{self, Backend, Tunnel, TunnelId, WanRef};
use super::route;
use super::wan::{WanChange, WanModel, WanWait};
use super::window::{HookVerdict, Settled, Window};
use super::world::{Report, Sent, World};
use crate::store::Changed;
use crate::ndms::hooks::{Hook, HookKind};
use crate::ndms::ifaces::Iface;
use crate::sys::netdev::{self, DevKind};

/// Своё окно: после шага, пославшего хоть одну команду, хуки и `World` повтором не служат —
/// собственные команды не запускают повтор самих себя (Review Focus 10).
pub const OWN_WINDOW: Duration = Duration::from_secs(45);

pub(in crate::tunnel) enum Event {
    Enable,
    Disable,
    /// Запись до правки.
    #[cfg_attr(test, expect(dead_code, reason = "прежнюю запись читает задача 14"))]
    Edited(Box<Tunnel>),
    Created,
    /// Старт ядра: WAN устоялся.
    Boot,
    /// Хук своего интерфейса.
    Hook(Hook),
    /// Хук любого интерфейса; шлётся только задачам с причиной `Dns`/`Ndms`.
    World,
    Wan(WanChange),
    ParentUp,
    KmodLoaded,
    /// Остановить, намерение не менять.
    Suspend(oneshot::Sender<Result<(), Reason>>),
    /// Проба своего интерфейса на поколение окна; шлёт сама задача по сроку.
    Settle(u64),
    Delete(oneshot::Sender<Result<(), Reason>>),
    /// Тестовая точка синхронизации: ответ — все события до неё разобраны.
    #[cfg(test)]
    Probe(oneshot::Sender<()>),
}

/// Уведомление супервизору.
pub(in crate::tunnel) enum Notice {
    Up(TunnelId),
}

pub(in crate::tunnel) struct TaskHandle {
    pub events: mpsc::UnboundedSender<Event>,
    pub mem: watch::Receiver<Mem>,
}

impl Reason {
    /// Таблица причин (Q3): повторять ли отказ по событию. `busy` — идёт своё окно. Чего
    /// в таблице нет — не повод.
    pub(in crate::tunnel) fn retry_on(&self, ev: &Event, busy: bool) -> bool {
        use Event as E;
        let outside = !busy && matches!(ev, E::World | E::Hook(_));
        match self {
            Reason::NoModule(_) => matches!(ev, E::KmodLoaded | E::Enable),
            // Р27.
            Reason::Dns(_) => {
                outside || matches!(ev, E::Wan(WanChange::Up(_) | WanChange::Addr(_)) | E::Enable | E::Edited(_))
            }
            Reason::Ndms(_) => {
                outside || matches!(ev, E::Wan(_) | E::Boot | E::Enable | E::Disable | E::Edited(_))
            }
            // Р28: отказ на те же данные детерминирован, по хукам не повторяется.
            Reason::Rejected(_) => matches!(ev, E::Enable | E::Disable | E::Edited(_)),
            Reason::WanDown => matches!(ev, E::Wan(WanChange::Up(_)) | E::Boot | E::Edited(_)),
            Reason::ParentDown => matches!(ev, E::ParentUp | E::Edited(_)),
            Reason::Kernel(_) => matches!(ev, E::Wan(_) | E::Enable | E::Disable | E::Edited(_)),
            Reason::AddressConflict(_) | Reason::Foreign(_) | Reason::RemovedExternally | Reason::Unsupported(_) => {
                matches!(ev, E::Enable | E::Edited(_))
            }
        }
    }
}

pub(in crate::tunnel) fn spawn(
    id: TunnelId,
    w: World,
    wan: Arc<std::sync::Mutex<WanModel>>,
    notify: mpsc::UnboundedSender<Notice>,
) -> TaskHandle {
    let (events, rx) = mpsc::unbounded_channel();
    let (mem_tx, mem) = watch::channel(Mem::default());
    let task = Task { id, w, wan, notify, mem: mem_tx, window: Window::default(), settle_at: None, on_cmd: None, rev: 0 };
    tokio::spawn(task.run(rx));
    TaskHandle { events, mem }
}

struct Task {
    id: TunnelId,
    w: World,
    wan: Arc<std::sync::Mutex<WanModel>>,
    notify: mpsc::UnboundedSender<Notice>,
    mem: watch::Sender<Mem>,
    window: Window,
    /// Срок и поколение отложенной пробы — одно ожидание: новое поколение делает прежнее
    /// устаревшим.
    settle_at: Option<(Instant, u64)>,
    /// Причина `Ndms` — обрыв самой команды `up` (`true`) / `down` (`false`): хук или проба
    /// с её уровнем её снимает. Отказ другого элемента шага — `None` (ревью T7).
    on_cmd: Option<bool>,
    /// `intent_rev` записи на момент последнего факта, решающего о выключении не нами
    /// (шаг с командами, встречный хук строк 6–7): запись намерения — только при нём (I3).
    rev: u64,
}

impl Task {
    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Event>) {
        let mut next = None;
        loop {
            // Наступившая проба — раньше очереди: поток событий не отодвигает её (ревью M5).
            let due = self.settle_at.filter(|(at, _)| *at <= Instant::now());
            let ev = match (due, next.take()) {
                (Some((_, g)), next_ev) => {
                    self.settle_at = None;
                    next = next_ev;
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
                    tokio::select! {
                        biased;
                        ev = rx.recv() => match ev {
                            Some(ev) => ev,
                            None => return,
                        },
                        g = due => {
                            self.settle_at = None;
                            Event::Settle(g)
                        }
                    }
                }
            };
            // Р23: подряд стоящие в очереди `World` — одно.
            if matches!(ev, Event::World) {
                while let Ok(more) = rx.try_recv() {
                    if !matches!(more, Event::World) {
                        next = Some(more);
                        break;
                    }
                }
            }
            let Some(t) = self.w.store.get().tunnels.get(&self.id).cloned() else { return };
            if self.handle(ev, &t).await.is_break() {
                return;
            }
        }
    }

    async fn handle(&mut self, ev: Event, t: &Tunnel) -> ControlFlow<()> {
        match ev {
            #[cfg(test)]
            Event::Probe(reply) => {
                let _ = reply.send(());
            }
            Event::Delete(reply) => {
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
            Event::Suspend(reply) => {
                // Ревью I2: повтор — только `KmodLoaded`/`Enable` (таблица); хуки собственной
                // остановки шага не дают.
                let r = self.stop(t).await.result;
                self.set_reason(Some(r.clone().err().unwrap_or_else(|| Reason::NoModule("перезагрузка модуля".into()))));
                let _ = reply.send(r);
            }
            // Р13: запись nativewg — сразу при создании туннеля; kernel — при первом запуске.
            Event::Created if t.backend() == Backend::NativeWg => {
                let r = native::ensure_record(&self.w, &self.id).await;
                self.stepped(r.sent, t);
                self.set_reason(r.result.err());
            }
            Event::Created => {}
            Event::Settle(g) => self.settle(g, t).await,
            Event::Hook(h) if h.kind == HookKind::IfDestroyed && t.link().is_some_and(|l| l.ndms() == h.id) => {
                self.destroyed(t, &h.id).await;
            }
            ev => {
                if let Event::Hook(h) = &ev {
                    self.conf_hook(h, t);
                }
                self.step(&ev, t).await;
            }
        }
        ControlFlow::Continue(())
    }

    fn busy(&self) -> bool {
        self.window.busy(Instant::now())
    }

    /// Отчёт шага: ушла хоть одна команда — своё окно с этого момента и проба в его конце.
    fn stepped(&mut self, sent: Sent, t: &Tunnel) {
        let now = Instant::now();
        if let Some(g) = self.window.stepped(sent, now) {
            self.rev = t.intent_rev();
            self.settle_at = Some((now + OWN_WINDOW, g));
        }
    }

    /// Причина — отказ шага с отчётом `sent`: обрыв самой команды `up`/`down` помечается.
    fn step_failed(&mut self, r: Option<Reason>, sent: Sent) {
        let on_cmd = if matches!(r, Some(Reason::Ndms(_))) && sent.lost { sent.updown } else { None };
        self.set_reason(r);
        self.on_cmd = on_cmd;
    }

    /// Команда `up` (`true`) / `down` (`false`) применилась: её обрыв — не причина.
    fn applied(&mut self, up: bool) {
        if self.on_cmd == Some(up) {
            self.set_reason(None);
        }
    }

    fn set_reason(&mut self, r: Option<Reason>) {
        self.on_cmd = None;
        self.mem.send_if_modified(|m| {
            let changed = m.reason != r;
            m.reason = r;
            changed
        });
    }

    fn dev(&self, t: &Tunnel) -> DevKind {
        t.link().map_or(DevKind::Absent, |l| netdev::kind(&self.w.sysfs, l.kernel()))
    }

    async fn stop(&mut self, t: &Tunnel) -> Report<()> {
        let r = match t.backend() {
            Backend::Kernel => kernel::stop(&self.w, &self.id).await,
            Backend::NativeWg => native::stop(&self.w, &self.id).await,
        };
        self.stepped(r.sent, t);
        r
    }

    /// Шаг по событию: только повод запускает `start`/`stop`, остальное — наблюдение.
    async fn step(&mut self, ev: &Event, t: &Tunnel) {
        let reason = self.mem.borrow().reason.clone();
        let retry = reason.as_ref().is_some_and(|r| r.retry_on(ev, self.busy()));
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
                    res => self.step_failed(res.err(), r.sent),
                }
            }
            return;
        }
        let trigger = match &reason {
            Some(_) => retry,
            None => matches!(ev, Event::Enable | Event::Boot | Event::Edited(_) | Event::KmodLoaded),
        };
        if !trigger {
            return;
        }
        // Предпроверка — по карте хуков (B14: хуки не превращаются в списки; грязная карта —
        // один общий список). Свежая проверка записи — у бэкенда в точке записи (rci B8).
        let map = match self.w.ndms.ifaces().snapshot(Duration::MAX).await {
            Ok(m) => m,
            Err(e) => return self.set_reason(Some(Reason::Ndms(e.to_string()))),
        };
        let dev = self.dev(t);
        let up = admin_up(t, t.link().and_then(|l| map.get(l.ndms())), &dev);
        // Поднят и причины нет: правка и WAN — задача 14.
        if up && reason.is_none() {
            return;
        }
        self.start(ev, t, &map, dev, up).await;
    }

    /// Старт; `up` — интерфейс уже поднят (повтор причины у работающего, ревью T6): kernel —
    /// `start(Adopt)` без POST, nativewg — `retarget`.
    async fn start(&mut self, ev: &Event, t: &Tunnel, map: &BTreeMap<String, Iface>, dev: DevKind, up: bool) {
        let picked = self.wan.lock().unwrap_or_else(PoisonError::into_inner).pick(t.wan());
        let (wan_id, parent_dev) = match picked {
            Ok(id) => (Some(id), None),
            Err(WanWait::NoneUp | WanWait::BoundDown(_)) => return self.set_reason(Some(Reason::WanDown)),
            // `ParentUp` сам доказывает подъём родителя.
            Err(WanWait::ViaTunnel(p)) => match self.parent_dev(&p, map, matches!(ev, Event::ParentUp)) {
                Some(d) => (None, Some(d)),
                None => return self.set_reason(Some(Reason::ParentDown)),
            },
        };
        if let Some(r) = self.address_taken(t, map) {
            return self.set_reason(Some(r));
        }
        let report = match t.backend() {
            Backend::Kernel => {
                // Имя ядра WAN — в момент действия (Q12).
                let wan = match &wan_id {
                    None => None,
                    Some(id) => {
                        let iface = map.get(id);
                        let Some(name) = iface.and_then(|i| self.w.ndms.ifaces().kernel_name(i)) else {
                            return self.set_reason(Some(Reason::WanDown));
                        };
                        Some((id.as_str(), name, iface.and_then(|i| i.address.parse::<IpAddr>().ok())))
                    }
                };
                let cold = matches!(ev, Event::Enable | Event::Edited(_) | Event::KmodLoaded) || dev != DevKind::Amneziawg;
                // Ревью I3: подъём WAN, повтор по причине, `Boot` не рвут сессию.
                let mode = if up || !cold { StartMode::Adopt } else { StartMode::Cold };
                let wd = wan.as_ref().map(|(id, dev, src)| WanDev { id, dev, src: *src });
                kernel::start(&self.w, &self.id, wd, parent_dev.as_deref(), mode).await
            }
            Backend::NativeWg if up => {
                let ep = match route::resolve_endpoint(&*self.w.dns, &t.peer().endpoint).await {
                    Ok(ep) => ep,
                    Err(e) => return self.set_reason(Some(Reason::Dns(e))),
                };
                let r = native::retarget(&self.w, &self.id, ep, via_of(t)).await;
                Report { result: r.result.map(|()| Started::Up(Some(ep))), sent: r.sent }
            }
            Backend::NativeWg => native::start(&self.w, &self.id, via_of(t)).await,
        };
        self.started(t, report, wan_id).await;
    }

    async fn started(&mut self, t: &Tunnel, report: Report<Started>, wan_id: Option<String>) {
        self.stepped(report.sent, t);
        match report.result {
            Ok(Started::Up(ep)) => {
                self.mem.send_modify(|m| {
                    m.reason = None;
                    m.active_wan = wan_id;
                    // `None` — приём работающего без DNS: живёт на прежнем адресе.
                    if ep.is_some() {
                        m.endpoint = ep;
                    }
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

    /// Хук слоя `conf` своего интерфейса — в автомат окна.
    fn conf_hook(&mut self, h: &Hook, t: &Tunnel) {
        let own = t.link().is_some_and(|l| l.ndms() == h.id);
        if h.kind != HookKind::IfLayerChanged || h.layer != "conf" || !own {
            return;
        }
        let running = h.level == "running";
        match self.window.conf_hook(running, t.enabled(), Instant::now()) {
            // Встречный хук (строки 6–7) — факт, по которому решится выключение не нами.
            HookVerdict::Absorbed if !running => self.rev = t.intent_rev(),
            HookVerdict::Nothing | HookVerdict::Absorbed => {}
            HookVerdict::Confirmed => self.applied(running),
            HookVerdict::SettleAfter(d, g) => {
                self.rev = t.intent_rev();
                self.settle_at = Some((Instant::now() + d, g));
            }
            HookVerdict::ExternalUp => self.external_up(&h.id),
        }
    }

    /// Р5: поднятый не нами при намерении «выключен» — одна W, ни команд, ни правки намерения.
    fn external_up(&self, ndms: &str) {
        crate::log::warn(format_args!("туннель {}: интерфейс {ndms} поднят не нами, намерение «выключен» не меняется", self.id));
    }

    /// Проба своего интерфейса на поколение окна — свежий список (rci B12).
    async fn settle(&mut self, g: u64, t: &Tunnel) {
        if self.window.stale(g) {
            return;
        }
        // Записи нет (или `link` уже снят) — пробы нет вовсе: снос не нами разбирает B21, и
        // строка 2 не должна затирать его причину (ревью I2).
        let Some(ndms) = t.link().map(|l| l.ndms().to_owned()) else { return };
        let probe = match self.w.ndms.ifaces().confirm(&ndms).await {
            Ok(Some(i)) => Some(i.conf == "running"),
            Ok(None) => return,
            Err(e) => {
                crate::log::warn(format_args!("туннель {}: проба {ndms} не удалась: {e}", self.id));
                None
            }
        };
        let enabled = t.enabled();
        match self.window.settle(g, enabled, probe) {
            Settled::Stale | Settled::Unknown | Settled::Own | Settled::Seen => {}
            Settled::Agreed => self.applied(enabled),
            // Намерение прежнее (ревью C2); повтор — по таблице причин.
            Settled::NotApplied => {
                let what = if enabled { "интерфейс не поднялся" } else { "интерфейс не остановился" };
                self.set_reason(Some(Reason::Ndms(what.into())));
            }
            Settled::ExternalDown => self.external_down(&ndms).await,
            Settled::ExternalUp => self.external_up(&ndms),
        }
    }

    /// Р25: выключен не нами — намерение «выключен», команд нет (у kernel устройство,
    /// маршрут и DNS остаются до явного «Стоп»/«Старт»/удаления).
    async fn external_down(&mut self, ndms: &str) {
        let (id, rev) = (self.id.clone(), self.rev);
        match self.w.store.update(move |d| record::disable_external(d, &id, rev)).await {
            // Намерение сменили после факта (или уже выключено) — их решение сильнее (I3).
            Ok(Changed::Unchanged) => {}
            Ok(Changed::Written) => {
                crate::log::info(format_args!("туннель {}: интерфейс {ndms} выключен не нами — намерение «выключен»", self.id));
                // Отступление от брифа: причина старта при выключенном намерении — не ошибка,
                // а её повтор по таблице послал бы «Стоп» с командами (Р25: команд нет).
                self.set_reason(None);
            }
            // Повторов нет (таймера нет): намерение остаётся «включён». Встречный хук автомат
            // уже израсходовал — это выключение заново не разбирается; разберётся только
            // следующее (новый хук `conf disabled`, строки 6–7) или действие пользователя.
            Err(e) => crate::log::warn(format_args!("туннель {}: намерение «выключен» не записано: {e}", self.id)),
        }
    }

    /// Имя устройства родителя, если он поднят (`admin_up` по его записи, карте и
    /// устройству — рукопожатие и причина родителя не нужны, ревью I1).
    fn parent_dev(&self, p: &TunnelId, map: &BTreeMap<String, Iface>, proven: bool) -> Option<String> {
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

    /// B21: свой интерфейс снесён не нами — свежая проверка; записи нет → своё (маршрут,
    /// серверы имён, живое устройство kernel) убирает бэкенд, затем `link` снят; причина
    /// `RemovedExternally`, пересоздания нет, намерение прежнее. Список не прочитан — ничего.
    async fn destroyed(&mut self, t: &Tunnel, ndms: &str) {
        let Ok(None) = self.w.ndms.ifaces().confirm(ndms).await else { return };
        let r = match t.backend() {
            Backend::Kernel => kernel::forget_link(&self.w, &self.id, ndms).await,
            Backend::NativeWg => native::forget_link(&self.w, &self.id, ndms).await,
        };
        self.stepped(r.sent, t);
        // Уборка не прошла — `link` на месте, остаток снимет следующий `stop`.
        self.set_reason(Some(r.result.err().unwrap_or(Reason::RemovedExternally)));
    }
}

/// `connect` пира: `Iface` — через него, `Auto` — через любой WAN (`Tunnel` у nativewg
/// запись не принимает, Р26).
fn via_of(t: &Tunnel) -> Option<&str> {
    match t.wan() {
        WanRef::Iface(v) => Some(v.as_str()),
        WanRef::Auto | WanRef::Tunnel(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::CoreData;
    use crate::ndms::Firmware;
    use crate::ndms::firmware::Release;
    use crate::ndms::ifaces::map_from_fixture;
    use crate::sys::exec::{AWG, IP, Recorder, Reply as Run};
    use crate::sys::wgnl::{FakeWg, PeerStat};
    use crate::testutil::{FakeNdms, Reply, Req, TmpDir, hookcap};
    use crate::tunnel::link::Link;
    use crate::tunnel::observe::{State, observe};
    use crate::tunnel::record::{self, EndpointRoute, RecordError, TunnelCreate, sample};
    use crate::tunnel::route::FakeResolve;
    use crate::tunnel::window::CONF_SETTLE;
    use crate::tunnel::world::test_world;
    use serde_json::{Value, json};
    use std::collections::BTreeSet;
    use std::sync::atomic::AtomicUsize;

    const KN1810: &str = include_str!("../ndms/testdata/show_interface_kn1810.json");
    const PRIV: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
    const LABEL: &str = "tun [awgm:t-aaaaaa]";
    const PARENT: &str = "t-bbbbbb";
    const HOST: &str = "vpn.example";

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Be {
        K,
        N,
    }

    impl Be {
        fn ndms(self) -> &'static str {
            match self {
                Be::K => "OpkgTun3",
                Be::N => "Wireguard2",
            }
        }
        fn kernel(self) -> &'static str {
            match self {
                Be::K => "opkgtun3",
                Be::N => "nwg2",
            }
        }
        fn backend(self) -> Backend {
            match self {
                Be::K => Backend::Kernel,
                Be::N => Backend::NativeWg,
            }
        }
        /// Пачки хуков стенда: nativewg — `Wireguard2`, kernel — строки `OpkgTun0` задачи 2.
        fn burst(self, native: std::ops::RangeInclusive<usize>, kernel: std::ops::RangeInclusive<usize>) -> Vec<(Duration, Hook)> {
            match self {
                Be::N => hookcap(native, Some(("Wireguard2", self.ndms(), self.kernel()))),
                Be::K => hookcap(kernel, Some(("OpkgTun0", self.ndms(), self.kernel()))),
            }
        }
    }

    struct Fx {
        f: FakeNdms,
        _d: TmpDir,
        w: World,
        rec: Arc<Recorder>,
        wg: Arc<FakeWg>,
        id: TunnelId,
        be: Be,
        wan: Arc<std::sync::Mutex<WanModel>>,
        h: Option<TaskHandle>,
        notices: Option<mpsc::UnboundedReceiver<Notice>>,
        resolver: Option<Arc<FakeResolve>>,
    }

    /// Мир с WAN `PPPoE0` (устройство `ppp0`) и туннель `t-aaaaaa`, включённый, с `link` на
    /// свою запись NDMS (`conf`; `dev` — вид устройства kernel). Задача не запущена (`go`).
    async fn fx(be: Be, conf: &str, dev: Option<&str>, edit: impl FnOnce(&mut TunnelCreate)) -> Fx {
        let f = FakeNdms::start(KN1810).await;
        f.rule("\"name\":\"PPPoE0\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
        let d = TmpDir::new("task");
        let (mut w, rec, _dns, wg) = test_world(&f, &d).await;
        w.release = Some(Release { fw: Firmware { major: 5, minor: 2 }, stage: 'C', build: 2, model: "KN-1810".into() });
        std::fs::create_dir_all(w.sysfs.join("ppp0")).unwrap();
        rec.rule("route get", Run::Ok("192.0.2.1 via 10.1.1.1 dev ppp0 src 10.1.1.2"));
        let mut wan = WanModel::default();
        wan.update(&map_from_fixture(KN1810), &BTreeSet::new(), &|_| Some("eth3".into()));
        let x = Fx {
            f,
            _d: d,
            w,
            rec,
            wg,
            id: "t-aaaaaa".parse().unwrap(),
            be,
            wan: Arc::new(std::sync::Mutex::new(wan)),
            h: None,
            notices: None,
            resolver: None,
        };
        x.iface(be.ndms(), LABEL, conf);
        let mut c = sample("tun");
        c.backend = be.backend();
        c.interface.private_key = PRIV.into();
        edit(&mut c);
        let l = Link::from_system(be.backend(), be.ndms().into(), be.kernel().into());
        x.owned(move |d, id| {
            record::create(d, id.clone(), c, 1)?;
            record::set_enabled(d, id, true)?;
            record::set_link(d, id, Some(l))
        })
        .await;
        if let Some(k) = dev {
            x.dev(be.kernel(), k);
        }
        // Список мог быть снят до правки фейка: карта наблюдения — с неё.
        x.w.ndms.ifaces().mark_dirty();
        x
    }

    impl Fx {
        fn go(&mut self) {
            let (tx, rx) = mpsc::unbounded_channel();
            self.h = Some(spawn(self.id.clone(), self.w.clone(), self.wan.clone(), tx));
            self.notices = Some(rx);
        }

        fn ev(&self, e: Event) {
            self.h.as_ref().unwrap().events.send(e).unwrap();
        }

        /// Все события до этого места разобраны.
        async fn sync(&self) {
            let (tx, rx) = oneshot::channel();
            self.ev(Event::Probe(tx));
            rx.await.unwrap();
        }

        fn mem(&self) -> Mem {
            self.h.as_ref().unwrap().mem.borrow().clone()
        }

        fn reason(&self) -> Option<Reason> {
            self.mem().reason
        }

        fn iface(&self, id: &str, desc: &str, conf: &str) {
            let state = if conf == "running" { "up" } else { "down" };
            // `conf-layer` — тоже: фейк ставит его на `up`, и разбор списка берёт его первым.
            let v = json!({"description": desc, "state": state, "summary": {"layer": {"conf": conf}}, "conf-layer": conf});
            self.f.set_iface(id, v);
        }

        fn conf(&self, conf: &str) {
            self.iface(self.be.ndms(), LABEL, conf);
        }

        async fn owned(&self, f: impl FnOnce(&mut CoreData, &TunnelId) -> Result<(), RecordError> + Send + 'static) {
            let id = self.id.clone();
            self.w.store.update(move |d| f(d, &id)).await.unwrap();
        }

        async fn intent(&self, on: bool) {
            self.owned(move |d, id| record::set_enabled(d, id, on)).await;
        }

        fn t(&self) -> Tunnel {
            self.w.store.get().tunnels.get(&self.id).unwrap().clone()
        }

        fn dev(&self, name: &str, kind: &str) {
            let d = self.w.sysfs.join(name);
            std::fs::create_dir_all(&d).unwrap();
            match kind {
                "amneziawg" => std::fs::write(d.join("uevent"), "DEVTYPE=amneziawg\n").unwrap(),
                "tun" => std::fs::write(d.join("tun_flags"), "0x1001\n").unwrap(),
                _ => panic!("{kind}"),
            }
        }

        /// Резолвер с ответами — до `go`: задача берёт копию мира.
        fn dns(&mut self, answers: &[(&str, Result<Vec<IpAddr>, String>)]) {
            let answers = answers.iter().map(|(h, r)| ((*h).to_owned(), r.clone())).collect();
            let r = Arc::new(FakeResolve { answers, calls: AtomicUsize::new(0) });
            self.w.dns = r.clone();
            self.resolver = Some(r);
        }

        fn dns_calls(&self) -> usize {
            self.resolver.as_ref().unwrap().calls()
        }

        /// POST записи — без сохранения и резолвера имён.
        fn posts(&self) -> Vec<Value> {
            self.f.posts().into_iter().filter(keep).collect()
        }

        fn lines(&self) -> Vec<String> {
            self.rec.lines()
        }

        /// `up` всех POST по порядку (батч — по элементам).
        fn ups(&self) -> Vec<bool> {
            self.posts()
                .iter()
                .flat_map(|p| match p {
                    Value::Array(a) => a.clone(),
                    v => vec![v.clone()],
                })
                .filter_map(|c| c["interface"].as_object()?.values().next()?["up"].as_bool())
                .collect()
        }

        /// Сколько ушло к этому моменту: POST и команд.
        fn sent(&self) -> (usize, usize) {
            (self.posts().len(), self.lines().len())
        }

        /// Хуки с их задержками. `mirror` — `conf` хука виден и в списке фейка (NDMS отразил
        /// переключение), и в карте.
        async fn hooks(&self, hs: Vec<(Duration, Hook)>, mirror: bool) {
            let t0 = Instant::now();
            for (at, h) in hs {
                tokio::time::sleep_until(t0 + at).await;
                if mirror && h.kind == HookKind::IfLayerChanged && h.layer == "conf" {
                    self.conf(&h.level);
                }
                self.w.ndms.ifaces().apply(h.clone());
                self.ev(Event::Hook(h));
            }
            self.sync().await;
        }

        async fn observed(&self) -> State {
            observe(&self.w, &self.id, &self.t(), &self.mem()).await.state
        }

        fn closed(&self) -> bool {
            self.h.as_ref().unwrap().events.is_closed()
        }

        fn notice_up(&mut self) -> bool {
            matches!(self.notices.as_mut().unwrap().try_recv(), Ok(Notice::Up(id)) if id == self.id)
        }

        /// Свести: старт по `Enable` до конца шага.
        async fn converge(&mut self) {
            self.go();
            self.ev(Event::Enable);
            self.sync().await;
            assert_eq!(self.reason(), None);
            assert!(self.notice_up());
            // Адрес — из отчёта бэкенда (`Started::Up`), у обоих.
            assert_eq!(self.mem().endpoint, Some("192.0.2.1:51820".parse().unwrap()));
        }
    }

    fn keep(v: &Value) -> bool {
        *v != json!({"system":{"configuration":{"save":{}}}}) && !v.to_string().contains("system-name")
    }

    async fn until(mut cond: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(60), async {
            while !cond() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("условие не наступило");
    }

    fn has(lines: &[String], s: &str) -> bool {
        lines.iter().any(|l| l.contains(s))
    }

    // --- Порядок событий (Q1) ---

    // Каждое событие застаёт намерение, записанное до него: шаг задерживается фейком,
    // следующее событие встаёт в очередь посреди шага.
    #[tokio::test(start_paused = true)]
    async fn tunnels_q1_events_processed_in_arrival_order() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.f.rule("\"up\":true", Reply::Delay(Duration::from_secs(1), Box::new(Reply::Ok)));
        x.f.rule("\"up\":false", Reply::Delay(Duration::from_secs(1), Box::new(Reply::Ok)));
        x.go();
        x.ev(Event::Enable);
        until(|| x.ups().len() == 1).await;
        x.intent(false).await;
        x.ev(Event::Disable);
        until(|| x.ups().len() == 2).await;
        x.intent(true).await;
        x.ev(Event::Enable);
        until(|| x.ups().len() == 3).await;
        x.sync().await;
        assert_eq!(x.ups(), [true, false, true]);
        assert_eq!(x.reason(), None);
    }

    // Мутация: шаг `!enabled` без `stop` → во втором случае `up:false` нет, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_q1_stop_during_start_no_up_after() {
        // Задержан батч настроек — до `up`: `up:true` не уходит вовсе.
        let mut x = fx(Be::K, "disabled", None, |_| {}).await;
        x.f.rule("\"global\"", Reply::Delay(Duration::from_secs(2), Box::new(Reply::Ok)));
        x.go();
        x.ev(Event::Enable);
        until(|| x.posts().iter().any(Value::is_array)).await;
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        assert!(!x.ups().contains(&true), "{:?}", x.posts());
        assert_eq!(x.reason(), None);
        assert!(!x.notice_up());

        // Задержан сам `up:true`: после него — `up:false`, и больше `up:true` нет.
        let mut x = fx(Be::K, "disabled", None, |_| {}).await;
        x.f.rule("\"up\":true", Reply::Delay(Duration::from_secs(2), Box::new(Reply::Ok)));
        x.go();
        x.ev(Event::Enable);
        until(|| x.ups() == [true]).await;
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(x.ups(), [true, false]);
        assert_eq!(x.reason(), None);
    }

    // --- Хуки своего интерфейса поводом не служат (ревью C1, B19) ---

    // Мутация: шаг на любой хук при `!admin_up` → красный (список отстаёт от хука `conf`
    // до строки `link running`: на этом окне мутация шлёт старт заново).
    #[tokio::test(start_paused = true)]
    async fn tunnels_c1_hooks_after_own_start_cause_nothing() {
        for be in [Be::K, Be::N] {
            for dirty in [false, true] {
                let mut x = fx(be, "disabled", None, |_| {}).await;
                x.converge().await;
                let before = x.sent();
                // Список NDMS ещё не показал подъём.
                x.conf("disabled");
                if dirty {
                    x.w.ndms.ifaces().mark_dirty();
                }
                let hs = be.burst(11..=18, 110..=113);
                let t0 = Instant::now();
                for (at, h) in hs {
                    tokio::time::sleep_until(t0 + at).await;
                    if h.layer == "link" && h.level == "running" {
                        x.conf("running");
                    }
                    x.ev(Event::Hook(h));
                }
                x.sync().await;
                assert_eq!(x.sent(), before, "{be:?} dirty={dirty}: {:?}", x.posts());
            }
        }
    }

    // Мутация: шаг на любой хук при `!admin_up` → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_c1_external_disable_burst_no_command() {
        for be in [Be::K, Be::N] {
            for dirty in [false, true] {
                let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
                x.go();
                let hs = be.burst(20..=23, 114..=117);
                let t0 = Instant::now();
                for (n, (at, h)) in hs.into_iter().enumerate() {
                    tokio::time::sleep_until(t0 + at).await;
                    x.ev(Event::Hook(h));
                    if n == 0 {
                        x.conf("disabled");
                    }
                    if dirty {
                        x.w.ndms.ifaces().mark_dirty();
                    }
                }
                x.sync().await;
                assert_eq!(x.sent(), (0, 0), "{be:?} dirty={dirty}: {:?}", x.posts());
            }
        }
    }

    // Мутация: шаг на любой хук при `!admin_up` → красный (строка 23 выключает запись).
    #[tokio::test(start_paused = true)]
    async fn tunnels_b19_own_hooks_cause_no_action() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.converge().await;
        let before = x.sent();
        let hs = hookcap(5..=34, Some(("Wireguard2", Be::N.ndms(), Be::N.kernel())));
        assert_eq!(hs.len(), 28);
        x.hooks(hs, true).await;
        assert_eq!(x.sent(), before, "{:?}", x.posts());
    }

    // --- Остановка ---

    // Мутация: отказ остановки без причины → `External`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_f1020_failed_stop_keeps_intent() {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.f.rule("\"up\":false", Reply::Status("busy"));
        x.go();
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        assert!(!x.t().enabled());
        assert!(matches!(x.observed().await, State::Error(Reason::Rejected(_))), "{:?}", x.observed().await);
    }

    // Мутация: `Suspend` ставит `Ndms` вместо `NoModule` → хуки вне окна повторяют старт, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i2_suspend_holds_until_kmod_loaded() {
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        x.go();
        let (tx, rx) = oneshot::channel();
        x.ev(Event::Suspend(tx));
        assert_eq!(rx.await.unwrap(), Ok(()));
        assert_eq!(x.ups(), [false]);
        assert!(x.t().enabled());
        assert!(matches!(x.reason(), Some(Reason::NoModule(_))));
        // Хуки собственной остановки и чужого подъёма — и в окне, и после.
        let before = x.sent();
        x.hooks(Be::K.burst(20..=23, 114..=117), true).await;
        tokio::time::sleep(OWN_WINDOW + Duration::from_secs(1)).await;
        x.hooks(Be::K.burst(11..=18, 110..=113), false).await;
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(x.sent(), before, "{:?}", x.posts());
        x.conf("disabled");
        x.ev(Event::KmodLoaded);
        x.sync().await;
        let lines = x.lines();
        assert!(has(&lines, "awg setconf") && has(&lines, "link add dev opkgtun3"), "{lines:?}");
        assert_eq!(x.reason(), None);
    }

    // --- Режим старта kernel (ревью I3) ---

    // Мутация: всегда `Adopt` / всегда `Cold` → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i3_start_mode_table() {
        let up_map = map_from_fixture(KN1810);
        let wan_up = |x: &Fx| x.wan.lock().unwrap().update(&up_map, &BTreeSet::new(), &|_| Some("eth3".into()));
        let wan_none = |x: &Fx| *x.wan.lock().unwrap() = WanModel::default();
        let link = |verb: &str| format!("{IP} link {verb} dev opkgtun3");

        // Живое amneziawg, причина `WanDown`, `Wan(Up)` → сверка без пересоздания.
        let mut x = fx(Be::K, "disabled", Some("amneziawg"), |_| {}).await;
        wan_none(&x);
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!((x.reason(), x.sent()), (Some(Reason::WanDown), (0, 0)));
        wan_up(&x);
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        let lines = x.lines();
        assert!(has(&lines, &format!("{AWG} syncconf")), "{lines:?}");
        assert!(!has(&lines, &link("del")) && !has(&lines, &link("add")), "{lines:?}");
        assert_eq!(x.reason(), None);

        // Живое amneziawg, `Enable` → пересоздание и `setconf`.
        let mut x = fx(Be::K, "disabled", Some("amneziawg"), |_| {}).await;
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        let lines = x.lines();
        assert!(has(&lines, &link("del")) && has(&lines, &link("add")) && has(&lines, &format!("{AWG} setconf")), "{lines:?}");

        // Устройства нет, `Wan(Up)` → `add`, `setconf`.
        let mut x = fx(Be::K, "disabled", None, |_| {}).await;
        wan_none(&x);
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        wan_up(&x);
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        let lines = x.lines();
        assert!(has(&lines, &link("add")) && has(&lines, &format!("{AWG} setconf")), "{lines:?}");
        assert!(!has(&lines, "syncconf"), "{lines:?}");
    }

    // --- B21 ---

    // Мутация: `link` не снимается → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b21_external_destroy_no_recreate() {
        let destroyed = |be: Be| Hook {
            kind: HookKind::IfDestroyed,
            id: be.ndms().into(),
            system_name: be.kernel().into(),
            layer: String::new(),
            level: String::new(),
            address: String::new(),
        };
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.go();
        x.f.drop_iface(Be::N.ndms());
        x.ev(Event::Hook(destroyed(Be::N)));
        x.sync().await;
        assert!(x.t().link().is_none());
        assert_eq!(x.reason(), Some(Reason::RemovedExternally));
        assert_eq!(x.posts(), Vec::<Value>::new());
        // Хуки и время — пересоздания нет.
        x.ev(Event::World);
        x.ev(Event::Boot);
        tokio::time::sleep(Duration::from_secs(3600)).await;
        x.sync().await;
        assert_eq!(x.posts(), Vec::<Value>::new());

        // Список не прочитан — `link` на месте, состояние прежнее.
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        x.go();
        x.f.rule("", Reply::FailList);
        x.ev(Event::Hook(destroyed(Be::K)));
        x.sync().await;
        assert!(x.t().link().is_some());
        assert_eq!(x.reason(), None);
        assert_eq!(x.sent(), (0, 0));
    }

    // --- Таблица причин (Q3) ---

    fn sample_events() -> Vec<(&'static str, Event)> {
        let hook = hookcap(11..=11, None).remove(0).1;
        vec![
            ("Enable", Event::Enable),
            ("Disable", Event::Disable),
            ("Edited", Event::Edited(Box::new(sample_tunnel()))),
            ("Created", Event::Created),
            ("Boot", Event::Boot),
            ("Hook", Event::Hook(hook)),
            ("World", Event::World),
            ("WanUp", Event::Wan(WanChange::Up("PPPoE0".into()))),
            ("WanDown", Event::Wan(WanChange::Down("PPPoE0".into()))),
            ("WanAddr", Event::Wan(WanChange::Addr("PPPoE0".into()))),
            ("ParentUp", Event::ParentUp),
            ("KmodLoaded", Event::KmodLoaded),
            ("Suspend", Event::Suspend(oneshot::channel().0)),
            ("Settle", Event::Settle(1)),
            ("Delete", Event::Delete(oneshot::channel().0)),
        ]
    }

    fn sample_tunnel() -> Tunnel {
        let mut d = CoreData::default();
        let id: TunnelId = "t-aaaaaa".parse().unwrap();
        record::create(&mut d, id.clone(), sample("tun"), 1).unwrap();
        d.tunnels.get(&id).unwrap().clone()
    }

    // Мутация: любая клетка таблицы (лишнее событие, пропущенное, `busy` не учтён) → красный.
    #[test]
    fn tunnels_q3_retry_table() {
        // Таблица брифа дословно; `World`/`Hook` — только вне своего окна.
        let table: [(Reason, &[&str]); 11] = [
            (Reason::NoModule(String::new()), &["KmodLoaded", "Enable"]),
            (Reason::Dns(String::new()), &["World", "Hook", "WanUp", "WanAddr", "Enable", "Edited"]),
            (Reason::Ndms(String::new()), &["World", "Hook", "WanUp", "WanDown", "WanAddr", "Boot", "Enable", "Disable", "Edited"]),
            (Reason::Rejected(String::new()), &["Enable", "Disable", "Edited"]),
            (Reason::WanDown, &["WanUp", "Boot", "Edited"]),
            (Reason::ParentDown, &["ParentUp", "Edited"]),
            (Reason::Kernel(String::new()), &["WanUp", "WanDown", "WanAddr", "Enable", "Disable", "Edited"]),
            (Reason::AddressConflict(String::new()), &["Enable", "Edited"]),
            (Reason::Foreign(String::new()), &["Enable", "Edited"]),
            (Reason::RemovedExternally, &["Enable", "Edited"]),
            (Reason::Unsupported(String::new()), &["Enable", "Edited"]),
        ];
        for (r, on) in &table {
            for (name, ev) in sample_events() {
                for busy in [false, true] {
                    let want = on.contains(&name) && !(busy && matches!(name, "World" | "Hook"));
                    assert_eq!(r.retry_on(&ev, busy), want, "{r:?} × {name} busy={busy}");
                }
            }
        }
    }

    // Мутация: повтор отказа по сроку (событие заново через `OWN_WINDOW`) → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_q3_no_timer_retry() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
            x.dns(&[]);
            x.go();
            x.ev(Event::Enable);
            x.sync().await;
            assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
            let (reqs, lines, calls) = (x.f.requests().len(), x.lines().len(), x.dns_calls());
            tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
            x.sync().await;
            assert_eq!((x.f.requests().len(), x.lines().len(), x.dns_calls()), (reqs, lines, calls), "{be:?}");
        }
    }

    // Мутация: `World` не схлопываются → пять резолвов, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r27_dns_retried_on_world_outside_own_window() {
        let mut x = fx(Be::N, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        x.dns(&[]);
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Dns(_))));
        assert_eq!((x.dns_calls(), x.sent()), (1, (0, 0)));
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(x.dns_calls(), 2);
        for _ in 0..5 {
            x.ev(Event::World);
        }
        x.sync().await;
        assert_eq!(x.dns_calls(), 3);
        assert_eq!(x.sent(), (0, 0));
    }

    // Мутация: `busy` не учтён → повтор по `World` в окне, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_q2_own_commands_do_not_retry_themselves() {
        let mut x = fx(Be::K, "disabled", None, |_| {}).await;
        // Обрыв на батче настроек: создание и устройство уже ушли.
        x.f.rule("\"global\"", Reply::Transport);
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        let done = Instant::now();
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        let before = x.posts().len();
        assert!(before > 0);
        tokio::time::sleep(Duration::from_secs(1)).await;
        x.ev(Event::World);
        x.hooks(Be::K.burst(110..=113, 110..=113), false).await;
        tokio::time::sleep_until(done + Duration::from_secs(44)).await;
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(x.posts().len(), before, "{:?}", x.posts());
        tokio::time::sleep_until(done + Duration::from_secs(46)).await;
        x.ev(Event::World);
        x.sync().await;
        assert!(x.posts().len() > before, "повтора вне окна нет");
    }

    // Мутация: шаг по причине у поднятого — `Cold` → `link del`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_t6_reason_on_up_tunnel_retried_by_table() {
        let mut x = fx(Be::K, "disabled", None, |_| {}).await;
        // Тот же IP endpoint у другого туннеля в другое устройство — маршрут не встаёт (Р16).
        let other: TunnelId = PARENT.parse().unwrap();
        let o = other.clone();
        x.owned(move |d, _| {
            record::create(d, o.clone(), sample("other"), 1)?;
            let r = EndpointRoute { ip: "192.0.2.1".parse().unwrap(), dev: "eth9".into(), wan: None, guard: false };
            record::set_endpoint_route(d, &o, Some(r))
        })
        .await;
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
        assert_eq!(x.ups(), [true], "интерфейс поднят");
        let o = other.clone();
        x.owned(move |d, _| record::set_endpoint_route(d, &o, None)).await;
        let (posts, lines) = x.sent();
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        assert_eq!(x.posts().len(), posts, "{:?}", x.posts());
        let new = x.lines()[lines..].to_vec();
        assert!(has(&new, "route replace 192.0.2.1/32 via 10.1.1.1 dev ppp0"), "{new:?}");
        assert!(!has(&new, "link del") && !has(&new, "link add"), "{new:?}");
        assert_eq!(x.reason(), None);
        // Хук своего интерфейса — ничего.
        let before = x.sent();
        x.hooks(Be::K.burst(110..=113, 110..=113), false).await;
        assert_eq!(x.sent(), before);
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_rejected_not_retried_on_hooks() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.f.rule("\"up\":true", Reply::Status("nope"));
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Rejected(_))));
        let before = x.posts().len();
        let quiet = || {
            [
                Event::World,
                Event::Hook(hookcap(11..=11, None).remove(0).1),
                Event::Wan(WanChange::Up("PPPoE0".into())),
                Event::Wan(WanChange::Down("PPPoE0".into())),
                Event::Wan(WanChange::Addr("PPPoE0".into())),
            ]
        };
        for e in quiet() {
            x.ev(e);
        }
        x.sync().await;
        tokio::time::sleep(OWN_WINDOW + Duration::from_secs(5)).await;
        for e in quiet() {
            x.ev(e);
        }
        x.sync().await;
        assert_eq!(x.posts().len(), before);
        x.ev(Event::Enable);
        x.sync().await;
        assert!(x.posts().len() > before);
    }

    // --- Отказы до команд ---

    #[tokio::test(start_paused = true)]
    async fn tunnels_b24_address_on_up_iface_refused_on_down_warned() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.f.set_iface("Other0", json!({"state": "up", "address": "10.0.0.2"}));
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!(x.reason(), Some(Reason::AddressConflict("Other0".into())));
        assert_eq!(x.sent(), (0, 0));

        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.f.set_iface("Other0", json!({"state": "down", "address": "10.0.0.2"}));
        crate::log::take_lines();
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        let w: Vec<String> = crate::log::take_lines().into_iter().filter(|l| l.starts_with("W ") && l.contains("10.0.0.2")).collect();
        assert_eq!(w.len(), 1, "{w:?}");
        assert_eq!(x.reason(), None);
        assert_eq!(x.ups(), [true]);
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_b27_bound_wan_down_waits() {
        let mut map = map_from_fixture(KN1810);
        map.get_mut("PPPoE0").unwrap().ipv4 = "pending".into();
        let mut x = fx(Be::N, "disabled", None, |c| c.wan = WanRef::Iface("PPPoE0".into())).await;
        x.wan.lock().unwrap().update(&map, &BTreeSet::new(), &|_| Some("eth3".into()));
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!((x.reason(), x.sent()), (Some(Reason::WanDown), (0, 0)));
        map.get_mut("PPPoE0").unwrap().ipv4 = "running".into();
        let changes = x.wan.lock().unwrap().update(&map, &BTreeSet::new(), &|_| Some("eth3".into()));
        assert_eq!(changes, [WanChange::Up("PPPoE0".into())]);
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        assert_eq!(x.reason(), None);
        assert_eq!(x.ups(), [true]);
        assert!(x.posts().iter().any(|p| p.to_string().contains(r#""connect":{"via":"PPPoE0"}"#)), "{:?}", x.posts());
    }

    // Мутация: условие «родитель `Running`» (нужно рукопожатие) → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b18_child_starts_after_parent_up_without_handshake() {
        let parent: TunnelId = PARENT.parse().unwrap();
        // Родитель лежал — `ParentDown`; `ParentUp` сам доказывает подъём (список не смотрится).
        let x = child(&parent, "disabled").await;
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!((x.reason(), x.sent()), (Some(Reason::ParentDown), (0, 0)));
        x.ev(Event::ParentUp);
        x.sync().await;
        assert_child_started(&x);
        // Родитель поднят (`admin_up`), рукопожатия нет, повод — `Enable`.
        let x = child(&parent, "running").await;
        x.ev(Event::Enable);
        x.sync().await;
        assert_child_started(&x);
    }

    /// Ребёнок `t-aaaaaa` через поднятое устройство родителя `OpkgTun4` с `conf`.
    async fn child(parent: &TunnelId, parent_conf: &str) -> Fx {
        let mut x = fx(Be::K, "disabled", None, |_| {}).await;
        x.iface("OpkgTun4", "par [awgm:t-bbbbbb]", parent_conf);
        x.dev("opkgtun4", "amneziawg");
        let p = parent.clone();
        // Запись ребёнка уже есть — `wan` правкой (родитель создаётся первым).
        x.owned(move |d, id| {
            record::create(d, p.clone(), sample("par"), 1)?;
            record::set_enabled(d, &p, true)?;
            record::set_link(d, &p, Some(Link::from_system(Backend::Kernel, "OpkgTun4".into(), "opkgtun4".into())))?;
            let e = record::TunnelEdit { wan: Some(WanRef::Tunnel(p.clone())), ..record::TunnelEdit::default() };
            record::edit(d, id, e)
        })
        .await;
        x.go();
        x
    }

    fn assert_child_started(x: &Fx) {
        assert_eq!(x.reason(), None, "{:?}", x.lines());
        assert_eq!(x.ups(), [true]);
        assert!(has(&x.lines(), "route replace 192.0.2.1/32 dev opkgtun4"), "{:?}", x.lines());
        assert_eq!(x.mem().active_wan, None);
    }

    // --- Наблюдение ---

    fn now_unix() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
    }

    fn peer(hs: Option<u64>, rx: u64, tx: u64) -> PeerStat {
        PeerStat { public_key: [1; 32], endpoint: None, last_handshake: hs, rx, tx }
    }

    /// Наблюдение без задачи: память пуста.
    async fn obs(x: &Fx) -> State {
        observe(&x.w, &x.id, &x.t(), &Mem::default()).await.state
    }

    // Мутация: `External` только при устройстве amneziawg → красный (kernel с `tun`).
    #[tokio::test]
    async fn tunnels_state_is_observation() {
        let x = fx(Be::N, "disabled", None, |_| {}).await;
        let refresh = |conf: &str| {
            x.conf(conf);
            x.w.ndms.ifaces().mark_dirty();
        };
        assert_eq!(obs(&x).await, State::Stopped);
        refresh("running");
        assert_eq!(obs(&x).await, State::Starting);
        x.wg.set(Be::N.kernel(), vec![peer(Some(now_unix() - 10), 1, 2)]);
        assert_eq!(obs(&x).await, State::Running);
        x.wg.set(Be::N.kernel(), vec![peer(Some(now_unix() - 200), 1, 2)]);
        assert_eq!(obs(&x).await, State::Starting);
        refresh("disabled");
        assert_eq!(obs(&x).await, State::Stopped);
        refresh("running");
        x.intent(false).await;
        assert_eq!(obs(&x).await, State::External);

        // kernel: `conf running` над `tun` — не поднят; при `!enabled` — `External` (N6).
        let x = fx(Be::K, "running", Some("tun"), |_| {}).await;
        assert_eq!(obs(&x).await, State::Stopped);
        x.intent(false).await;
        assert_eq!(obs(&x).await, State::External);
        let x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        assert_eq!(obs(&x).await, State::Starting);
    }

    // Мутация: отказ списка даёт прежнее состояние, а не `Error(Ndms)` → красный.
    #[tokio::test]
    async fn tunnels_r19_ndms_silent_error_is_computed_not_stored() {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.go();
        assert_eq!(x.observed().await, State::Starting);
        x.f.rule("", Reply::FailList);
        x.w.ndms.ifaces().mark_dirty();
        assert!(matches!(x.observed().await, State::Error(Reason::Ndms(_))), "{:?}", x.observed().await);
        assert_eq!(x.reason(), None);
        x.f.clear_rules();
        assert_eq!(x.observed().await, State::Starting);
        assert_eq!(x.reason(), None);
    }

    #[tokio::test]
    async fn tunnels_observe_wg_error_is_not_state_error() {
        // У фейка нет устройства — `WgError::NoDevice`.
        let x = fx(Be::N, "running", None, |_| {}).await;
        let o = observe(&x.w, &x.id, &x.t(), &Mem::default()).await;
        assert_eq!((o.state, o.handshake, o.rx, o.tx), (State::Starting, None, 0, 0));
        // nativewg — сумма по пирам, рукопожатие — последнее.
        x.wg.set(Be::N.kernel(), vec![peer(Some(5), 10, 20), peer(Some(7), 1, 2)]);
        let o = observe(&x.w, &x.id, &x.t(), &Mem::default()).await;
        assert_eq!((o.handshake, o.rx, o.tx), (Some(7), 11, 22));
        // kernel — счётчики устройства.
        let x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        let st = x.w.sysfs.join("opkgtun3").join("statistics");
        std::fs::create_dir_all(&st).unwrap();
        std::fs::write(st.join("rx_bytes"), "100\n").unwrap();
        std::fs::write(st.join("tx_bytes"), "200\n").unwrap();
        let o = observe(&x.w, &x.id, &x.t(), &Mem::default()).await;
        assert_eq!((o.state, o.handshake, o.rx, o.tx), (State::Starting, None, 100, 200));
    }

    #[tokio::test]
    async fn tunnels_observe_active_wan_from_route_after_restart() {
        let x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        x.owned(|d, id| {
            let r = EndpointRoute { ip: "192.0.2.1".parse().unwrap(), dev: "ppp0".into(), wan: Some("PPPoE0".into()), guard: false };
            record::set_endpoint_route(d, id, Some(r))
        })
        .await;
        let o = observe(&x.w, &x.id, &x.t(), &Mem::default()).await;
        assert_eq!(o.active_wan.as_deref(), Some("PPPoE0"));
        let mem = Mem { active_wan: Some("ISP2".into()), ..Mem::default() };
        assert_eq!(observe(&x.w, &x.id, &x.t(), &mem).await.active_wan.as_deref(), Some("ISP2"));
        // nativewg: явная привязка — её id; `Auto` — неизвестен.
        let x = fx(Be::N, "running", None, |c| c.wan = WanRef::Iface("PPPoE0".into())).await;
        assert_eq!(observe(&x.w, &x.id, &x.t(), &Mem::default()).await.active_wan.as_deref(), Some("PPPoE0"));
        let x = fx(Be::N, "running", None, |_| {}).await;
        assert_eq!(observe(&x.w, &x.id, &x.t(), &Mem::default()).await.active_wan, None);
    }

    // --- Жизнь задачи ---

    #[tokio::test]
    async fn tunnels_task_ends_when_record_gone() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.go();
        x.owned(record::remove).await;
        x.ev(Event::Enable);
        until(|| x.closed()).await;
        assert_eq!(x.sent(), (0, 0));
    }

    #[tokio::test]
    async fn tunnels_delete_replies_and_ends() {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.go();
        let (tx, rx) = oneshot::channel();
        x.ev(Event::Delete(tx));
        assert_eq!(rx.await.unwrap(), Ok(()));
        until(|| x.closed()).await;
        assert!(x.posts().iter().any(|p| p == &json!({"interface": {"Wireguard2": {"no": true}}})), "{:?}", x.posts());
    }

    // Ревью I1 (B14): предпроверки задачи — по карте, хуки и `World` в списки не
    // превращаются. Мутация: `confirm_all` вместо `snapshot` → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b14_prechecks_read_map_not_list() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
            x.dns(&[]);
            x.go();
            x.ev(Event::Enable);
            x.sync().await;
            assert!(matches!(x.reason(), Some(Reason::Dns(_))));
            let gets = x.f.gets("/rci/show/interface");
            for (n, (_, h)) in be.burst(12..=18, 111..=113).into_iter().enumerate() {
                x.ev(Event::Hook(h));
                x.ev(Event::World);
                if n % 2 == 0 {
                    x.sync().await;
                }
            }
            x.sync().await;
            assert!(x.dns_calls() > 3, "{be:?}: повторов не было");
            assert_eq!(x.f.gets("/rci/show/interface"), gets, "{be:?}");
        }
    }

    // Хук создания/сноса чужого интерфейса метит карту грязной: предпроверки всех задач
    // делят один список. Мутация: `confirm_all` → по списку на задачу, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b14_dirty_map_one_shared_list() {
        let mut x = fx(Be::N, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        x.dns(&[]);
        let other: TunnelId = PARENT.parse().unwrap();
        let o = other.clone();
        x.owned(move |d, _| {
            let mut c = sample("other");
            c.backend = Backend::NativeWg;
            c.peer.endpoint = format!("{HOST}:51820");
            record::create(d, o.clone(), c, 1)?;
            record::set_enabled(d, &o, true)
        })
        .await;
        x.go();
        let (tx, _rx) = mpsc::unbounded_channel();
        let second = spawn(other, x.w.clone(), x.wan.clone(), tx);
        let sync2 = || async {
            let (t, r) = oneshot::channel();
            second.events.send(Event::Probe(t)).unwrap();
            r.await.unwrap();
        };
        x.ev(Event::Enable);
        second.events.send(Event::Enable).unwrap();
        x.sync().await;
        sync2().await;
        assert!(matches!(second.mem.borrow().reason, Some(Reason::Dns(_))));
        for kind in [HookKind::IfCreated, HookKind::IfDestroyed] {
            let gets = x.f.gets("/rci/show/interface");
            let calls = x.dns_calls();
            let h = Hook { kind, id: "Other9".into(), system_name: "eth9".into(), layer: String::new(), level: String::new(), address: String::new() };
            x.w.ndms.ifaces().apply(h);
            for _ in 0..3 {
                x.ev(Event::World);
                second.events.send(Event::World).unwrap();
                x.sync().await;
                sync2().await;
            }
            assert_eq!(x.dns_calls(), calls + 6, "{kind:?}: повторы шли");
            assert!(x.f.gets("/rci/show/interface") <= gets + 1, "{kind:?}");
        }
    }

    // Решение ревью: `link` сменился до уборки — `forget_link` не трогает ничего.
    // Мутация: без сверки `link` с id снесённой → красный.
    #[tokio::test]
    async fn tunnels_b21_forget_checks_link_still_destroyed_id() {
        for be in [Be::K, Be::N] {
            let x = fx(be, "running", Some("amneziawg"), |_| {}).await;
            leftovers(&x).await;
            let r = match be {
                Be::K => kernel::forget_link(&x.w, &x.id, "OpkgTun9").await,
                Be::N => native::forget_link(&x.w, &x.id, "Wireguard9").await,
            };
            assert_eq!((r.result, r.sent), (Ok(()), Sent::default()), "{be:?}");
            let t = x.t();
            assert!(t.link().is_some() && t.endpoint_route().is_some() && !t.dns_set().is_empty(), "{be:?}");
            assert_eq!(x.sent(), (0, 0));
        }
    }

    fn own_route() -> EndpointRoute {
        EndpointRoute { ip: "192.0.2.1".parse().unwrap(), dev: "ppp0".into(), wan: Some("PPPoE0".into()), guard: false }
    }

    async fn leftovers(x: &Fx) {
        x.owned(|d, id| {
            record::set_endpoint_route(d, id, Some(own_route()))?;
            record::set_dns(d, id, vec!["1.1.1.1".parse().unwrap()])
        })
        .await;
    }

    // Ревью I2: `link` нет (потерян), а маршрут и серверы имён в `owned` — `Disable` и
    // `Delete` их снимают; тот же IP другим туннелем в другое устройство потом ставится.
    // Мутация: `stop`/`remove` при `link == None` без `release` → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i2_link_none_stop_and_delete_release_own() {
        let del = format!("{IP} route del 192.0.2.1/32 dev ppp0 proto boot");
        for disable in [true, false] {
            let mut x = fx(Be::K, "disabled", None, |_| {}).await;
            x.owned(|d, id| record::set_link(d, id, None)).await;
            leftovers(&x).await;
            x.go();
            if disable {
                x.intent(false).await;
                x.ev(Event::Disable);
                x.sync().await;
            } else {
                let (tx, rx) = oneshot::channel();
                x.ev(Event::Delete(tx));
                assert_eq!(rx.await.unwrap(), Ok(()));
            }
            assert_eq!(x.lines(), [del.as_str()], "disable={disable}");
            assert_eq!(x.posts(), Vec::<Value>::new());
            assert!(x.t().endpoint_route().is_none() && x.t().dns_set().is_empty());
            // Другой туннель к тому же IP через другое устройство — без `Conflict`.
            let snap = x.w.store.get();
            let held: Vec<&EndpointRoute> = snap.tunnels.iter().filter_map(|(_, t)| t.endpoint_route()).collect();
            let r = route::set(&*x.w.run, "192.0.2.1".parse().unwrap(), "ISP2", "eth9", None, "opkgtun4", &held).await;
            assert!(r.is_ok(), "{r:?}");
        }
        // nativewg без `link`: набор серверов имён забывается, команд нет.
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.owned(|d, id| {
            record::set_link(d, id, None)?;
            record::set_dns(d, id, vec!["1.1.1.1".parse().unwrap()])
        })
        .await;
        x.go();
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        assert_eq!(x.sent(), (0, 0));
        assert!(x.t().dns_set().is_empty());
    }

    // B21 (решение ревью): своё убирается до снятия `link`, в NDMS — ни одной команды,
    // намерение прежнее. Мутация: только `set_link(None)` → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b21_destroy_releases_own_before_link() {
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        leftovers(&x).await;
        x.go();
        x.f.drop_iface(Be::K.ndms());
        x.ev(Event::Hook(Hook {
            kind: HookKind::IfDestroyed,
            id: Be::K.ndms().into(),
            system_name: Be::K.kernel().into(),
            layer: String::new(),
            level: String::new(),
            address: String::new(),
        }));
        x.sync().await;
        let lines = x.lines();
        assert!(has(&lines, "route del 192.0.2.1/32 dev ppp0") && has(&lines, "link del dev opkgtun3"), "{lines:?}");
        assert!(!has(&lines, "tuntap"), "{lines:?}");
        assert_eq!(x.posts(), Vec::<Value>::new());
        let t = x.t();
        assert!(t.link().is_none() && t.endpoint_route().is_none() && t.dns_set().is_empty());
        assert!(t.enabled());
        assert_eq!(x.reason(), Some(Reason::RemovedExternally));
    }

    // Решение ревью: `Disable` по чужой записи — без команд, `Stopped`, одна W. Мутация:
    // `Foreign` как обычный отказ → `Error`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_disable_foreign_record_is_stopped_with_w() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.iface(Be::N.ndms(), "Home VPN", "disabled");
        x.go();
        x.intent(false).await;
        crate::log::take_lines();
        x.ev(Event::Disable);
        x.sync().await;
        assert_eq!(x.sent(), (0, 0));
        assert_eq!(x.reason(), None);
        assert_eq!(x.observed().await, State::Stopped);
        let w: Vec<String> = crate::log::take_lines().into_iter().filter(|l| l.starts_with("W ") && l.contains("не наша")).collect();
        assert_eq!(w.len(), 1, "{w:?}");
    }

    // Решение ревью: батч старта без ответа (`up` мог примениться) — тоже гасится.
    // Мутация: только `Rejected` → серверы имён остаются, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_partial_start_batch_no_reply_is_stopped() {
        let mut x = fx(Be::N, "disabled", None, |c| c.interface.dns = vec!["1.1.1.1".parse().unwrap()]).await;
        x.f.rule("\"up\":true", Reply::Transport);
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        let ns_no = json!({"ip": {"name-server": {"address": "1.1.1.1", "interface": "Wireguard2", "no": true}}});
        assert!(x.posts().contains(&ns_no), "{:?}", x.posts());
        assert!(x.t().dns_set().is_empty());
    }

    // CARRY задачи 11: батч старта отвергнут до `up`, а `up` принят — запись гасится,
    // причина — отказ. Мутация: без остановки → `up:false` нет, красный.
    #[tokio::test]
    async fn tunnels_partial_start_batch_is_stopped() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.f.rule("\"mask\"", Reply::Status("bad address"));
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!(x.ups(), [true, false]);
        assert!(matches!(x.reason(), Some(Reason::Rejected(ref m)) if m.contains("bad address")), "{:?}", x.reason());
        assert!(!x.notice_up());
    }

    // --- Своё окно, `Settle`, переключатель не от нас (задача 13) ---

    /// Хуки захвата по записи `from`, переименованные в свою запись.
    fn cap(lines: std::ops::RangeInclusive<usize>, from: &str, be: Be) -> Vec<(Duration, Hook)> {
        hookcap(lines, Some((from, be.ndms(), be.kernel())))
    }

    /// Строки журнала уровня `level` с подстрокой.
    fn logged(level: &str, pat: &str) -> Vec<String> {
        crate::log::take_lines().into_iter().filter(|l| l.starts_with(level) && l.contains(pat)).collect()
    }

    const NOT_US_UP: &str = "поднят не нами";
    const NOT_US_DOWN: &str = "выключен не нами";

    impl Fx {
        /// Сведён и подтверждён: `Enable`, хук `conf running`, конец окна (`Settle`: `Agreed`).
        async fn settled(&mut self) {
            self.converge().await;
            let hs = match self.be {
                Be::N => cap(11..=11, "Wireguard2", Be::N),
                Be::K => cap(110..=110, "OpkgTun0", Be::K),
            };
            self.hooks(hs, true).await;
            tokio::time::sleep(OWN_WINDOW + Duration::from_secs(1)).await;
            self.sync().await;
            assert_eq!(self.reason(), None);
        }

        /// Пачка «выключено» стенда (строки 20–23 / 114–117), список отражает.
        async fn disabled_burst(&self) {
            self.hooks(self.be.burst(20..=23, 114..=117), true).await;
        }

        /// Конец своего окна прошёл, `Settle` разобран.
        async fn after_window(&self) {
            tokio::time::sleep(OWN_WINDOW + Duration::from_secs(1)).await;
            self.sync().await;
        }

        fn gets(&self) -> usize {
            self.f.gets("/rci/show/interface")
        }

        fn kmod_gone(&self) {
            std::fs::remove_dir_all(self.w.kmod.sys_module.join(crate::sys::kmod::MODULE)).unwrap();
        }
    }

    // Мутации: убрать строку 5 `settle` → `ExternalDown`; подтверждение только по намерению.
    #[tokio::test(start_paused = true)]
    async fn tunnels_n1_suspend_then_insmod_fails_keeps_intent_and_reason() {
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        x.go();
        let (tx, rx) = oneshot::channel();
        x.ev(Event::Suspend(tx));
        assert_eq!(rx.await.unwrap(), Ok(()));
        x.disabled_burst().await;
        x.kmod_gone();
        x.ev(Event::KmodLoaded);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::NoModule(_))), "{:?}", x.reason());
        x.after_window().await;
        tokio::time::sleep(Duration::from_secs(3600)).await;
        x.sync().await;
        assert!(x.t().enabled());
        assert!(matches!(x.reason(), Some(Reason::NoModule(_))), "{:?}", x.reason());
    }

    // kernel-старт: шаг 3 послал `down`, батч шага 4 отвергнут, `up` не ушёл. Мутация: без
    // строки 5 `settle` → `NotApplied`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_n1_kernel_start_down_then_wan_down_keeps_reason() {
        let mut x = fx(Be::K, "running", Some("tun"), |_| {}).await;
        x.f.rule("\"mask\"", Reply::Status("bad address"));
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!(x.ups(), [false]);
        assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
        x.after_window().await;
        assert!(x.t().enabled());
        assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
        assert_eq!(x.ups(), [false]);
    }

    // Мутация: `Agreed` не подтверждает → `NotApplied` → намерение остаётся, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_n1_lost_confirm_hook_then_user_disables_in_webui() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "disabled", None, |_| {}).await;
            x.converge().await;
            // Хук подтверждения потерян; конец окна — проба `running`.
            x.after_window().await;
            assert_eq!(x.reason(), None);
            tokio::time::sleep(Duration::from_secs(3600)).await;
            let posts = x.posts().len();
            crate::log::take_lines();
            x.disabled_burst().await;
            tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
            x.sync().await;
            assert!(!x.t().enabled(), "{be:?}");
            assert_eq!(x.posts().len(), posts, "{be:?}: {:?}", x.posts());
            assert_eq!(logged("I ", NOT_US_DOWN).len(), 1, "{be:?}");
        }
    }

    // Мутация: `conf running` не сбрасывает встречный хук → `ExternalDown`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_t1_bounce_in_window_then_probe_fails_keeps_intent() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "disabled", None, |_| {}).await;
            x.converge().await;
            let posts = x.posts().len();
            x.hooks(cap(11..=11, "Wireguard2", be), true).await;
            // Отскок (B20): строки 23 и 27 с их задержками.
            x.hooks(cap(23..=27, "Wireguard2", be), true).await;
            x.f.rule("", Reply::FailList);
            x.after_window().await;
            assert!(x.t().enabled(), "{be:?}");
            assert_eq!(x.posts().len(), posts, "{be:?}");
        }
    }

    // Мутация: поколение только при `updown` → окна без `up`/`down` не разбираются, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_t2_window_without_updown_still_settles() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "disabled", Some("amneziawg"), |_| {}).await;
            *x.wan.lock().unwrap() = WanModel::default();
            x.go();
            x.ev(Event::Enable);
            x.sync().await;
            assert_eq!((x.reason(), x.sent()), (Some(Reason::WanDown), (0, 0)));
            // Интерфейс поднялся (NDMS), затем WAN: приём работающего без `up`/`down`.
            x.hooks(cap(11..=11, "Wireguard2", be), true).await;
            x.wan.lock().unwrap().update(&map_from_fixture(KN1810), &BTreeSet::new(), &|_| Some("eth3".into()));
            x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
            x.sync().await;
            let t0 = Instant::now();
            assert_eq!(x.reason(), None, "{be:?}");
            assert!(x.ups().is_empty(), "{be:?}: {:?}", x.posts());
            if be == Be::K {
                assert!(has(&x.lines(), "syncconf"), "{:?}", x.lines());
            } else {
                assert!(!x.posts().is_empty());
            }
            let (posts, gets) = (x.posts().len(), x.gets());
            tokio::time::sleep(Duration::from_secs(10)).await;
            x.disabled_burst().await;
            tokio::time::sleep_until(t0 + OWN_WINDOW - Duration::from_secs(1)).await;
            x.sync().await;
            assert_eq!(x.gets(), gets, "{be:?}");
            assert!(x.t().enabled());
            tokio::time::sleep_until(t0 + OWN_WINDOW + Duration::from_secs(1)).await;
            x.sync().await;
            assert_eq!(x.gets(), gets + 1, "{be:?}");
            assert!(!x.t().enabled(), "{be:?}");
            assert_eq!(x.posts().len(), posts);
        }
    }

    // Мутация: строка 1 `conf_hook` и для ушедшей команды → W нет, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_t3_external_up_after_external_down_logs_w() {
        for via_stop in [false, true] {
            let mut x = fx(Be::N, "disabled", None, |_| {}).await;
            x.settled().await;
            let posts = x.posts().len();
            x.disabled_burst().await;
            if via_stop {
                // «Стоп» по уже выключенной: `down` не уходит.
                x.intent(false).await;
                x.ev(Event::Disable);
                x.sync().await;
            }
            tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
            x.sync().await;
            assert!(!x.t().enabled(), "via_stop={via_stop}");
            crate::log::take_lines();
            x.hooks(cap(11..=18, "Wireguard2", Be::N), true).await;
            x.after_window().await;
            x.ev(Event::World);
            x.sync().await;
            assert_eq!(logged("W ", NOT_US_UP).len(), 1, "via_stop={via_stop}");
            assert_eq!(x.observed().await, State::External);
            assert_eq!(x.posts().len(), posts, "via_stop={via_stop}: {:?}", x.posts());
        }
    }

    // Мутация: без строки 5 `settle` → `ExternalDown`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_t5_failed_delete_is_not_external_down() {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.f.rule(r#"{"interface":{"Wireguard2":{"no":true}}}"#, Reply::Transport);
        x.go();
        crate::log::take_lines();
        let (tx, rx) = oneshot::channel();
        x.ev(Event::Delete(tx));
        assert!(rx.await.unwrap().is_err());
        assert_eq!(x.ups(), [false]);
        x.disabled_burst().await;
        x.after_window().await;
        assert!(x.t().enabled());
        assert!(logged("I ", NOT_US_DOWN).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_t5_import_raising_interface_is_not_external_up() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.f.drop_iface(Be::N.ndms());
        x.f.rule("\"import\"", Reply::Imported { created: "Wireguard2", intersects: "" });
        x.owned(|d, id| {
            record::set_link(d, id, None)?;
            record::set_enabled(d, id, false)
        })
        .await;
        x.go();
        crate::log::take_lines();
        x.ev(Event::Created);
        // Хук `ifcreated` на POST импорта — подтверждение создания (контракт фасада).
        until(|| x.posts().iter().any(|p| p.to_string().contains("\"import\""))).await;
        let line = "type=ifcreated&id=Wireguard2&system_name=nwg2&layer=&level=&address=&t=0.00\n";
        let spool = x._d.join("spool").join(crate::ndms::hooks::SPOOL_FILE);
        std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(spool).unwrap(), line.as_bytes()).unwrap();
        x.sync().await;
        assert_eq!(x.reason(), None);
        assert!(x.t().link().is_some());
        // Импорт поднял запись, затем её гасит наш `down`.
        x.hooks(cap(11..=11, "Wireguard2", Be::N), true).await;
        x.hooks(cap(23..=23, "Wireguard2", Be::N), true).await;
        x.after_window().await;
        assert!(logged("W ", NOT_US_UP).is_empty());
    }

    // Ревью T7 с решением ревью задачи 12: недонастроенный батч nativewg гасится, и `cmd` —
    // этот `down`; хук его подтверждения причину `Rejected` не снимает. kernel: `down`
    // шага 3 подтверждён, причина `Ndms` от батча шага 4 — не от команды, остаётся.
    // Мутация: `Confirmed` снимает любую причину / любую `Ndms` → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_t7_confirm_keeps_reason_of_other_batch_item() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.f.rule("\"mask\"", Reply::Status("bad address"));
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!(x.ups(), [true, false]);
        x.hooks(cap(23..=23, "Wireguard2", Be::N), true).await;
        assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());

        let mut x = fx(Be::K, "running", Some("tun"), |_| {}).await;
        x.f.rule("\"global\"", Reply::Transport);
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!(x.ups(), [false]);
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        x.disabled_burst().await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    }

    // Мутация: отклонённый `down` становится `cmd` → `NotApplied`, повтор, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_t4_rejected_stop_does_not_become_cmd() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.settled().await;
        x.f.rule("\"up\":false", Reply::Status("busy"));
        x.intent(false).await;
        crate::log::take_lines();
        let t0 = Instant::now();
        x.ev(Event::Disable);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Rejected(_))));
        let posts = x.posts().len();
        x.after_window().await;
        assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
        tokio::time::sleep_until(t0 + Duration::from_secs(50)).await;
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(x.posts().len(), posts);
        // Поднят нашей командой — не «не нами».
        assert!(logged("W ", NOT_US_UP).is_empty());
    }

    // Мутация: подтверждённая команда причину `Ndms` не снимает → второй `up:false`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_n4_confirmed_stop_clears_ndms_reason() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.settled().await;
        x.f.rule("\"up\":false", Reply::Transport);
        x.intent(false).await;
        let t0 = Instant::now();
        x.ev(Event::Disable);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        let posts = x.posts().len();
        x.disabled_burst().await;
        assert_eq!(x.reason(), None);
        crate::log::take_lines();
        x.hooks(cap(68..=73, "Wireguard1", Be::N), true).await;
        tokio::time::sleep_until(t0 + Duration::from_secs(50)).await;
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(x.posts().len(), posts, "{:?}", x.posts());
        assert_eq!(logged("W ", NOT_US_UP).len(), 1);
    }

    /// F1023: после нашей остановки — подъём не нами из записи стенда (`lines` записи
    /// `Wireguard1`), фейк показывает `running` с 4-й секунды.
    async fn f1023(be: Be, lines: std::ops::RangeInclusive<usize>) {
        let mut x = fx(be, "disabled", None, |_| {}).await;
        x.settled().await;
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        assert_eq!(x.ups(), [true, false], "{be:?}");
        let (posts, cmds) = x.sent();
        crate::log::take_lines();
        let t0 = Instant::now();
        let mut shown = false;
        for (at, h) in cap(lines, "Wireguard1", be) {
            tokio::time::sleep_until(t0 + at).await;
            if !shown && at >= Duration::from_secs(4) {
                x.conf("running");
                shown = true;
            }
            x.w.ndms.ifaces().apply(h.clone());
            x.ev(Event::Hook(h));
            x.sync().await;
            assert!(!x.t().enabled(), "{be:?}");
        }
        x.after_window().await;
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(x.sent(), (posts, cmds), "{be:?}: {:?} {:?}", x.posts(), x.lines());
        assert!(!x.t().enabled(), "{be:?}");
        assert_eq!(logged("W ", NOT_US_UP).len(), 1, "{be:?}");
        assert_eq!(x.observed().await, State::External, "{be:?}");
    }

    // Мутации: (а) шаг `stop` на `pending`-хук; (б) `set_enabled(true)` в конце окна.
    #[tokio::test(start_paused = true)]
    async fn tunnels_f1023_capture_external_up_after_our_stop() {
        for be in [Be::K, Be::N] {
            f1023(be, 64..=73).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_f1023_second_capture_same_result() {
        for be in [Be::K, Be::N] {
            f1023(be, 76..=90).await;
        }
    }

    // Мутация: `ExternalUp` без W → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r5_external_up_outside_window_no_action_one_w() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.intent(false).await;
        x.go();
        crate::log::take_lines();
        x.hooks(cap(11..=18, "Wireguard2", Be::N), true).await;
        x.after_window().await;
        assert_eq!(x.sent(), (0, 0));
        assert!(!x.t().enabled());
        assert_eq!(logged("W ", NOT_US_UP).len(), 1);
        assert_eq!(x.observed().await, State::External);
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_r5_each_external_up_logs_once() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.intent(false).await;
        x.go();
        crate::log::take_lines();
        x.hooks(cap(11..=18, "Wireguard2", Be::N), true).await;
        x.hooks(cap(20..=23, "Wireguard2", Be::N), true).await;
        x.hooks(cap(11..=18, "Wireguard2", Be::N), true).await;
        assert_eq!(logged("W ", NOT_US_UP).len(), 2);

        // Подъём с потерянным хуком находит `Settle` в конце окна нашей остановки.
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.go();
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        x.disabled_burst().await;
        crate::log::take_lines();
        x.conf("running");
        x.after_window().await;
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(logged("W ", NOT_US_UP).len(), 1);
        assert_eq!(x.ups(), [false]);
    }

    // Мутация: проба сразу (без `CONF_SETTLE`) / без пробы → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_c1_external_disable_settles_to_intent_off() {
        for be in [Be::K, Be::N] {
            for dirty in [false, true] {
                let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
                x.go();
                if dirty {
                    x.w.ndms.ifaces().mark_dirty();
                }
                crate::log::take_lines();
                // Последний хук пачки — `conf disabled`.
                x.disabled_burst().await;
                let at = Instant::now();
                let reqs = x.f.requests().len();
                tokio::time::sleep_until(at + CONF_SETTLE - Duration::from_millis(100)).await;
                x.sync().await;
                assert_eq!(x.f.requests().len(), reqs, "{be:?} dirty={dirty}");
                assert!(x.t().enabled());
                tokio::time::sleep_until(at + CONF_SETTLE + Duration::from_millis(100)).await;
                x.sync().await;
                let new: Vec<Req> = x.f.requests()[reqs..].to_vec();
                assert_eq!(new.len(), 1, "{be:?} dirty={dirty}: {new:?}");
                assert_eq!(new[0].method, "GET");
                assert!(!x.t().enabled(), "{be:?} dirty={dirty}");
                assert_eq!(logged("I ", NOT_US_DOWN).len(), 1);
                assert_eq!(x.sent(), (0, 0));
            }
        }
    }

    // Мутация: выключение по хуку без пробы → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b20_interface_bounce_keeps_intent() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
            x.go();
            // Строки 20–34: NDMS поднял сам.
            x.hooks(cap(20..=34, "Wireguard2", be), true).await;
            tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
            x.sync().await;
            assert!(x.t().enabled(), "{be:?}");
            assert_eq!(x.sent(), (0, 0));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_b20_bounce_inside_own_window_absorbed() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.converge().await;
        let t0 = Instant::now();
        let gets = x.gets();
        x.hooks(cap(23..=27, "Wireguard2", Be::N), true).await;
        tokio::time::sleep_until(t0 + OWN_WINDOW - Duration::from_secs(1)).await;
        x.sync().await;
        assert_eq!(x.gets(), gets);
        x.after_window().await;
        assert_eq!(x.gets(), gets + 1);
        assert!(x.t().enabled());
        assert_eq!(x.reason(), None);
    }

    // Мутация: `Rejected` отказанной остановки заменяется пробой / `up:true` от нас → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_c2_failed_stop_plus_window_keeps_intent_off() {
        for (reply, not_stopped) in [(Reply::Status("busy"), false), (Reply::Transport, true)] {
            let mut x = fx(Be::N, "disabled", None, |_| {}).await;
            x.settled().await;
            x.f.rule("\"up\":false", reply);
            x.intent(false).await;
            crate::log::take_lines();
            x.ev(Event::Disable);
            x.sync().await;
            x.after_window().await;
            assert!(!x.t().enabled());
            let r = x.observed().await;
            if not_stopped {
                assert!(matches!(&r, State::Error(Reason::Ndms(m)) if m.contains("не остановился")), "{r:?}");
            } else {
                assert!(matches!(r, State::Error(Reason::Rejected(_))), "{r:?}");
            }
            assert_eq!(x.ups(), [true, false]);
            assert!(logged("W ", NOT_US_UP).is_empty());
        }
    }

    // Мутация: `NotApplied` не ставит причину → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_c2_up_not_applied_is_error_intent_on() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.f.rule("\"up\":true", Reply::Raw("{}"));
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!(x.reason(), None);
        x.after_window().await;
        assert!(x.t().enabled());
        assert!(matches!(x.reason(), Some(Reason::Ndms(ref m)) if m.contains("не поднялся")), "{:?}", x.reason());
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_c2_stop_not_applied_is_error() {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.f.rule("\"up\":false", Reply::Raw("{}"));
        x.go();
        x.intent(false).await;
        crate::log::take_lines();
        x.ev(Event::Disable);
        x.sync().await;
        x.after_window().await;
        assert!(!x.t().enabled());
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        assert!(logged("W ", NOT_US_UP).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_b20_probe_error_edge_stands_only_for_confirmed_down() {
        // Подтверждённый подъём + встречный хук, проба упала → «грань в силе».
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.settled().await;
        x.f.rule("", Reply::FailList);
        x.disabled_burst().await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(!x.t().enabled());
        // Без встречного хука — ничего.
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.converge().await;
        x.hooks(cap(11..=11, "Wireguard2", Be::N), true).await;
        x.f.rule("", Reply::FailList);
        x.after_window().await;
        assert!(x.t().enabled());
        // Намерение «выключен» — ничего.
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.go();
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        x.disabled_burst().await;
        x.f.rule("", Reply::FailList);
        crate::log::take_lines();
        x.after_window().await;
        assert!(!x.t().enabled());
        // Только W отказа пробы (ревью I2): ни «не нами», ни записи намерения.
        let lines = logged("", "t-aaaaaa");
        assert!(lines.iter().all(|l| l.starts_with("W ") && l.contains("проба")), "{lines:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_b20_stale_settle_generation_dropped() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.converge().await;
        let t0 = Instant::now();
        tokio::time::sleep(Duration::from_secs(10)).await;
        x.intent(false).await;
        x.ev(Event::Disable);
        x.intent(true).await;
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!(x.ups(), [true, false, true]);
        let gets = x.gets();
        tokio::time::sleep_until(t0 + OWN_WINDOW + Duration::from_secs(5)).await;
        x.sync().await;
        assert_eq!(x.gets(), gets);
        tokio::time::sleep_until(t0 + Duration::from_secs(10) + OWN_WINDOW + Duration::from_secs(1)).await;
        x.sync().await;
        assert_eq!(x.gets(), gets + 1);
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_intent_write_failure_keeps_intent() {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.go();
        std::fs::create_dir(x._d.join("core.json.part")).unwrap();
        crate::log::take_lines();
        x.disabled_burst().await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(x.t().enabled());
        assert_eq!(logged("W ", "намерение").len(), 1);
        tokio::time::sleep(Duration::from_secs(3600)).await;
        x.ev(Event::World);
        x.sync().await;
        assert!(logged("W ", "").is_empty());
        assert_eq!(x.sent(), (0, 0));
    }

    // Отступления от брифа (`window.rs`, строка 6 `settle`; `external_down`): отказ старта
    // до `up` после выключения не нами — не новое выключение не нами. Мутации: без них
    // по старому встречному хуку / по пробе без `cmd` намерение снова снимается → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_reenable_after_external_down_failed_start_keeps_intent() {
        let mut x = fx(Be::K, "disabled", None, |_| {}).await;
        x.settled().await;
        x.disabled_burst().await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(!x.t().enabled());
        x.intent(true).await;
        x.f.rule("\"global\"", Reply::Transport);
        x.ev(Event::Enable);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        assert_eq!(x.ups(), [true]);
        x.after_window().await;
        assert!(x.t().enabled());
        // Проба не удалась — по старому встречному хуку тоже ничего.
        x.ev(Event::Enable);
        x.sync().await;
        x.f.rule("", Reply::FailList);
        x.after_window().await;
        assert!(x.t().enabled());
    }

    // Отступление от брифа (`external_down`): причина снимается вместе с намерением — её
    // повтор по таблице послал бы «Стоп» с командами (Р25). Мутация: причина остаётся →
    // `Wan` даёт команды, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_external_down_clears_reason_no_commands() {
        let mut x = fx(Be::K, "disabled", None, |_| {}).await;
        // Маршрут не встаёт (Р16): интерфейс поднят, причина `Kernel`.
        let other: TunnelId = PARENT.parse().unwrap();
        x.owned(move |d, _| {
            record::create(d, other.clone(), sample("other"), 1)?;
            let r = EndpointRoute { ip: "192.0.2.1".parse().unwrap(), dev: "eth9".into(), wan: None, guard: false };
            record::set_endpoint_route(d, &other, Some(r))
        })
        .await;
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
        x.hooks(cap(110..=110, "OpkgTun0", Be::K), true).await;
        x.after_window().await;
        x.disabled_burst().await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(!x.t().enabled());
        assert_eq!(x.reason(), None);
        let before = x.sent();
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        assert_eq!(x.sent(), before, "{:?}", x.lines());
    }

    // --- Ревью задачи 13 ---

    // I1: у kernel за `down` идут подмена устройства и снятие своего — обрыв `down` и хук
    // его подтверждения причину не снимают, повтор по таблице доснимает маршрут и DNS.
    // Мутация: `lost` по любому обрыву `updown` → причина снята, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i1_kernel_cut_down_keeps_reason_and_owned() {
        let mut x = fx(Be::K, "disabled", None, |c| c.interface.dns = vec!["1.1.1.1".parse().unwrap()]).await;
        x.settled().await;
        assert!(x.t().endpoint_route().is_some() && !x.t().dns_set().is_empty());
        x.f.rule("\"up\":false", Reply::Transport);
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        x.disabled_burst().await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        assert!(x.t().endpoint_route().is_some() && !x.t().dns_set().is_empty());
        x.after_window().await;
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(x.reason(), None);
        let t = x.t();
        assert!(t.endpoint_route().is_none() && t.dns_set().is_empty(), "{:?}", x.lines());
    }

    // I1: за `up` kernel ставит маршрут (шаг 10) — обрыв `up` и хук `conf running` причину
    // не снимают; повтор по таблице ставит маршрут. Мутация: `lost` у kernel → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i1_kernel_cut_up_keeps_reason() {
        let mut x = fx(Be::K, "disabled", None, |_| {}).await;
        x.f.rule("\"up\":true", Reply::Transport);
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        x.hooks(Be::K.burst(110..=113, 110..=113), true).await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        assert!(x.t().endpoint_route().is_none());
        x.f.clear_rules();
        x.after_window().await;
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(x.reason(), None);
        assert!(x.t().endpoint_route().is_some(), "{:?}", x.lines());
    }

    // I2: запись снесена не нами во время ожидания пробы — пробы нет, причина B21 и
    // намерение остаются. Мутация: `Ok(None)` / нет `link` → строка 2 → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i2_destroyed_before_settle_keeps_removed_externally() {
        for hooked in [true, false] {
            let mut x = fx(Be::N, "running", None, |_| {}).await;
            x.go();
            crate::log::take_lines();
            x.disabled_burst().await;
            x.f.drop_iface(Be::N.ndms());
            if hooked {
                x.ev(Event::Hook(Hook {
                    kind: HookKind::IfDestroyed,
                    id: Be::N.ndms().into(),
                    system_name: Be::N.kernel().into(),
                    layer: String::new(),
                    level: String::new(),
                    address: String::new(),
                }));
                x.sync().await;
                assert_eq!(x.reason(), Some(Reason::RemovedExternally));
            }
            x.after_window().await;
            assert!(x.t().enabled(), "hooked={hooked}");
            assert!(logged("I ", NOT_US_DOWN).is_empty(), "hooked={hooked}");
            if hooked {
                assert_eq!(x.reason(), Some(Reason::RemovedExternally));
            }
        }
    }

    // I3: намерение сменили после встречного хука — выключение не нами его не затирает.
    // Мутация: запись без сверки `intent_rev` → `enabled == false`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i3_enable_after_fact_not_overwritten() {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.go();
        crate::log::take_lines();
        x.disabled_burst().await;
        // «Включить» до пробы.
        x.intent(true).await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(x.t().enabled());
        assert!(logged("I ", NOT_US_DOWN).is_empty());
    }

    // M5: проба, чей срок наступил, идёт раньше очереди и под непрерывным потоком событий:
    // хуки приходят чаще, чем задача их разбирает (каждый — медленный свежий список), очередь
    // не пустеет. Вердикт пробы (`NotApplied`) виден, пока поток ещё идёт. Мутация: проба
    // только при пустой очереди (biased `select!` без проверки срока) → причины нет, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_m5_due_settle_runs_under_event_stream() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        // `up` принят, но не применён — проба в конце окна даст `NotApplied`.
        x.f.rule("\"up\":true", Reply::Raw("{}"));
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!(x.reason(), None);
        let t0 = Instant::now();
        x.f.list_delay(Duration::from_secs(3));
        let destroyed = || Hook {
            kind: HookKind::IfDestroyed,
            id: Be::N.ndms().into(),
            system_name: Be::N.kernel().into(),
            layer: String::new(),
            level: String::new(),
            address: String::new(),
        };
        let gets = x.gets();
        for i in 0..30u64 {
            tokio::time::sleep_until(t0 + Duration::from_secs(40 + i)).await;
            // Запись на месте — хук даёт только свежий список (3 с), шага нет.
            x.ev(Event::Hook(destroyed()));
            if i == 20 {
                // Поток идёт: разобрано меньше, чем прислано.
                assert!(x.gets() < gets + 21, "очередь опустела: {}", x.gets() - gets);
                assert!(
                    matches!(x.reason(), Some(Reason::Ndms(ref m)) if m.contains("не поднялся")),
                    "проба не прошла под потоком: {:?}",
                    x.reason()
                );
            }
        }
    }
}
