//! Задача туннеля: события по одному, в порядке прихода; шаг `start`/`stop` — только по
//! поводу; повтор отказа — только по событию из таблицы причин (Q3, ADR-0013), таймера
//! повтора нет. Своё окно и переключатель не от нас (задача 13) решает автомат `Window`;
//! его таймер — проба `Settle`, она команд не шлёт. Второй и последний — период проверки
//! туннеля (pingcheck B5): пробу ведёт отдельная задача, счёт — здесь.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use awgm_proto::check::{CheckCause, CheckEvent};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::AbortHandle;
use tokio::time::Instant;

use super::check::Checker;
use super::checks::{LogEntry, shown};
use super::kernel::{self, StartMode, Started, WanDev};
use super::link;
use super::native;
use super::observe::{Mem, admin_up};
use super::own::{self, Claim};
use super::probe::{Outcome, ProbeSpec};
use super::conf;
use super::reason::Reason;
use super::record::{self, Backend, Probe, RecordError, Tunnel, TunnelId, WanRef};
use super::route;
use super::wan::{WanChange, WanModel, WanWait};
use super::window::{HookVerdict, Settled, Window};
use super::world::{Report, Sent, World};
use crate::bus::Event as BusEvent;
use crate::data::CoreData;
use crate::store::Changed;
use crate::ndms::hooks::{Hook, HookKind};
use crate::ndms::forms;
use crate::ndms::ifaces::Iface;
use crate::ndms::write::tolerate_none;
use crate::sys::netdev::{self, DevKind};
use crate::sys::wgnl::{Family, PeerStat};

/// Своё окно: после шага, пославшего хоть одну команду, хуки и `World` повтором не служат —
/// собственные команды не запускают повтор самих себя (Review Focus 10).
pub const OWN_WINDOW: Duration = Duration::from_secs(45);

pub(in crate::tunnel) enum Event {
    Enable,
    Disable,
    /// Запись до правки.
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
    /// Внеочередная проба туннеля (pingcheck B20).
    CheckNow,
    Delete(oneshot::Sender<Result<(), Reason>>),
    /// Тестовая точка синхронизации: ответ — все события до неё разобраны.
    #[cfg(test)]
    Probe(oneshot::Sender<()>),
}

/// Уведомление супервизору.
pub(in crate::tunnel) enum Notice {
    Up(TunnelId),
    /// Наблюдаемое туннеля могло смениться (П2): память задачи изменилась, задача начала
    /// работу из простоя или очередь опустела после разбора — `tunnel.changed`.
    Changed(TunnelId),
    /// Порог проверки или восстановление (pingcheck B17) — `tunnel.check`. Через супервизора, как и `Changed`:
    /// порядок событий модулям — порядок отправки задачей.
    Check(TunnelId, CheckEvent),
}

/// Работа задачи: события в очереди и разбираемое (`busy` наблюдения). Переходы простой ↔
/// занята — `tunnel.changed` (П2): `busy` входит в состояние, а повод занятости бывает любой
/// (`Wan`, `ParentUp`, `World`, проба `Settle`), не только запись или свой хук.
struct Load {
    n: AtomicUsize,
    notify: mpsc::UnboundedSender<Notice>,
    id: TunnelId,
}

impl Load {
    /// Плюс одна работа; `true` — задача простаивала (переход 0→1, уведомляет вызывающий).
    /// Счёт растёт до постановки события: задача не может вычесть его раньше, чем прибавили.
    /// Уведомление о 0→1 уходит до разбора события, и его порядок с уведомлениями задачи
    /// держит только FIFO канала `notify`: «начало работы» отправлено раньше, чем задача
    /// успеет разобрать событие и прислать своё.
    fn enter(&self) -> bool {
        self.n.fetch_add(1, Ordering::SeqCst) == 0
    }

    /// `true` — работы не осталось.
    fn leave(&self) -> bool {
        self.n.fetch_sub(1, Ordering::SeqCst) == 1
    }

    fn busy(&self) -> bool {
        self.n.load(Ordering::SeqCst) > 0
    }

    fn changed(&self) {
        let _ = self.notify.send(Notice::Changed(self.id.clone()));
    }
}

/// Событие в счёте работы. Проверка туннеля — нет: она состояния туннеля не меняет. Тестовая проба —
/// тоже: ни `busy`, ни переходы простоя (П2) её не видят, иначе счёт `tunnel.changed` в тестах
/// зависел бы от проб.
fn counted(ev: &Event) -> bool {
    #[cfg(test)]
    if matches!(ev, Event::Probe(_)) {
        return false;
    }
    !matches!(ev, Event::CheckNow)
}

pub(in crate::tunnel) struct TaskHandle {
    /// Только через `send`: счёт работы не обходится (приёмка задачи 17).
    events: mpsc::UnboundedSender<Event>,
    load: Arc<Load>,
    pub mem: watch::Receiver<Mem>,
    /// Снятие задачи по границе остановки ядра (супервизор).
    pub abort: tokio::task::AbortHandle,
}

impl TaskHandle {
    /// `false` — задача кончилась.
    pub fn send(&self, ev: Event) -> bool {
        let counted = counted(&ev);
        let idle = counted && self.load.enter();
        let sent = self.events.send(ev).is_ok();
        if counted && !sent {
            // Задача кончилась: счёт назад, уведомления нет.
            self.load.leave();
        } else if idle {
            self.load.changed();
        }
        sent
    }

    #[cfg(test)]
    pub fn is_closed(&self) -> bool {
        self.events.is_closed()
    }

    /// Память для наблюдения: с признаком «задача не простаивает».
    pub fn observed_mem(&self) -> Mem {
        Mem { busy: self.load.busy(), ..self.mem.borrow().clone() }
    }
}

impl Reason {
    /// Таблица причин (Q3): повторять ли отказ по событию. `busy` — идёт своё окно. Чего
    /// в таблице нет — не повод.
    pub(in crate::tunnel) fn retry_on(&self, ev: &Event, busy: bool) -> bool {
        use Event as E;
        let outside = !busy && matches!(ev, E::World | E::Hook(_));
        match self {
            Reason::NoModule(_) => matches!(ev, E::KmodLoaded | E::Enable),
            Reason::Dns(_) => dns_retry(ev, busy),
            // `KmodLoaded` — отказ `Suspend` без ответа NDMS: перезагрузки модуля не было,
            // а остановка могла пройти наполовину; поднять обратно (финальное ревью).
            Reason::Ndms(_) | Reason::NdmsSilent => {
                outside || matches!(ev, E::Wan(_) | E::Boot | E::Enable | E::Disable | E::Edited(_) | E::KmodLoaded)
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

/// Р27: повод разрешить имя сервера заново.
fn dns_retry(ev: &Event, busy: bool) -> bool {
    use Event as E;
    match ev {
        E::World | E::Hook(_) => !busy,
        E::Wan(WanChange::Up(_) | WanChange::Addr(_)) | E::Enable | E::Edited(_) => true,
        _ => false,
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
    let load = Arc::new(Load { n: AtomicUsize::new(0), notify: notify.clone(), id: id.clone() });
    let task = Task {
        checker: Checker::new(id.clone()),
        prober: None,
        probed: mpsc::channel(1),
        checked: None,
        server_changed: false,
        id,
        w,
        wan,
        notify,
        mem: mem_tx,
        load: load.clone(),
        window: Window::default(),
        settle_at: None,
        settle_by_hooks: false,
        on_cmd: None,
        before_repair: None,
        rev: 0,
        refusal: None,
        restarting: false,
        routed: false,
    };
    let abort = tokio::spawn(task.run(rx)).abort_handle();
    TaskHandle { events, load, mem, abort }
}

struct Task {
    id: TunnelId,
    w: World,
    wan: Arc<std::sync::Mutex<WanModel>>,
    notify: mpsc::UnboundedSender<Notice>,
    mem: watch::Sender<Mem>,
    /// Счёт `TaskHandle::send`: минус один на каждое разобранное событие из очереди.
    load: Arc<Load>,
    window: Window,
    /// Срок и поколение отложенной пробы — одно ожидание: новое поколение делает прежнее
    /// устаревшим.
    settle_at: Option<(Instant, u64)>,
    /// Ожидание — встречного хука (`CONF_SETTLE`): решают хуки, списка нет (решение
    /// владельца 21.12); иначе — конец своего окна.
    settle_by_hooks: bool,
    /// Причина `Ndms` — обрыв самой команды `up` (`true`) / `down` (`false`): хук или проба
    /// с её уровнем её снимает. Отказ другого элемента шага — `None` (ревью T7).
    on_cmd: Option<bool>,
    /// Причину поставило лечение проверки; внутри — та, что была до него.
    before_repair: Option<Option<Reason>>,
    /// `intent_rev` записи на момент последнего факта, решающего о выключении не нами
    /// (шаг с командами, встречный хук строк 6–7): запись намерения — только при нём (I3).
    rev: u64,
    checker: Checker,
    /// Идёт проверка туннеля; `None` — выключена либо туннель не работает (pingcheck B3).
    prober: Option<Prober>,
    /// Итоги проб — мимо очереди событий: проба не работа (`busy`), а её
    /// отправитель не должен держать задачу живой при остановке ядра.
    probed: (mpsc::Sender<Probed>, mpsc::Receiver<Probed>),
    /// Запись, с которой начат счёт `checker`.
    checked: Option<Probe>,
    /// Сервер сменили, а проверка с тех пор не начиналась.
    server_changed: bool,
    /// Последний отказ ждущей правки: по нему — повтор, даже когда показана другая причина; он
    /// возвращается, когда причина пути снята.
    refusal: Option<Reason>,
    /// Наш перезапуск ради правки или просьба включить (`Enable`, `Boot`…) не доведены: выключенный
    /// интерфейс с живым устройством поднимаем мы. Снимает удачный старт или выключение не нами.
    restarting: bool,
    /// Этот шаг маршрут уже переставлял, удачно или нет: попытка — одна на повод.
    routed: bool,
}

/// Поколение пробы и её итог.
type Probed = (u64, Outcome);

/// Идущая проверка. Снята — летящая проба брошена, её срока никто не ждёт.
struct Prober {
    generation: u64,
    /// Проба в полёте — до разбора её итога.
    flying: Option<AbortHandle>,
    /// Начало следующей пробы.
    next: Instant,
}

impl Drop for Prober {
    fn drop(&mut self) {
        if let Some(p) = &self.flying {
            p.abort();
        }
    }
}

/// Куда ведёт маршрут до endpoint: WAN (у kernel — его устройство и адрес) или родитель.
struct Target {
    wan_id: Option<String>,
    dev: Option<(String, Option<IpAddr>)>,
    parent: Option<String>,
}

impl Target {
    fn wan(&self) -> Option<WanDev<'_>> {
        let (id, (dev, src)) = (self.wan_id.as_deref()?, self.dev.as_ref()?);
        Some(WanDev { id, dev, src: *src })
    }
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
                    let next_probe = self.prober.as_ref().filter(|p| p.flying.is_none()).map(|p| p.next);
                    let probe = async {
                        match next_probe {
                            Some(at) => tokio::time::sleep_until(at).await,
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
                            if self.load.enter() {
                                self.load.changed();
                            }
                            Event::Settle(g)
                        }
                        // Очередь пуста: итог пробы разбирается после всего, что случилось до него.
                        Some((g, o)) = self.probed.1.recv() => {
                            self.probe_done(g, o).await;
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
            let counted = counted(&ev);
            let flow = self.handle(ev, &t).await;
            let drained = counted && self.load.leave();
            if flow.is_break() {
                return;
            }
            self.sync_check().await;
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
                Some(p) if p.flying.is_none() => self.probe(),
                None if t.check().enabled => self.note(Some(self.checker.skipped(crate::unix_now()))),
                _ => {}
            },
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
                self.set_reason(Some(r.clone().err().unwrap_or_else(|| Reason::NoModule("модуль ядра перезагружается".into()))));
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

    /// Проверка идёт, пока включены она и туннель, а интерфейс поднят (pingcheck B3, B4). Карта — как
    /// есть: список ради проверки не спрашивается.
    async fn sync_check(&mut self) {
        let Ok(map) = self.w.ndms.ifaces().current().await else { return };
        let snap = self.w.store.get();
        let Some(t) = snap.tunnels.get(&self.id) else { return };
        let up = t.link().is_some_and(|l| admin_up(t, map.get(l.ndms()), &self.dev(t)));
        // Правка ждёт холодного старта — туннель работает на прежнем сервере, о новом проба не скажет.
        // Проба ещё идёт — событие правки в пути, её снимет оно (`check_edited`).
        let waits = t.restart_pending() && self.prober.is_none();
        if !(up && t.enabled() && t.check().enabled) || waits {
            self.prober = None;
            let paused = self.checker.pause(crate::unix_now());
            return self.note(paused);
        }
        if self.prober.is_none() {
            let generation = self.checker.reset(std::mem::take(&mut self.server_changed));
            self.checked = Some(t.probe());
            self.prober = Some(Prober { generation, flying: None, next: Instant::now() });
            self.probe();
            self.note(None);
        }
    }

    /// Правка сервера, адресов, пути или самой проверки: счёт — заново, проба по старой записи брошена
    /// (pingcheck П2); новую начнёт `sync_check`. `true` — правили только проверку: системе применять нечего.
    fn check_edited(&mut self, old: &Tunnel, t: &Tunnel) -> bool {
        let (check, wan) = (t.check() != old.check(), t.wan() != old.wan());
        let body = t.interface() != old.interface() || t.peer() != old.peer();
        if check || wan || body {
            self.prober = None;
            self.server_changed |= t.peer().endpoint != old.peer().endpoint;
        }
        check && !wan && !body && t.name() == old.name() && t.default_route() == old.default_route()
    }

    /// Проба с настройками записи; период — от начала предыдущей (pingcheck B5).
    fn probe(&mut self) {
        let snap = self.w.store.get();
        let (Some(p), Some(t)) = (&mut self.prober, snap.tunnels.get(&self.id)) else { return };
        p.next = Instant::now() + Duration::from_secs(t.check().interval_sec.into());
        let Some(spec) = ProbeSpec::of(t, t.check()) else { return };
        let (probe, tx, generation) = (self.w.probe.clone(), self.probed.0.clone(), p.generation);
        let run = async move {
            let o = probe.run(spec).await;
            // Приёмника нет — нет и задачи туннеля.
            let _ = tx.send((generation, o)).await;
        };
        p.flying = Some(tokio::spawn(run).abort_handle());
    }

    async fn probe_done(&mut self, generation: u64, o: Outcome) {
        let Some(p) = self.prober.as_mut().filter(|p| p.generation == generation) else { return };
        p.flying = None;
        // Интерфейс опустился, а хук ещё в пути: провал — его след, а не отказ туннеля (pingcheck B4).
        self.sync_check().await;
        if self.prober.is_none() {
            return self.load.changed();
        }
        let path_ok = o.cause != Some(CheckCause::NoLink) || self.path_ok().await;
        let Some(t) = self.still_checked() else { return };
        let before = self.checker.clone();
        let Some(step) = self.checker.result(generation, o, path_ok, crate::unix_now(), t.check().fail_threshold) else { return };
        if step.action == Some(CheckEvent::Failed) && step.entry.cause == Some(CheckCause::NoLink) {
            self.repair(&t).await;
            if self.still_checked().is_none() {
                // Этого провала не было: иначе ответ нового сервера дал бы `recovered` без `failed`.
                self.checker = before;
                self.undo_repair_reason();
                return;
            }
        }
        self.note(Some(step.entry));
        if step.action == Some(CheckEvent::Recovered) {
            self.undo_repair_reason();
        }
        if step.state_changed || step.rising || step.action.is_some() {
            self.load.changed();
        }
        if let Some(e) = step.action {
            let _ = self.notify.send(Notice::Check(self.id.clone(), e));
        }
    }

    /// Запись туннеля, если счёт — о ней. Правка ложится в хранилище раньше, чем её событие — в очередь: до
    /// него итог пробы ещё может прийти, но он о прежнем сервере. Новую проверку начнёт само событие.
    fn still_checked(&self) -> Option<Tunnel> {
        let snap = self.w.store.get();
        let t = snap.tunnels.get(&self.id)?;
        (t.enabled() && self.checked.as_ref().is_some_and(|c| *c == t.probe())).then(|| t.clone())
    }

    /// Порог без связи (pingcheck B11): адрес сервера — заново, у kernel — новый исходный порт. Интерфейс не
    /// опускается; отказ — в журнал, событие модулям уйдёт и так.
    async fn repair(&mut self, t: &Tunnel) {
        let Ok(map) = self.w.ndms.ifaces().current().await else { return };
        let was = self.mem.borrow().reason.clone();
        let earlier = self.before_repair.take();
        self.reresolve(t, &map).await;
        let now = self.mem.borrow().reason.clone();
        let new = now.as_ref().filter(|r| Some(*r) != was.as_ref());
        if let Some(r) = new {
            crate::log::warn(format_args!("туннель {}: проверка: адрес сервера не применён: {r}", self.id));
        }
        // Та же причина — от прошлой серии лечения или чужая.
        self.before_repair = if new.is_some() { earlier.or(Some(was)) } else { earlier.filter(|_| now.is_some()) };
        if t.backend() == Backend::Kernel
            && let Err(e) = kernel::renew_port(&self.w, &self.id).await.result
        {
            crate::log::warn(format_args!("туннель {}: проверка: порт не сменён: {e}", self.id));
        }
    }

    /// Связь есть, а таблица повторов причину лечения не снимет: `Kernel` ждёт WAN или правку. Чужая причина
    /// остаётся, в том числе перекрытая лечением.
    fn undo_repair_reason(&mut self) {
        if let Some(r) = self.before_repair.take() {
            self.set_reason(r);
        }
    }

    /// Здоров ли путь до сервера (pingcheck П4): есть WAN, а у туннеля через туннель родитель поднят, его
    /// последняя проба связь нашла и здоров его собственный путь. Запросов в NDMS нет.
    async fn path_ok(&self) -> bool {
        let Ok(map) = self.w.ndms.ifaces().current().await else { return false };
        let snap = self.w.store.get();
        let mut next = snap.tunnels.get(&self.id);
        // Круг из родителей возможен только в правленном руками файле.
        for _ in 0..snap.tunnels.len() {
            let Some(t) = next else { return false };
            let picked = self.wan.lock().unwrap_or_else(PoisonError::into_inner).pick(t.wan());
            match picked {
                Ok(_) => return true,
                Err(WanWait::ViaTunnel(p)) if self.parent_dev(&p, &map, false).is_some() && self.w.checks.healthy(&p) => {
                    next = snap.tunnels.get(&p);
                }
                Err(_) => return false,
            }
        }
        false
    }

    /// Состояние проверки — в книгу, `e` — в журнал и, пока есть зритель, в поток панели (pingcheck B18).
    /// Удалённого за время шага туннеля там быть не должно.
    fn note(&self, e: Option<LogEntry>) {
        let snap = self.w.store.get();
        let Some(t) = snap.tunnels.get(&self.id) else { return };
        // Проверка стоит, а запись с её начала правили: последняя проба — о прежнем сервере.
        let check = shown(&self.id, t, self.checked.as_ref().map(|c| (c, self.checker.view(t.check(), crate::unix_now()))));
        self.w.checks.set(&self.id, t.probe(), check.clone());
        let Some(e) = e else { return };
        let entry = self.w.checks.push(e);
        if self.w.bus.viewers() {
            let data = serde_json::json!({ "entry": entry, "check": check });
            self.w.bus.publish(BusEvent::Stream { name: "pingcheck".to_owned(), data });
        }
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
            self.settle_by_hooks = false;
        }
        self.show_unconfirmed();
    }

    /// Запись памяти: `f` отвечает, изменила ли она что-нибудь; изменила — `tunnel.changed`
    /// (П2). Других путей записи `mem` нет.
    fn change_mem(&mut self, f: impl FnOnce(&mut Mem) -> bool) {
        if self.mem.send_if_modified(f) {
            let _ = self.notify.send(Notice::Changed(self.id.clone()));
        }
    }

    /// Неподтверждённая наша команда — в память для наблюдения (приёмка задачи 17).
    fn show_unconfirmed(&mut self) {
        let (u, raising) = (self.window.unconfirmed(), self.window.raising());
        self.change_mem(|m| {
            let changed = m.unconfirmed != u || m.raising != raising;
            m.unconfirmed = u;
            m.raising = raising;
            changed
        });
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
        self.before_repair = None;
        self.change_mem(|m| {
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

    /// Шаг по событию: только повод запускает `start`/`stop`; у поднятого включённого —
    /// WAN, родитель, приём, страж endpoint (`running`); остальное — наблюдение.
    async fn step(&mut self, ev: &Event, t: &Tunnel) {
        self.routed = false;
        let reason = self.mem.borrow().reason.clone();
        let retry = reason.as_ref().is_some_and(|r| r.retry_on(ev, self.busy()));
        let kernel = t.backend() == Backend::Kernel;
        // Неприменённая правка (`stale`, переживает рестарт): полное применение из записи —
        // по событию таблицы причин и по поводам шага (CARRY 11/12). Это попытка: её отказ
        // шаг не держит — «Стоп» гасит, «Старт» стартует.
        // Ядро упало между запросами смены сервера: пир стоит без сетей, а старт пира не досылает
        // (B13). Признак — до применения: его отказ оставит повтор.
        let bare = matches!(ev, Event::Boot) && !kernel && t.enabled() && !t.stale() && self.live_peer(t).await.is_some_and(|p| p.allowed_ips.is_empty());
        if bare {
            crate::log::warn(format_args!("туннель {}: пир без сетей — применяю запись заново", self.id));
            self.set_stale(true).await;
        }
        let reapplied = (t.stale() || bare)
            && (retry || matches!(ev, Event::Enable | Event::Disable | Event::Boot | Event::Edited(_) | Event::KmodLoaded))
            && !self.external(t).await
            && match self.reapply(t).await {
                Ok(()) => true,
                Err(r) => {
                    crate::log::warn(format_args!("туннель {}: запись не применена заново: {r}", self.id));
                    self.set_reason(Some(r));
                    false
                }
            };
        let mut done = false;
        // Правка (Р14) — по различиям с прежней записью, если NDMS её держит. После полного
        // применения у kernel различия ещё нужны: перезапуск (`interface`/`peer`), WAN.
        if let Event::Edited(old) = ev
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
        // Правка `interface`/`peer` ждёт. Повод — её собственный отказ, а не показанная причина: ту
        // могла поставить неудача пути.
        let again = self.refusal.as_ref().map_or_else(|| dns_retry(ev, self.busy()), |r| r.retry_on(ev, self.busy()));
        if t.restart_pending()
            && (retry
                || again
                || matches!(ev, Event::Boot | Event::KmodLoaded))
            && self.catch_up(ev, t).await
        {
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
                        if res.is_ok() && t.working_peer().is_some() {
                            self.save("ожидание правки не снято", |d, id| record::set_working(d, id, None)).await;
                        }
                        self.step_failed(res.err(), r.sent)
                    }
                }
            } else if matches!(ev, Event::Boot) {
                self.boot_external(t).await;
            }
            return;
        }
        let trigger = reapplied
            || match &reason {
                Some(_) => retry,
                None => matches!(ev, Event::Enable | Event::Boot | Event::Edited(_) | Event::KmodLoaded),
            };
        // События поднятого (задача 14); хук — только страж endpoint nativewg вне своего окна.
        let watch = match ev {
            Event::Wan(WanChange::Down(_)) | Event::ParentUp => kernel,
            Event::Wan(_) => true,
            Event::Hook(h) => !kernel && !self.busy() && t.link().is_some_and(|l| l.ndms() == h.id),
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
        let map = match map {
            Ok(m) => m,
            // Наблюдению поднятого карта не досталась — он работает как работал.
            Err(_) if !trigger => return,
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
        // Поднят и запись применена заново — приём (`syncconf`; причину снимет факт старта,
        // ревью I3); повтор причины — старт (ревью T6); иначе — события поднятого.
        if up && reapplied {
            return self.start(t, &map, dev, true, false, false).await;
        }
        if up && !(trigger && reason.is_some()) {
            return self.running(ev, t, &map).await;
        }
        if !trigger {
            return;
        }
        if matches!(ev, Event::Boot) && iface.is_some_and(|i| i.conf != "running") {
            crate::log::info(format_args!("туннель {}: намерение «включён», интерфейс выключен — поднимаю", self.id));
        }
        let cold = matches!(ev, Event::Enable | Event::Edited(_) | Event::KmodLoaded) || reapplied;
        self.start(t, &map, dev, up, cold, matches!(ev, Event::ParentUp)).await;
    }

    /// Р5 на старте ядра: выключен по намерению, а интерфейс поднят — одна W, команд нет.
    async fn boot_external(&self, t: &Tunnel) {
        let Some(l) = t.link() else { return };
        let Ok(map) = self.w.ndms.ifaces().snapshot(Duration::MAX).await else { return };
        if map.get(l.ndms()).is_some_and(|i| i.conf == "running") {
            self.external_up(l.ndms());
        }
    }

    /// Старт; `up` — интерфейс уже поднят (повтор причины у работающего, ревью T6): kernel —
    /// `start(Adopt)` без POST, nativewg — `retarget`. `cold` — повод требует холодного
    /// старта kernel (`Enable`, правка, модуль); `parent_proven` — повод `ParentUp`.
    async fn start(
        &mut self,
        t: &Tunnel,
        map: &BTreeMap<String, Iface>,
        dev: DevKind,
        up: bool,
        cold: bool,
        parent_proven: bool,
    ) {
        let tg = match self.target(t, map, parent_proven) {
            Ok(tg) => tg,
            Err(r) => return self.set_reason(Some(r)),
        };
        if let Some(r) = self.address_taken(t, map) {
            return self.set_reason(Some(r));
        }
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
                    Err(e) => return self.set_reason(Some(Reason::Dns(e))),
                };
                let r = native::retarget(&self.w, &self.id, ep, via_of(t)).await;
                Report { result: r.result.map(|()| Started::Up(Some(ep))), sent: r.sent }
            }
            Backend::NativeWg => native::start(&self.w, &self.id, via_of(t)).await,
        };
        self.started(t, report, tg.wan_id).await;
    }

    /// WAN (B27) или родитель туннеля; у kernel — и имя ядра WAN в момент действия (Q12).
    /// `parent_proven` — `ParentUp` сам доказывает подъём родителя.
    fn target(&self, t: &Tunnel, map: &BTreeMap<String, Iface>, parent_proven: bool) -> Result<Target, Reason> {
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

    /// Поднятый включённый (задача 14): условие — `enabled && admin_up`, рукопожатие не
    /// нужно (ревью I1).
    async fn running(&mut self, ev: &Event, t: &Tunnel, map: &BTreeMap<String, Iface>) {
        let kernel = t.backend() == Backend::Kernel;
        match ev {
            // B6, B23: приём работающего — `syncconf`, адреса, сверка маршрута; POST нет.
            // nativewg: запись и есть конфигурация — принимать нечего.
            Event::Boot if kernel && !t.restart_pending() => self.start(t, map, DevKind::Amneziawg, true, false, false).await,
            // DDNS мог смениться, пока ядро не работало: один перерезолв (финальное ревью).
            // Активный WAN nativewg ядру после рестарта неизвестен — текущий выбор, иначе
            // failback (I4) не с чем сравнить (ре-ревью). Сюда же — kernel, чья правка ждёт
            // DNS: приём поставил бы запись, которой туннель ещё не соответствует.
            Event::Boot => {
                let picked = self.wan.lock().unwrap_or_else(PoisonError::into_inner).pick(t.wan()).ok();
                self.change_mem(|m| {
                    let fill = m.active_wan.is_none() && picked.is_some();
                    if fill {
                        m.active_wan = picked;
                    }
                    fill
                });
                self.reresolve(t, map).await
            }
            Event::Wan(WanChange::Down(id)) if kernel => self.wan_down(id, t, map).await,
            // Q8, Р6: перерезолв по смене WAN; kernel — только авто-режим или привязка к этому
            // WAN (ре-ревью: маршрут туннеля на другом WAN событие не касается).
            Event::Wan(WanChange::Up(id) | WanChange::Addr(id)) => {
                let ours = match t.wan() {
                    WanRef::Auto => true,
                    WanRef::Iface(w) => w == id,
                    WanRef::Tunnel(_) => false,
                };
                if !kernel || ours {
                    self.reresolve(t, map).await
                }
            }
            // B18, F806: маршрут ребёнка — в поднявшегося родителя.
            Event::ParentUp if kernel && matches!(t.wan(), WanRef::Tunnel(_)) => match self.endpoint(t).await {
                Ok(ep) => self.retarget(t, map, ep, true).await,
                Err(e) => crate::log::warn(format_args!("туннель {}: адрес endpoint: {e}", self.id)),
            },
            Event::Hook(_) if !kernel => self.v6_guard(t).await,
            _ => {}
        }
    }

    /// Q4: в авто-режиме упал активный WAN — маршрут сразу на другой поднятый; поднятых нет
    /// или привязка явная — причина `WanDown`, интерфейс не опускается.
    async fn wan_down(&mut self, id: &str, t: &Tunnel, map: &BTreeMap<String, Iface>) {
        match t.wan() {
            WanRef::Auto => {
                if self.active_wan(t).as_deref() != Some(id) {
                    return;
                }
                match self.endpoint(t).await {
                    Ok(ep) => self.retarget(t, map, ep, false).await,
                    Err(e) => crate::log::warn(format_args!("туннель {}: адрес endpoint: {e}", self.id)),
                }
            }
            WanRef::Iface(bound) if bound == id => self.set_reason(Some(Reason::WanDown)),
            WanRef::Iface(_) | WanRef::Tunnel(_) => {}
        }
    }

    /// Q8: адрес endpoint заново; сменился IP — перенацеливание, тот же — команд нет. Отказ
    /// резолва — W без причины: туннель работает на прежнем адресе.
    ///
    /// Кроме того перенацеливание идёт и на том же IP: у kernel — всегда (финальное ревью
    /// C1: устройство WAN пересоздано — строка маршрута ушла вместе с ним, а хуки пачки
    /// дают `Up`/`Addr` или ничего); в авто-режиме — когда выбор WAN сменился (I4: вернулся
    /// предпочтительный, failback). Резолв не удался — тогда на известном адресе. Повтор на
    /// живом связь не рвёт (строка заменяется, а не снимается) и на флеш не пишет.
    async fn reresolve(&mut self, t: &Tunnel, map: &BTreeMap<String, Iface>) {
        let kernel = t.backend() == Backend::Kernel;
        let failback = *t.wan() == WanRef::Auto && {
            let picked = self.wan.lock().unwrap_or_else(PoisonError::into_inner).pick(t.wan()).ok();
            // Активный неизвестен (nativewg после рестарта ядра) — сравнивать не с чем.
            let active = self.active_wan(t);
            picked.is_some() && active.is_some() && picked != active
        };
        // Память пуста (рестарт ядра): kernel — адрес маршрута до endpoint; nativewg — адрес
        // пира в ядре (без DNS), он же — в память.
        let mut known = self.mem.borrow().endpoint.map(|e| e.ip());
        if known.is_none() {
            known = match t.backend() {
                Backend::Kernel => t.endpoint_route().map(|r| r.ip),
                Backend::NativeWg => {
                    let live = self.live_endpoint(t).await;
                    self.change_mem(|m| {
                        let fill = m.endpoint.is_none() && live.is_some();
                        if fill {
                            m.endpoint = live;
                        }
                        fill
                    });
                    live.map(|e| e.ip())
                }
            };
        }
        // Правка не применена — туннель работает на сервере, которого в записи уже нет.
        let server = &t.working_peer().unwrap_or(t.peer()).endpoint;
        let ep = match route::resolve_keeping(&*self.w.dns, server, known).await {
            Ok(ep) => ep,
            Err(e) => {
                crate::log::warn(format_args!("туннель {}: перерезолв endpoint: {e}", self.id));
                let known = if kernel { self.working_endpoint(t).await } else { self.mem.borrow().endpoint };
                match known {
                    Some(ep) if kernel || failback => ep,
                    _ => return,
                }
            }
        };
        if known != Some(ep.ip()) || kernel || failback {
            self.retarget(t, map, ep, false).await;
        }
    }

    /// WAN, на котором туннель работает: память шага; пуста (рестарт ядра) — WAN маршрута
    /// до endpoint (у nativewg его нет).
    fn active_wan(&self, t: &Tunnel) -> Option<String> {
        self.mem.borrow().active_wan.clone().or_else(|| t.endpoint_route().and_then(|r| r.wan.clone()))
    }

    /// Пир записи в устройстве `nwgN`.
    async fn live_peer(&self, t: &Tunnel) -> Option<PeerStat> {
        let l = t.link()?;
        let (wg, dev) = (self.w.wg.clone(), l.kernel().to_owned());
        let peers = tokio::task::spawn_blocking(move || wg.peers(Family::Wireguard, &dev)).await.ok()?.ok()?;
        let key = &t.peer().public_key;
        peers.into_iter().find(|p| forms::base64(&p.public_key) == *key)
    }

    /// Адрес пира записи в устройстве; заглушка NDMS (B12) и `0.0.0.0`, пока NDMS адреса не
    /// поставил, — не адрес.
    async fn live_endpoint(&self, t: &Tunnel) -> Option<SocketAddr> {
        let ep = self.live_peer(t).await?.endpoint?;
        (ep.to_string() != conf::NDMS_ENDPOINT_PLACEHOLDER && !ep.ip().is_unspecified()).then_some(ep)
    }

    /// Адрес, на котором стоит пир nativewg; DNS нет. Литерал записи — раньше памяти: при
    /// неприменённой смене сервера в памяти ещё прежний. Память пуста (рестарт ядра) — адрес из
    /// устройства.
    async fn known_endpoint(&self, t: &Tunnel) -> Option<SocketAddr> {
        let known = t.peer().endpoint.parse().ok().or(self.mem.borrow().endpoint);
        match known {
            Some(ep) => Some(ep),
            None => self.live_endpoint(t).await,
        }
    }

    /// Адрес, на котором работает поднятый kernel: память шага, пуста (рестарт ядра) — пир
    /// устройства. Он там один; по ключу записи не ищется — его могла сменить неприменённая правка.
    async fn working_endpoint(&self, t: &Tunnel) -> Option<SocketAddr> {
        let known = self.mem.borrow().endpoint;
        if known.is_some() {
            return known;
        }
        let (wg, dev) = (self.w.wg.clone(), t.link()?.kernel().to_owned());
        let peers = tokio::task::spawn_blocking(move || wg.peers(Family::Amneziawg, &dev)).await.ok()?.ok()?;
        peers.into_iter().next()?.endpoint
    }

    /// Адрес, на котором туннель работает, иначе — резолв его сервера (не записи: `retarget` пишет
    /// адрес работающему пиру).
    async fn endpoint(&self, t: &Tunnel) -> Result<SocketAddr, String> {
        match self.working_endpoint(t).await {
            Some(ep) => Ok(ep),
            None => route::resolve_endpoint(&*self.w.dns, &t.working_peer().unwrap_or(t.peer()).endpoint).await,
        }
    }

    /// Новый адрес и/или путь до endpoint без перезапуска.
    async fn retarget(&mut self, t: &Tunnel, map: &BTreeMap<String, Iface>, ep: SocketAddr, parent_proven: bool) {
        self.routed = true;
        let (r, wan_id) = match t.backend() {
            Backend::Kernel => {
                let tg = match self.target(t, map, parent_proven) {
                    Ok(tg) => tg,
                    Err(r) => {
                        self.set_reason(Some(r));
                        return;
                    }
                };
                (kernel::retarget(&self.w, &self.id, ep, tg.wan(), tg.parent.as_deref()).await, tg.wan_id)
            }
            // WAN выбирает прошивка (`connect`); в память — выбор модели, как у старта
            // (`started`): иначе failback (I4) повторялся бы на каждый `Wan(Up)`.
            Backend::NativeWg => {
                let picked = self.wan.lock().unwrap_or_else(PoisonError::into_inner).pick(t.wan()).ok();
                let wan_id = picked.or_else(|| self.mem.borrow().active_wan.clone());
                (native::retarget(&self.w, &self.id, ep, via_of(t)).await, wan_id)
            }
        };
        // kernel: ушли только `awg set` и `ip route`, хуков NDMS они не дают — своё окно лишь
        // глушило бы повтор DNS.
        if t.backend() == Backend::NativeWg {
            self.stepped(r.sent, t);
        }
        match r.result {
            Ok(()) => {
                // Снимаются только причины пути (ревью I4): отказ записи ретаргет не чинит.
                // Правка всё ещё ждёт — её причина возвращается.
                let path = matches!(
                    self.mem.borrow().reason,
                    Some(Reason::Kernel(_) | Reason::WanDown | Reason::ParentDown | Reason::Dns(_))
                );
                if path {
                    self.set_reason(self.refusal.clone().filter(|_| t.restart_pending()));
                }
                self.change_mem(|m| {
                    let changed = m.endpoint != Some(ep) || m.active_wan != wan_id;
                    m.endpoint = Some(ep);
                    m.active_wan = wan_id;
                    changed
                });
            }
            Err(e) => self.step_failed(Some(e), r.sent),
        }
    }

    /// Страж IPv6-endpoint nativewg (замена тикера Go): NDMS IPv6 не принимает, адрес в ядро
    /// ставит `wg set` (B12), а переподъём пира в NDMS кладёт заглушку. На хук своего
    /// интерфейса вне своего окна адрес пира сверяется и ставится заново; в NDMS — ничего,
    /// окно не открывается.
    async fn v6_guard(&self, t: &Tunnel) {
        let Some(l) = t.link() else { return };
        let Some(want) = self.known_endpoint(t).await.filter(SocketAddr::is_ipv6) else { return };
        let Some(p) = self.live_peer(t).await else { return };
        if p.endpoint == Some(want) {
            return;
        }
        let op = kernel::Op::new(&self.w, &self.id);
        if let Err(e) = native::wg_endpoint(&op, l.kernel(), &t.peer().public_key, want).await {
            crate::log::warn(format_args!("туннель {}: страж endpoint: {e}", self.id));
        }
    }

    /// Правка (Р14). `Ok(true)` — шаг сделан здесь; `Ok(false)` — дальше обычный шаг.
    async fn edit(&mut self, old: &Tunnel, t: &Tunnel) -> Result<bool, Reason> {
        match t.backend() {
            Backend::Kernel => self.kernel_edit(old, t).await,
            // Запись NDMS и есть конфигурация nativewg — правится и у выключенного.
            // `confirm` → `prove` — внутри `apply_edit`, до первой команды (ревью I4).
            Backend::NativeWg => {
                let r = native::apply_edit(&self.w, &self.id, old, self.known_endpoint(t).await).await;
                self.stepped(r.sent, t);
                match r.result {
                    // Новый адрес — в память: прежний сравнивал бы перерезолв не с тем (minor).
                    Ok(Some(ep)) => self.change_mem(|m| m.endpoint.replace(ep) != Some(ep)),
                    // Новый пир мог встать: адрес прежнего сервера повтор поставил бы ему.
                    Err(_) if t.peer().endpoint != old.peer().endpoint => self.change_mem(|m| m.endpoint.take().is_some()),
                    _ => {}
                }
                if r.result.is_ok() && t.wan() != old.wan() && self.conf_up(t).await == Some(true) {
                    self.rebound(t);
                }
                r.result.map(|_| false)
            }
        }
    }

    /// Смена WAN у поднятого nativewg применена: в память — новый, иначе состояние показывало бы
    /// прежний, а в авто-режиме первое событие WAN дало бы лишнее перенацеливание (I4). `Auto` — выбор
    /// модели, как у старта; поднятых нет — прежний, как у `retarget`: `Wan(Up)` его заменит.
    fn rebound(&mut self, t: &Tunnel) {
        let wan = match t.wan() {
            WanRef::Iface(w) => Some(w.clone()),
            auto => self.wan.lock().unwrap_or_else(PoisonError::into_inner).pick(auto).ok(),
        };
        if let Some(w) = wan {
            self.change_mem(|m| m.active_wan.replace(w.clone()) != Some(w));
        }
    }

    /// Полное применение записи (`stale`): всё из хранилища, без прежней записи. Применено —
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
                let r = native::reapply(&self.w, &self.id, self.known_endpoint(t).await).await;
                self.stepped(r.sent, t);
                r.result
            }
        };
        if r.is_ok() {
            self.set_stale(false).await;
        }
        r
    }

    /// Р5: поднят не нами при намерении «выключен» — не трогаем, и полным применением тоже
    /// (`stale` остаётся). Карта не прочитана — тоже не трогаем.
    async fn external(&self, t: &Tunnel) -> bool {
        !t.enabled() && t.link().is_some() && self.conf_up(t).await.unwrap_or(true)
    }

    /// Поднята ли запись, по карте; `None` — записи нет в `link` или карта не прочитана.
    async fn conf_up(&self, t: &Tunnel) -> Option<bool> {
        let l = t.link()?;
        let map = self.w.ndms.ifaces().snapshot(Duration::MAX).await.ok()?;
        Some(map.get(l.ndms()).is_some_and(|i| i.conf == "running"))
    }

    async fn set_stale(&self, on: bool) {
        self.save("признак «не применено» не записан", move |d, id| record::set_stale(d, id, on)).await;
    }

    /// Запись своего раздела; отказ — W `what`.
    async fn save(&self, what: &str, f: impl FnOnce(&mut CoreData, &TunnelId) -> Result<(), RecordError> + Send + 'static) {
        let id = self.id.clone();
        if let Err(e) = self.w.store.update(move |d| f(d, &id)).await {
            crate::log::warn(format_args!("туннель {}: {what}: {e}", self.id));
        }
    }

    /// Запись kernel по `link`, доказанно наша, и поднят ли интерфейс. Ревью I4: до любой
    /// команды; обращение к отсутствующей создало бы её (rci B8).
    async fn kernel_own(&self, t: &Tunnel, l: &link::Link) -> Result<(own::OwnedIface, bool), Reason> {
        let iface = kernel::confirm(&self.w, l.ndms()).await?.ok_or(Reason::RemovedExternally)?;
        let dev = self.dev(t);
        let up = admin_up(t, Some(&iface), &dev);
        let own = own::prove(iface, &self.id, Claim::Link { link: l, amneziawg: dev == DevKind::Amneziawg })?;
        Ok((own, up))
    }

    /// Описание и маршрут по умолчанию записи kernel. Маршрут (ревью I2, Р16): снятие —
    /// всегда (снятие отсутствующего тихо, стенд); постановка — только у поднятого
    /// включённого с маршрутом до endpoint, иначе её сделает шаг 11 старта.
    async fn kernel_record(&mut self, t: &Tunnel, own: &own::OwnedIface, up: bool, name: bool, dr: bool) -> Result<(), Reason> {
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
        if !(name || dr || (t.enabled() && wan)) {
            return Ok(false);
        }
        let (own, up) = self.kernel_own(t, l).await?;
        self.kernel_record(t, &own, up, name, dr).await?;
        if t.enabled() && wan && up {
            let ep = self.endpoint(t).await.map_err(Reason::Dns)?;
            let map = self.w.ndms.ifaces().snapshot(Duration::MAX).await.map_err(|e| Reason::Ndms(e.to_string()))?;
            // Отказ перенацеливания ставит причину пути сам и правку неприменённой не делает:
            // запись NDMS правка не трогает, путь повторит таблица причин (`start(Adopt)`).
            self.retarget(t, &map, ep, false).await;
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

    /// Стоп и холодный старт kernel. Отказ старта — причина, как у любого старта; `Err` — не
    /// прошла остановка.
    async fn kernel_restart(&mut self, t: &Tunnel, ep: Option<SocketAddr>, parent_proven: bool) -> Result<(), Reason> {
        let r = self.stop(t).await;
        // Отвергнутый `down` не применился: интерфейс выключит уже не он.
        self.restarting |= r.sent.updown == Some(false);
        r.result?;
        let map = self.w.ndms.ifaces().snapshot(Duration::MAX).await.map_err(|e| Reason::Ndms(e.to_string()))?;
        let tg = match self.target(t, &map, parent_proven) {
            Ok(tg) => tg,
            Err(r) => {
                self.set_reason(Some(r));
                return Ok(());
            }
        };
        if let Some(r) = self.address_taken(t, &map) {
            self.set_reason(Some(r));
            return Ok(());
        }
        let ep = ep.map(|ep| (t.peer().endpoint.as_str(), ep));
        let report = kernel::start(&self.w, &self.id, tg.wan(), tg.parent.as_deref(), ep, StartMode::Cold).await;
        self.started(t, report, tg.wan_id).await;
        Ok(())
    }

    /// Ждущая правка (`restart_pending`) — единственное место, где запись `interface`/`peer`
    /// сводится с живым устройством: стоп и холодный старт. Адрес сервера — до остановки, как у
    /// nativewg (B13): нет его — туннель работает на прежнем. `Ok(false)` — устройства нет:
    /// обычный шаг.
    async fn kernel_catch_up(&mut self, ev: &Event, t: &Tunnel) -> Result<bool, Reason> {
        let Some(l) = t.link() else { return Ok(false) };
        let proven = matches!(ev, Event::ParentUp);
        let asked = matches!(ev, Event::Enable | Event::Boot | Event::Edited(_) | Event::KmodLoaded);
        let up = match self.kernel_own(t, l).await {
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
                self.kernel_restart(t, None, proven).await?;
            }
            return Ok(true);
        }
        let ep = self.pending_endpoint(t).await?;
        // Пока шёл резолв, запись могли сменить, а интерфейс выключить: решит событие об этом,
        // оно в очереди.
        let same = |n: &Tunnel| n.enabled() && n.interface() == t.interface() && n.peer() == t.peer();
        if self.w.store.get().tunnels.get(&self.id).is_some_and(same) && self.kernel_own(t, l).await?.1 {
            self.kernel_restart(t, Some(ep), proven).await?;
        }
        Ok(true)
    }

    /// `kernel_catch_up` с показом отказа; `false` — нужен обычный шаг.
    async fn catch_up(&mut self, ev: &Event, t: &Tunnel) -> bool {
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
        if dns && let Ok(map) = self.w.ndms.ifaces().snapshot(Duration::MAX).await {
            self.running(ev, t, &map).await;
            if !self.routed
                && (no_route || self.off_route(t, &map))
                && let Some(ep) = self.working_endpoint(t).await
            {
                self.retarget(t, &map, ep, false).await;
            }
        }
        true
    }

    /// Маршрута до сервера нет или он не там, куда его ведёт запись: разбор смены WAN сорвался (NDMS
    /// молчал), перестановка упала.
    fn off_route(&self, t: &Tunnel, map: &BTreeMap<String, Iface>) -> bool {
        let snap = self.w.store.get();
        let route = snap.tunnels.get(&self.id).and_then(Tunnel::endpoint_route);
        match (route, self.target(t, map, false)) {
            (route, Ok(tg)) => route.is_none_or(|r| r.wan != tg.wan_id || tg.parent.is_some_and(|p| p != r.dev)),
            _ => false,
        }
    }

    async fn started(&mut self, t: &Tunnel, report: Report<Started>, wan_id: Option<String>) {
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

    /// Хук слоя `conf` своего интерфейса — в автомат окна.
    fn conf_hook(&mut self, h: &Hook, t: &Tunnel) {
        let own = t.link().is_some_and(|l| l.ndms() == h.id);
        if h.kind != HookKind::IfLayerChanged || h.layer != "conf" || !own {
            return;
        }
        let running = h.level == "running";
        let verdict = self.window.conf_hook(running, t.enabled(), Instant::now());
        self.show_unconfirmed();
        match verdict {
            // Встречный хук (строки 6–7) — факт, по которому решится выключение не нами.
            HookVerdict::Absorbed if !running => self.rev = t.intent_rev(),
            HookVerdict::Nothing | HookVerdict::Absorbed => {}
            HookVerdict::Confirmed => self.applied(running),
            // Встречный хук вне окна (выключение или подъём) — факт для пробы.
            HookVerdict::SettleAfter(d, g) => {
                self.restarting = false;
                self.rev = t.intent_rev();
                self.settle_at = Some((Instant::now() + d, g));
                self.settle_by_hooks = true;
            }
        }
    }

    /// Р5: поднятый не нами при намерении «выключен» без доказательства — хука `conf running`
    /// (старт ядра: spool пропущенного не хранит; подъём, найденный только пробой) — одна W,
    /// ни команд, ни правки намерения. Доказанный — `external_enable`.
    fn external_up(&self, ndms: &str) {
        crate::log::warn(format_args!("туннель {}: интерфейс {ndms} поднят не нами, намерение «выключен» не меняется", self.id));
    }

    /// Проба своего интерфейса на поколение окна. Встречный хук — по карте, которую ведут
    /// хуки: решает, не пришёл ли за `CONF_SETTLE` хук обратно (решение владельца 21.12;
    /// цена — потерянный встречный хук даёт неверное намерение, хуки идут через spool).
    /// Конец своего окна — свежий список (rci B12), и только пока наша `up`/`down` не
    /// подтверждена хуком (П2): подтверждённой проверять нечего.
    async fn settle(&mut self, g: u64, t: &Tunnel) {
        if self.window.stale(g) {
            return;
        }
        // Записи нет (или `link` уже снят) — пробы нет вовсе: снос не нами разбирает B21, и
        // строка 2 не должна затирать его причину (ревью I2).
        let Some(ndms) = t.link().map(|l| l.ndms().to_owned()) else { return };
        let read = if self.settle_by_hooks {
            // Карта хуков; список — только если она грязная (хук существования) или ещё не
            // снята.
            self.w.ndms.ifaces().snapshot(Duration::MAX).await.map(|m| m.get(&ndms).cloned())
        } else if self.window.unconfirmed().is_some() {
            self.w.ndms.ifaces().confirm(&ndms).await
        } else {
            return;
        };
        let probe = match read {
            Ok(Some(i)) => Some(i.conf == "running"),
            Ok(None) => return,
            Err(e) => {
                crate::log::warn(format_args!("туннель {}: проба {ndms} не удалась: {e}", self.id));
                None
            }
        };
        let enabled = t.enabled();
        let settled = self.window.settle(g, enabled, probe);
        self.show_unconfirmed();
        match settled {
            Settled::Stale | Settled::Unknown | Settled::Own | Settled::Seen => {}
            Settled::Agreed => self.applied(enabled),
            // Намерение прежнее (ревью C2); повтор — по таблице причин.
            Settled::NotApplied => {
                let what = if enabled { "интерфейс не поднялся" } else { "интерфейс не остановился" };
                self.set_reason(Some(Reason::Ndms(what.into())));
            }
            Settled::ExternalDown => self.external_down(&ndms).await,
            Settled::ExternalEnable => self.external_enable(&ndms).await,
            Settled::ExternalUp => self.external_up(&ndms),
        }
    }

    /// Включён не нами (решение владельца 21.12, пересмотр Р5; Go `decide.go` #183): намерение
    /// «включён», затем приём — своё (маршрут, DNS, `syncconf`) без второго `up`. У kernel
    /// над `tun` (после нашего «Стоп») приёма нет: устройство amneziawg ставится холодным
    /// стартом, а он по B9 гасит и поднимает запись.
    async fn external_enable(&mut self, ndms: &str) {
        let (id, rev) = (self.id.clone(), self.rev);
        match self.w.store.update(move |d| record::enable_external(d, &id, rev)).await {
            // Намерение сменили после факта (или уже включено) — их решение сильнее (I3).
            Ok(Changed::Unchanged) => return,
            Ok(Changed::Written) => {
                crate::log::info(format_args!("туннель {}: интерфейс {ndms} включён не нами — намерение «включён»", self.id));
            }
            Err(e) => {
                return crate::log::warn(format_args!("туннель {}: намерение «включён» не записано: {e}", self.id));
            }
        }
        let Some(t) = self.w.store.get().tunnels.get(&self.id).cloned() else { return };
        let map = match self.w.ndms.ifaces().snapshot(Duration::MAX).await {
            Ok(m) => m,
            Err(e) => return self.set_reason(Some(Reason::Ndms(e.to_string()))),
        };
        let iface = t.link().and_then(|l| map.get(l.ndms()));
        // Карта (её ведут хуки) уже `disabled`: выключили после пробы — команд нет, решит
        // более новый хук (Р25), иначе приём послал бы `up:true` (ре-ревью).
        if iface.is_some_and(|i| i.conf != "running") {
            return;
        }
        let dev = self.dev(&t);
        let up = admin_up(&t, iface, &dev);
        self.start(&t, &map, dev, up, false, false).await;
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
        self.forget(t, ndms).await;
    }

    /// Записи `ndms` нет (проверено свежим списком): своё убирается, `link` снят, причина
    /// `RemovedExternally`.
    async fn forget(&mut self, t: &Tunnel, ndms: &str) {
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
    use crate::sys::exec::{AWG, IP, Recorder, Reply as Run, WG};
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
        /// Команды до этого номера `lines` не показывает (счёт с нуля после приёма).
        lines_from: usize,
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
            lines_from: 0,
        };
        x.iface(be.ndms(), LABEL, conf);
        let mut c = sample("tun");
        c.backend = be.backend();
        c.interface.private_key = PRIV.into();
        edit(&mut c);
        let l = Link::from_system(be.backend(), be.ndms().into(), be.kernel().into());
        x.owned(move |d, id| {
            record::create(d, id.clone(), c, None, 1)?;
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
            assert!(self.h.as_ref().unwrap().send(e));
        }

        /// Все события до этого места разобраны.
        async fn sync(&self) {
            let (tx, rx) = oneshot::channel();
            self.ev(Event::Probe(tx));
            rx.await.unwrap();
        }

        fn mem(&self) -> Mem {
            self.h.as_ref().unwrap().observed_mem()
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
            self.rec.lines().split_off(self.lines_from)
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
            observe(&self.w, &self.t(), &self.mem()).await.state
        }

        fn closed(&self) -> bool {
            self.h.as_ref().unwrap().events.is_closed()
        }

        /// Пришло `Up` этой задачи (`Changed` пропускаются).
        fn notice_up(&mut self) -> bool {
            loop {
                match self.notices.as_mut().unwrap().try_recv() {
                    Ok(Notice::Up(id)) => return id == self.id,
                    Ok(_) => {}
                    Err(_) => return false,
                }
            }
        }

        /// `Changed` этой задачи, уже пришедшие (после `sync` — все от разобранного).
        fn changes(&mut self) -> usize {
            let (id, rx) = (self.id.clone(), self.notices.as_mut().unwrap());
            std::iter::from_fn(|| rx.try_recv().ok()).filter(|m| matches!(m, Notice::Changed(c) if *c == id)).count()
        }

        /// Очередь задачи не пуста, пока держим (F2): опустения нет — уведомления после
        /// `hold` — только о памяти. Своего «начала работы» удержание не шлёт; пришедшее до
        /// него отброшено.
        fn hold(&mut self) {
            self.h.as_ref().unwrap().load.enter();
            self.changes();
        }

        fn release(&self) {
            self.h.as_ref().unwrap().load.leave();
        }

        /// Свести: старт по `Enable` до конца шага.
        async fn converge(&mut self) {
            self.go();
            self.ev(Event::Enable);
            self.sync().await;
            // Карту ведут хуки (П1): эхо нашего `up`, как от NDMS.
            self.hooks(self.be.burst(11..=11, 110..=110), true).await;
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

    // Финальное ревью (minor): `Suspend` без ответа NDMS на `down` — модуль не
    // перезагружается, задача получает `KmodLoaded` и поднимается обратно. Мутация: `Ndms`
    // без `KmodLoaded` в таблице → `up` нет, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_suspend_ndms_failure_restarted_by_kmod_loaded() {
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        x.f.rule("\"up\":false", Reply::Transport);
        x.go();
        let (tx, rx) = oneshot::channel();
        x.ev(Event::Suspend(tx));
        assert!(matches!(rx.await.unwrap(), Err(Reason::Ndms(_))));
        x.f.clear_rules();
        x.conf("disabled");
        x.ev(Event::KmodLoaded);
        x.sync().await;
        assert_eq!(x.ups().last(), Some(&true), "{:?}", x.posts());
        assert_eq!(x.reason(), None);
    }

    // GAP (Go Delete_ListError_KeepsDevice, Stop_ListError_*): список не прочитан — «Стоп» и
    // удаление ни одной команды не шлют; устройство, `link` и намерение-удаление на месте.
    // Мутация: проверка записи по карте вместо свежего списка / снос при ошибке списка →
    // команды, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_list_error_stop_and_delete_keep_device() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
            x.go();
            x.sync().await;
            x.f.rule("", Reply::FailList);
            x.intent(false).await;
            x.ev(Event::Disable);
            x.sync().await;
            assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{be:?}: {:?}", x.reason());
            let (tx, rx) = oneshot::channel();
            x.ev(Event::Delete(tx));
            assert!(matches!(rx.await.unwrap(), Err(Reason::Ndms(_))), "{be:?}");
            x.sync().await;
            assert_eq!(x.sent(), (0, 0), "{be:?}: {:?} {:?}", x.posts(), x.lines());
            assert!(x.t().link().is_some(), "{be:?}");
            assert!(!x.closed(), "{be:?}");
            if be == Be::K {
                assert_eq!(netdev::kind(&x.w.sysfs, be.kernel()), DevKind::Amneziawg);
            }
        }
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
        record::create(&mut d, id.clone(), sample("tun"), None, 1).unwrap();
        d.tunnels.get(&id).unwrap().clone()
    }

    // Мутация: любая клетка таблицы (лишнее событие, пропущенное, `busy` не учтён) → красный.
    #[test]
    fn tunnels_q3_retry_table() {
        // Таблица брифа дословно; `World`/`Hook` — только вне своего окна.
        let table: [(Reason, &[&str]); 12] = [
            (Reason::NoModule(String::new()), &["KmodLoaded", "Enable"]),
            (Reason::Dns(String::new()), &["World", "Hook", "WanUp", "WanAddr", "Enable", "Edited"]),
            (Reason::Ndms(String::new()), &["World", "Hook", "WanUp", "WanDown", "WanAddr", "Boot", "Enable", "Disable", "Edited", "KmodLoaded"]),
            (Reason::NdmsSilent, &["World", "Hook", "WanUp", "WanDown", "WanAddr", "Boot", "Enable", "Disable", "Edited", "KmodLoaded"]),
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
            record::create(d, o.clone(), sample("other"), None, 1)?;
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
        child_with(parent, parent_conf, "disabled", None).await
    }

    /// Ребёнок со своим `conf` и устройством.
    async fn child_with(parent: &TunnelId, parent_conf: &str, conf: &str, dev: Option<&str>) -> Fx {
        let mut x = fx(Be::K, conf, dev, |_| {}).await;
        x.iface("OpkgTun4", "par [awgm:t-bbbbbb]", parent_conf);
        x.dev("opkgtun4", "amneziawg");
        let p = parent.clone();
        // Запись ребёнка уже есть — `wan` правкой (родитель создаётся первым).
        x.owned(move |d, id| {
            record::create(d, p.clone(), sample("par"), None, 1)?;
            record::set_enabled(d, &p, true)?;
            record::set_link(d, &p, Some(Link::from_system(Backend::Kernel, "OpkgTun4".into(), "opkgtun4".into())))?;
            let e = record::TunnelEdit { wan: Some(WanRef::Tunnel(p.clone())), ..record::TunnelEdit::default() };
            record::edit(d, id, e, None)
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
        PeerStat { public_key: [1; 32], endpoint: None, last_handshake: hs, rx, tx, allowed_ips: vec![] }
    }

    /// Наблюдение без задачи: память пуста.
    async fn obs(x: &Fx) -> State {
        observe(&x.w, &x.t(), &Mem::default()).await.state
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
        // В12: nativewg — по слою `link`, рукопожатие состояние не решает.
        x.wg.set(Be::N.kernel(), vec![peer(Some(now_unix() - 10), 1, 2)]);
        assert_eq!(obs(&x).await, State::Starting);
        let link = |l: &str| {
            x.f.set_iface(Be::N.ndms(), json!({"link": l}));
            x.w.ndms.ifaces().mark_dirty();
        };
        link("up");
        assert_eq!(obs(&x).await, State::Running);
        x.wg.set(Be::N.kernel(), vec![peer(Some(now_unix() - 200), 1, 2)]);
        assert_eq!(obs(&x).await, State::Running);
        link("down");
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
        assert!(matches!(x.observed().await, State::Error(Reason::NdmsSilent)), "{:?}", x.observed().await);
        assert_eq!(x.reason(), None);
        x.f.clear_rules();
        assert_eq!(x.observed().await, State::Starting);
        assert_eq!(x.reason(), None);
    }

    #[tokio::test]
    async fn tunnels_observe_wg_error_is_not_state_error() {
        // У фейка нет устройства — `WgError::NoDevice`.
        let x = fx(Be::N, "running", None, |_| {}).await;
        let o = observe(&x.w, &x.t(), &Mem::default()).await;
        assert_eq!((o.state, o.handshake, o.rx, o.tx), (State::Starting, None, 0, 0));
        // nativewg — сумма по пирам, рукопожатие — последнее.
        x.wg.set(Be::N.kernel(), vec![peer(Some(5), 10, 20), peer(Some(7), 1, 2)]);
        let o = observe(&x.w, &x.t(), &Mem::default()).await;
        assert_eq!((o.handshake, o.rx, o.tx), (Some(7), 11, 22));
        // kernel — счётчики устройства.
        let x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        let st = x.w.sysfs.join("opkgtun3").join("statistics");
        std::fs::create_dir_all(&st).unwrap();
        std::fs::write(st.join("rx_bytes"), "100\n").unwrap();
        std::fs::write(st.join("tx_bytes"), "200\n").unwrap();
        let o = observe(&x.w, &x.t(), &Mem::default()).await;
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
        let o = observe(&x.w, &x.t(), &Mem::default()).await;
        assert_eq!(o.active_wan.as_deref(), Some("PPPoE0"));
        let mem = Mem { active_wan: Some("ISP2".into()), ..Mem::default() };
        assert_eq!(observe(&x.w, &x.t(), &mem).await.active_wan.as_deref(), Some("ISP2"));
        // nativewg: явная привязка — её id; `Auto` — неизвестен.
        let x = fx(Be::N, "running", None, |c| c.wan = WanRef::Iface("PPPoE0".into())).await;
        assert_eq!(observe(&x.w, &x.t(), &Mem::default()).await.active_wan.as_deref(), Some("PPPoE0"));
        let x = fx(Be::N, "running", None, |_| {}).await;
        assert_eq!(observe(&x.w, &x.t(), &Mem::default()).await.active_wan, None);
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
        // Кончившейся задаче событие не доходит — и `tunnel.changed` о «начале работы» нет.
        // Мутация: уведомление до проверки итога отправки → красный.
        x.changes();
        assert!(!x.h.as_ref().unwrap().send(Event::World));
        assert_eq!(x.changes(), 0);
        assert!(!x.mem().busy);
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
            record::create(d, o.clone(), c, None, 1)?;
            record::set_enabled(d, &o, true)
        })
        .await;
        x.go();
        let (tx, _rx) = mpsc::unbounded_channel();
        let second = spawn(other, x.w.clone(), x.wan.clone(), tx);
        let sync2 = || async {
            let (t, r) = oneshot::channel();
            assert!(second.send(Event::Probe(t)));
            r.await.unwrap();
        };
        x.ev(Event::Enable);
        assert!(second.send(Event::Enable));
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
                assert!(second.send(Event::World));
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
    const NOT_US_ENABLE: &str = "включён не нами";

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
            // Окно без `up`/`down` ничего не ждёт (стенд 21.12 08:41): выключение — факт не
            // от нас, проба через `CONF_SETTLE`, а не в конце окна.
            x.disabled_burst().await;
            tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
            x.sync().await;
            // Решают хуки — без списка (решение владельца 21.12).
            assert_eq!(x.gets(), gets, "{be:?}");
            assert!(!x.t().enabled(), "{be:?}");
            assert!(Instant::now() < t0 + OWN_WINDOW);
            assert_eq!(x.posts().len(), posts);
        }
    }

    // Решение владельца 21.12: выключен не нами (или нашим «Стоп» без команд), затем
    // включён не нами вне своего окна — намерение «включён», второго `up` нет. Мутация:
    // строка 1 `conf_hook` и для ушедшей команды → встречного подъёма нет, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_t3_external_up_after_external_down_enables() {
        for via_stop in [false, true] {
            let mut x = fx(Be::N, "disabled", None, |_| {}).await;
            x.settled().await;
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
            tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
            x.sync().await;
            assert!(x.t().enabled(), "via_stop={via_stop}");
            assert_eq!(logged("I ", NOT_US_ENABLE).len(), 1, "via_stop={via_stop}");
            assert!(logged("W ", NOT_US_UP).is_empty());
            assert_eq!(x.ups(), [true], "via_stop={via_stop}: {:?}", x.posts());
            assert_ne!(x.observed().await, State::External);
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
        // Подъём после подтверждённого `down` — включение не нами (21.12 (б)): ни второго
        // `up:false`, ни `up:true`.
        let _ = posts;
        assert_eq!(x.ups(), [true, false], "{:?}", x.posts());
        assert_eq!(logged("I ", NOT_US_ENABLE).len(), 1);
    }

    /// F1023: после нашей остановки — подъём не нами из записи стенда (`lines` записи
    /// `Wireguard1`), фейк показывает `running` с хука `conf running`.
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
        for (at, h) in cap(lines, "Wireguard1", be) {
            tokio::time::sleep_until(t0 + at).await;
            if h.layer == "conf" && h.level == "running" {
                x.conf("running");
            }
            x.w.ndms.ifaces().apply(h.clone());
            x.ev(Event::Hook(h));
            x.sync().await;
        }
        x.after_window().await;
        x.ev(Event::World);
        x.sync().await;
        // Решение владельца 21.12 (б): хук `conf running` после подтверждённого `down` —
        // доказательство включения не нами. nativewg — без второго `up`; kernel над `tun` —
        // холодный старт (B9: `down`+`up`), принято владельцем.
        assert!(x.t().enabled(), "{be:?}");
        assert_eq!(x.reason(), None, "{be:?}");
        assert_eq!(logged("I ", NOT_US_ENABLE).len(), 1, "{be:?}");
        assert!(logged("W ", NOT_US_UP).is_empty(), "{be:?}");
        if be == Be::N {
            assert_eq!(x.ups(), [true, false], "{be:?}: {:?}", x.posts());
            let _ = (posts, cmds);
        }
        assert_ne!(x.observed().await, State::External, "{be:?}");
    }

    // Мутации: шаг `stop` на `pending`-хук; подъём в своём окне гасится → красный.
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

    // Приёмка задачи 17: сразу после нашего «Стоп» карта ещё `running` (NDMS применяет
    // `up:false` ~2 с) — это не подъём не нами. После подтверждения подъём не нами — снова
    // `External`. Мутации: наблюдение без `unconfirmed` → красный; `unconfirmed` не снят
    // подтверждением → красный; без счёта событий в очереди → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_observe_own_unconfirmed_stop_not_external() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "disabled", None, |_| {}).await;
            x.settled().await;
            x.intent(false).await;
            x.ev(Event::Disable);
            // Стенд: GET сразу после 204 `stop` — задача событие ещё не разобрала.
            assert_eq!(x.observed().await, State::Stopped, "{be:?}");
            x.sync().await;
            assert_eq!(x.ups(), [true, false], "{be:?}");
            // NDMS ещё не применил `up:false`: список показывает `running`.
            x.conf("running");
            x.w.ndms.ifaces().mark_dirty();
            assert_eq!(x.observed().await, State::Stopped, "{be:?}");
            x.disabled_burst().await;
            assert_eq!(x.observed().await, State::Stopped, "{be:?}");
            let up = match be {
                Be::N => cap(11..=11, "Wireguard2", Be::N),
                Be::K => cap(110..=110, "OpkgTun0", Be::K),
            };
            x.hooks(up, true).await;
            // Встречный подъём ждёт пробы — `starting` (решение 21.12 (б)), затем намерение
            // «включён». Мутация: без `raising` в наблюдении → `External`, красный.
            assert_eq!(x.observed().await, State::Starting, "{be:?}");
            tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
            x.sync().await;
            assert!(x.t().enabled(), "{be:?}");
        }
    }

    // Финальное ревью (minor): «Старт» записан, шаг в полёте — `Starting`, не `Stopped`.
    // Мутация: без ветки `enabled && busy` → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_observe_start_in_flight_is_starting() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "disabled", None, |_| {}).await;
            x.f.rule("\"up\":true", Reply::Delay(Duration::from_secs(2), Box::new(Reply::Ok)));
            x.go();
            x.ev(Event::Enable);
            assert_eq!(x.observed().await, State::Starting, "{be:?}");
            until(|| x.ups() == [true]).await;
            assert_eq!(x.observed().await, State::Starting, "{be:?}");
            x.sync().await;
        }
    }

    // Стенд 22.12: задача уже простаивает, `up` ушёл, хука `conf running` ещё нет —
    // `Starting`. Мутация: без `unconfirmed` в ветке `enabled` → `Stopped`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_observe_unconfirmed_start_is_starting() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "disabled", None, |_| {}).await;
            x.go();
            x.ev(Event::Enable);
            x.sync().await;
            assert_eq!(x.ups(), [true], "{be:?}");
            assert_eq!(x.observed().await, State::Starting, "{be:?}");
        }
    }

    // Решение владельца 21.12 (пересмотр Р5, Go #183): включён не нами вне своего окна и
    // через `CONF_SETTLE` всё ещё `running` — намерение «включён» и приём своего без
    // второго `up`. kernel над `tun` (после нашего «Стоп») — холодный старт: подмена
    // устройства по B9 гасит и поднимает запись. Мутации: `ExternalEnable` без действия /
    // без записи намерения / старт холодным у amneziawg → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r5_external_enable_outside_window_adopts() {
        for (be, dev) in [(Be::N, None), (Be::K, Some("amneziawg")), (Be::K, Some("tun"))] {
            let mut x = fx(be, "disabled", dev, |_| {}).await;
            x.intent(false).await;
            x.go();
            crate::log::take_lines();
            x.hooks(be.burst(11..=18, 110..=113), true).await;
            assert!(!x.t().enabled(), "{be:?}");
            assert_eq!(x.sent(), (0, 0), "{be:?}");
            tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
            x.sync().await;
            assert!(x.t().enabled(), "{be:?} {dev:?}");
            assert_eq!(logged("I ", NOT_US_ENABLE).len(), 1, "{be:?}");
            assert!(logged("W ", NOT_US_UP).is_empty(), "{be:?}");
            assert_eq!(x.reason(), None, "{be:?} {dev:?}");
            match dev {
                Some("tun") => assert_eq!(x.ups(), [false, true], "{:?}", x.posts()),
                _ => assert!(x.ups().is_empty(), "{be:?}: {:?}", x.posts()),
            }
            if dev == Some("amneziawg") {
                assert!(has(&x.lines(), "syncconf"), "{:?}", x.lines());
            }
            assert_ne!(x.observed().await, State::External, "{be:?}");
        }
    }

    // Своё окно гасит только эхо направления нашей последней `up`/`down` (решение 21.12
    // (б)): правка остановленной nativewg открывает окно, но включение из веб-морды в нём —
    // включение не нами. Мутация: подъём в своём окне → W без правки намерения, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r5_edit_window_does_not_suppress_external_enable() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.intent(false).await;
        x.go();
        let before = x.posts().len();
        x.edit(x.new_mtu()).await;
        assert!(x.posts().len() > before, "правка без команд — окна нет: {:?}", x.posts());
        crate::log::take_lines();
        tokio::time::sleep(Duration::from_secs(10)).await;
        x.conf("running");
        x.hooks(cap(11..=18, "Wireguard2", Be::N), true).await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(x.t().enabled());
        assert_eq!(logged("I ", NOT_US_ENABLE).len(), 1);
        assert!(logged("W ", NOT_US_UP).is_empty());
        assert!(x.ups().is_empty(), "{:?}", x.posts());
    }

    // Эхо до подтверждения нашего `down` — наше (решение 21.12 (б)): хук `conf running`
    // запоздал, NDMS применил `down` позже, его хук потерян — решает проба конца окна.
    // Мутация: без строки 4 `conf_hook` → эхо = встречный подъём, намерение «включён», красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r5_echo_before_down_confirmed_is_ours() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.settled().await;
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        assert_eq!(x.ups(), [true, false]);
        crate::log::take_lines();
        x.hooks(cap(11..=11, "Wireguard2", Be::N), true).await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.conf("disabled");
        x.after_window().await;
        assert!(!x.t().enabled());
        assert!(logged("I ", NOT_US_ENABLE).is_empty());
        assert_eq!(x.ups(), [true, false], "{:?}", x.posts());
    }

    // Стенд 21.12 08:41: «Стоп» подтверждён → `up` из ndmc принят (включение не нами) →
    // через 10 с `down` из ndmc — намерение «выключен» (Р25), хотя окно приёма ещё идёт.
    // Мутация: поглощение `disabled` в окне без неподтверждённой команды → `enabled`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_stand_external_up_then_down_after_our_stop() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.settled().await;
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        x.disabled_burst().await;
        tokio::time::sleep(Duration::from_secs(10)).await;
        x.hooks(cap(11..=18, "Wireguard2", Be::N), true).await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(x.t().enabled());
        assert!(!x.posts().is_empty());
        crate::log::take_lines();
        tokio::time::sleep(Duration::from_secs(4)).await;
        x.disabled_burst().await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(!x.t().enabled());
        assert_eq!(logged("I ", NOT_US_DOWN).len(), 1);
        assert_eq!(x.observed().await, State::Stopped);
    }

    // Стенд 21.12 08:41: серия `up`/`down` из ndmc в 45 с после нашего «Стоп» — итог по
    // последнему хуку после пробы. Мутация: как выше → итог `enabled`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_stand_toggle_burst_follows_last_hook() {
        for last_up in [false, true] {
            let mut x = fx(Be::N, "disabled", None, |_| {}).await;
            x.settled().await;
            x.intent(false).await;
            x.ev(Event::Disable);
            x.sync().await;
            x.disabled_burst().await;
            let n = if last_up { 3 } else { 4 };
            for i in 0..n {
                tokio::time::sleep(Duration::from_secs(7)).await;
                if i % 2 == 0 {
                    x.hooks(cap(11..=18, "Wireguard2", Be::N), true).await;
                } else {
                    x.disabled_burst().await;
                }
            }
            tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
            x.sync().await;
            assert_eq!(x.t().enabled(), last_up, "last_up={last_up}");
            let want = if last_up { [State::Starting, State::Running] } else { [State::Stopped, State::Stopped] };
            assert!(want.contains(&x.observed().await), "last_up={last_up}");
        }
    }

    // Ре-ревью: наш `up` подтверждён, затем отскок NDMS `disabled`→`running` дольше
    // `CONF_SETTLE` — самоизлечение двумя I-строками: «выключен не нами», затем «включён не
    // нами»; от нас только первый `up`. Мутация: без приёма включения → `enabled == false`.
    #[tokio::test(start_paused = true)]
    async fn tunnels_bounce_longer_than_settle_self_heals() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.settled().await;
        assert_eq!(x.ups(), [true]);
        crate::log::take_lines();
        x.disabled_burst().await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(2)).await;
        x.sync().await;
        assert!(!x.t().enabled());
        assert_eq!(logged("I ", NOT_US_DOWN).len(), 1);
        x.hooks(cap(11..=18, "Wireguard2", Be::N), true).await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(x.t().enabled());
        assert_eq!(logged("I ", NOT_US_ENABLE).len(), 1);
        assert_eq!(x.ups(), [true], "{:?}", x.posts());
    }

    // Ре-ревью: выключили между пробой включения и приёмом (хук уже в карте) — приём не
    // шлёт ничего, решает более новый хук: намерение «выключен». Мутация: приём по карте
    // `disabled` → `up:true`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_external_enable_aborts_when_map_disabled() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.intent(false).await;
        x.go();
        crate::log::take_lines();
        let t0 = Instant::now();
        x.hooks(cap(11..=18, "Wireguard2", Be::N), true).await;
        // Проба в полёте 2 с, её ответ уже снят (`running`); во время полёта интерфейс
        // выключили, а хук существования пометил карту грязной — приём видит свежий список.
        x.f.list_delay(Duration::from_secs(2));
        tokio::time::sleep_until(t0 + CONF_SETTLE + Duration::from_millis(500)).await;
        let down = cap(20..=23, "Wireguard2", Be::N);
        x.conf("disabled");
        x.w.ndms.ifaces().apply(Hook { kind: HookKind::IfCreated, id: "Other0".into(), system_name: "other0".into(), layer: String::new(), level: String::new(), address: String::new() });
        tokio::time::sleep(Duration::from_secs(6)).await;
        x.sync().await;
        assert_eq!(logged("I ", NOT_US_ENABLE).len(), 1, "проба не включила");
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        x.f.list_delay(Duration::ZERO);
        for (_, h) in down {
            x.ev(Event::Hook(h));
        }
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(!x.t().enabled());
        assert!(x.posts().is_empty(), "{:?}", x.posts());
    }

    // Встречный подъём, а через секунды снова `disabled` (отскок) — проба видит `disabled`,
    // намерение прежнее, W нет. Мутация: `ExternalEnable` до пробы вместе с подъёмом, не
    // снятым отскоком → красный (каждая по отдельности — `tunnels_window_truth_table`).
    #[tokio::test(start_paused = true)]
    async fn tunnels_r5_external_raise_bounce_keeps_intent_off() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.intent(false).await;
        x.go();
        crate::log::take_lines();
        x.hooks(cap(11..=11, "Wireguard2", Be::N), true).await;
        x.hooks(cap(20..=23, "Wireguard2", Be::N), true).await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(!x.t().enabled());
        assert_eq!(x.sent(), (0, 0));
        assert!(logged("I ", NOT_US_ENABLE).is_empty());
        assert!(logged("W ", NOT_US_UP).is_empty());
    }

    // Подъём без хука (хук потерян) — не доказательство включения не нами (решение 21.12
    // (б), п. 3): намерение прежнее, команд нет. Пробы конца окна у подтверждённой
    // остановки нет (П2), списка — тоже. Мутация: проба в конце окна при подтверждённой
    // команде → GET, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r5_raise_without_hook_no_probe_intent_kept() {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.go();
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        x.disabled_burst().await;
        crate::log::take_lines();
        x.conf("running");
        let gets = x.gets();
        x.after_window().await;
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(x.gets(), gets);
        assert!(logged("I ", NOT_US_ENABLE).is_empty());
        assert_eq!(x.ups(), [false]);
        assert!(!x.t().enabled());
    }

    // Мутация: проба сразу (без `CONF_SETTLE`) / без пробы / проба свежим списком → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_c1_external_disable_settles_to_intent_off() {
        for be in [Be::K, Be::N] {
            for dirty in [false, true] {
                let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
                x.go();
                // Карта снята, как после старта ядра.
                x.w.ndms.ifaces().snapshot(Duration::MAX).await.unwrap();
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
                // Решают хуки (решение владельца 21.12): список — только у грязной карты.
                let new: Vec<Req> = x.f.requests()[reqs..].to_vec();
                // nativewg: грязную карту снимает ещё страж endpoint на хуках пачки.
                assert!(new.len() <= usize::from(dirty), "{be:?} dirty={dirty}: {new:?}");
                assert!(new.iter().all(|r| r.method == "GET"));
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
        // Наш `up` подтверждён: отскок решают хуки, без списка — ни в окне, ни в его конце
        // (П2, решение владельца 21.12).
        x.hooks(cap(23..=27, "Wireguard2", Be::N), true).await;
        tokio::time::sleep_until(t0 + OWN_WINDOW - Duration::from_secs(1)).await;
        x.sync().await;
        assert_eq!(x.gets(), gets);
        x.after_window().await;
        assert_eq!(x.gets(), gets);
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
        // Намерение задача читает при разборе события: `Disable` — раньше следующей записи.
        x.sync().await;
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
            record::create(d, other.clone(), sample("other"), None, 1)?;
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
    // намерение остаются. Мутация: `Ok(None)` / нет `link` → строка 2 → красный. Снос без
    // хука не разбирается вовсе: встречные факты решают хуки (решение владельца 21.12).
    #[tokio::test(start_paused = true)]
    async fn tunnels_i2_destroyed_before_settle_keeps_removed_externally() {
        for hooked in [true] {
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

    // То же для включения не нами: «Выключить» между встречным подъёмом и пробой сильнее.
    // Мутация: запись без сверки `intent_rev` → `enabled == true`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i3_disable_after_raise_not_overwritten() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.intent(false).await;
        x.go();
        crate::log::take_lines();
        x.hooks(cap(11..=18, "Wireguard2", Be::N), true).await;
        x.intent(false).await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(!x.t().enabled());
        assert!(logged("I ", NOT_US_ENABLE).is_empty());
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

    // --- Поднятый включённый: WAN, перенацеливание, правка, приём (задача 14) ---

    /// Резолвер с подменяемым ответом: задача держит копию мира, ответ меняется по ходу.
    #[derive(Default)]
    struct SwapDns {
        answer: std::sync::Mutex<Option<Result<Vec<IpAddr>, String>>>,
        calls: AtomicUsize,
    }

    impl SwapDns {
        fn set(&self, r: Result<&str, &str>) {
            *self.answer.lock().unwrap() = Some(r.map(|a| vec![a.parse().unwrap()]).map_err(str::to_owned));
        }

        /// Несколько адресов; порядок в каждом ответе — следующий по кругу.
        fn set_all(&self, ips: &[&str]) {
            *self.answer.lock().unwrap() = Some(Ok(ips.iter().map(|a| a.parse().unwrap()).collect()));
        }
    }

    impl route::Resolve for SwapDns {
        fn resolve<'a>(
            &'a self,
            host: &'a str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<IpAddr>, String>> + Send + 'a>> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut answer = self.answer.lock().unwrap();
            let r = answer.clone().unwrap_or_else(|| Err(format!("{host}: нет ответа")));
            if let Some(Ok(ips)) = &mut *answer {
                ips.rotate_left(1);
            }
            Box::pin(async move { r })
        }
    }

    const V6_EP: &str = "[2001:db8::1]:51820";
    /// Ключ пира `sample` — 32 нулевых байта.
    const PEER_KEY: [u8; 32] = [0; 32];

    /// Пир записи в устройстве; `nets` — с сетями: без них `Boot` применяет запись заново.
    fn live(ep: &str, nets: bool) -> PeerStat {
        let allowed_ips = if nets { vec![("0.0.0.0".parse().unwrap(), 0)] } else { vec![] };
        PeerStat { public_key: PEER_KEY, endpoint: Some(ep.parse().unwrap()), last_handshake: None, rx: 0, tx: 0, allowed_ips }
    }

    impl Fx {
        /// Поднятый не нами при включённом намерении принят задачей (`Boot`): память шага —
        /// WAN `PPPoE0`, endpoint. Счёт запросов и команд — с нуля после.
        async fn adopted(&mut self) {
            self.go();
            self.ev(Event::Boot);
            self.sync().await;
            assert_eq!(self.reason(), None, "{:?}", self.lines());
            self.f.clear();
            self.lines_from = self.rec.lines().len();
        }

        /// Правка записи и событие `Edited` с прежней.
        async fn edit(&self, e: record::TunnelEdit) {
            let old = self.t();
            self.owned(move |d, id| record::edit(d, id, e, None)).await;
            self.ev(Event::Edited(Box::new(old)));
            self.sync().await;
        }

        fn rename(&self) -> record::TunnelEdit {
            record::TunnelEdit { name: Some("renamed".into()), ..record::TunnelEdit::default() }
        }

        fn new_mtu(&self) -> record::TunnelEdit {
            let i = self.t().interface().clone();
            let e = record::InterfaceEdit { private_key: None, addresses: i.addresses, mtu: 1380, dns: i.dns, awg: i.awg };
            record::TunnelEdit { interface: Some(e), ..record::TunnelEdit::default() }
        }

        fn swap_dns(&mut self) -> Arc<SwapDns> {
            let r = Arc::new(SwapDns::default());
            self.w.dns = r.clone();
            r
        }

        /// WAN `ISP2` (устройство `eth4`) поднят — в списке NDMS и в модели; `PPPoE0` — по `pppoe_up`.
        fn isp2(&self, pppoe_up: bool) -> Vec<WanChange> {
            self.f.set_iface("ISP2", json!({"state": "up", "address": "10.2.2.2"}));
            self.f.rule("\"name\":\"ISP2\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"eth4"}}}"#));
            std::fs::create_dir_all(self.w.sysfs.join("eth4")).unwrap();
            self.w.ndms.ifaces().mark_dirty();
            let mut map = map_from_fixture(KN1810);
            let mut i = map["PPPoE0"].clone();
            i.id = "ISP2".into();
            map.insert("ISP2".into(), i);
            if !pppoe_up {
                map.get_mut("PPPoE0").unwrap().ipv4 = "pending".into();
            }
            self.wan.lock().unwrap().update(&map, &BTreeSet::new(), &|_| Some("eth3".into()))
        }

        fn no_wan(&self) -> Vec<WanChange> {
            let mut map = map_from_fixture(KN1810);
            map.get_mut("PPPoE0").unwrap().ipv4 = "pending".into();
            self.wan.lock().unwrap().update(&map, &BTreeSet::new(), &|_| Some("eth3".into()))
        }

        fn own_hook(&self) -> Hook {
            Hook {
                kind: HookKind::IfLayerChanged,
                id: self.be.ndms().into(),
                system_name: self.be.kernel().into(),
                layer: "link".into(),
                level: "running".into(),
                address: String::new(),
            }
        }
    }

    // Мутация: условие `Running` (свежее рукопожатие) вместо `admin_up` → маршрут не
    // переезжает, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_q4_failover_moves_route_at_once() {
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        x.wg.set("opkgtun3", vec![peer(Some(now_unix() - 1000), 1, 1)]);
        x.adopted().await;
        assert_eq!(x.mem().active_wan.as_deref(), Some("PPPoE0"));
        let changes = x.isp2(false);
        assert!(changes.contains(&WanChange::Down("PPPoE0".into())), "{changes:?}");
        x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
        x.sync().await;
        let lines = x.lines();
        assert!(has(&lines, "route del 192.0.2.1/32"), "{lines:?}");
        assert!(has(&lines, "route replace 192.0.2.1/32 via 10.1.1.1 dev eth4"), "{lines:?}");
        assert!(x.ups().is_empty(), "{:?}", x.posts());
        assert_eq!(x.reason(), None);
        assert_eq!(x.mem().active_wan.as_deref(), Some("ISP2"));
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_q4_no_wan_left_keeps_interface_up() {
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        x.adopted().await;
        x.no_wan();
        x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
        x.sync().await;
        assert_eq!(x.reason(), Some(Reason::WanDown));
        assert_eq!(x.sent(), (0, 0), "{:?} {:?}", x.posts(), x.lines());
        // Явная привязка ждёт свой WAN, даже при поднятом другом.
        let mut x = fx(Be::K, "running", Some("amneziawg"), |c| c.wan = WanRef::Iface("PPPoE0".into())).await;
        x.adopted().await;
        x.isp2(false);
        x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
        x.sync().await;
        assert_eq!(x.reason(), Some(Reason::WanDown));
        assert_eq!(x.sent(), (0, 0), "{:?} {:?}", x.posts(), x.lines());
        // nativewg — маршрут ведёт прошивка.
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.adopted().await;
        x.isp2(false);
        x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
        x.sync().await;
        assert_eq!((x.reason(), x.sent()), (None, (0, 0)));
    }

    // Финальное ревью C1: PPPoE переподнялся (устройство `ppp0` пересоздано — строка
    // маршрута до endpoint ушла с ним), адрес endpoint тот же. Мутации: `place_route` с
    // «тот же — команд нет» / перерезолв kernel только на новом IP → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_c1_kernel_wan_recreated_route_replaced() {
        // Поднятый: `Wan(Up)` с тем же IP.
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        x.adopted().await;
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        assert!(has(&x.lines(), "route replace 192.0.2.1/32 via 10.1.1.1 dev ppp0"), "{:?}", x.lines());
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        assert_eq!(x.reason(), None);
        // Повтор `WanDown` по `Wan(Up)` — приём работающего.
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        x.adopted().await;
        x.no_wan();
        x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
        x.sync().await;
        assert_eq!(x.reason(), Some(Reason::WanDown));
        x.wan.lock().unwrap().update(&map_from_fixture(KN1810), &BTreeSet::new(), &|_| Some("ppp0".into()));
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        assert!(has(&x.lines(), "route replace 192.0.2.1/32 via 10.1.1.1 dev ppp0"), "{:?}", x.lines());
        assert!(x.ups().is_empty(), "{:?}", x.posts());
        assert_eq!(x.reason(), None);
    }

    // Финальное ревью I4: авто-режим после failover — вернулся предпочтительный WAN, тот же
    // адрес endpoint: путь обратно на него. Мутация: без сравнения выбора с активным →
    // kernel остаётся на ISP2 (маршрут через eth4), nativewg — без POST, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i4_auto_failback_to_preferred_wan() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "disabled", None, |_| {}).await;
            x.converge().await;
            assert_eq!(x.mem().active_wan.as_deref(), Some("PPPoE0"), "{be:?}");
            x.isp2(false);
            x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
            x.ev(Event::Wan(WanChange::Up("ISP2".into())));
            x.sync().await;
            assert_eq!(x.mem().active_wan.as_deref(), Some("ISP2"), "{be:?}");
            // PPPoE0 вернулся и предпочтительнее.
            let mut map = map_from_fixture(KN1810);
            let mut i = map["PPPoE0"].clone();
            i.id = "ISP2".into();
            map.insert("ISP2".into(), i);
            map.get_mut("PPPoE0").unwrap().priority = 10;
            let ch = x.wan.lock().unwrap().update(&map, &BTreeSet::new(), &|_| Some("eth3".into()));
            assert_eq!(ch, [WanChange::Up("PPPoE0".into())]);
            x.f.clear();
            x.lines_from = x.rec.lines().len();
            x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
            x.sync().await;
            assert_eq!(x.mem().active_wan.as_deref(), Some("PPPoE0"), "{be:?}");
            assert_eq!(x.reason(), None, "{be:?}");
            assert!(x.ups().is_empty(), "{be:?}: {:?}", x.posts());
            match be {
                Be::K => assert!(has(&x.lines(), "route replace 192.0.2.1/32 via 10.1.1.1 dev ppp0"), "{:?}", x.lines()),
                Be::N => assert!(x.posts().iter().any(|p| p.to_string().contains("\"connect\":true")), "{:?}", x.posts()),
            }
            // Ещё один `Wan(Up)` того же: выбор равен активному — у nativewg команд нет.
            if be == Be::N {
                x.f.clear();
                x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
                x.sync().await;
                assert!(x.posts().is_empty(), "{:?}", x.posts());
            }
        }
    }

    // Мутация: разбор WAN/родителя/хука до проверки `enabled` → команды, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_n5_external_tunnel_untouched_by_wan_parent_hook() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "running", Some("amneziawg"), |c| {
                if be == Be::N {
                    c.peer.endpoint = V6_EP.into();
                }
            })
            .await;
            x.wg.set(be.kernel(), vec![PeerStat { public_key: PEER_KEY, endpoint: Some("[2001:db8::9]:1".parse().unwrap()), last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![] }]);
            let dns = x.swap_dns();
            dns.set(Ok("192.0.2.7"));
            x.intent(false).await;
            x.isp2(false);
            x.go();
            for e in [
                Event::Wan(WanChange::Down("PPPoE0".into())),
                Event::Wan(WanChange::Up("ISP2".into())),
                Event::Wan(WanChange::Addr("ISP2".into())),
                Event::ParentUp,
                Event::Hook(x.own_hook()),
            ] {
                x.ev(e);
            }
            x.sync().await;
            tokio::time::sleep(OWN_WINDOW + Duration::from_secs(1)).await;
            x.ev(Event::Hook(x.own_hook()));
            x.sync().await;
            assert_eq!(x.sent(), (0, 0), "{be:?}: {:?} {:?}", x.posts(), x.lines());
            assert_eq!(dns.calls.load(std::sync::atomic::Ordering::SeqCst), 0, "{be:?}");
        }
    }

    // Мутация: перенацеливание nativewg на любой смене WAN (без сравнения адреса) / никогда
    // → красный. kernel на том же IP маршрут ставит всегда (C1) — его тест выше.
    #[tokio::test(start_paused = true)]
    async fn tunnels_q8_reresolve_on_wan_change_retargets_only_on_new_ip() {
        let mut x = fx(Be::N, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        let dns = x.swap_dns();
        dns.set(Ok("192.0.2.1"));
        x.converge().await;
        x.f.clear();
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        assert_eq!(x.posts(), Vec::<Value>::new());
        dns.set(Ok("192.0.2.7"));
        x.ev(Event::Wan(WanChange::Addr("PPPoE0".into())));
        x.sync().await;
        assert!(x.posts().iter().any(|p| p.to_string().contains("192.0.2.7:51820")), "{:?}", x.posts());
        assert_eq!(x.mem().endpoint, Some("192.0.2.7:51820".parse().unwrap()));
        assert_eq!(x.reason(), None);

        let mut x = fx(Be::K, "running", Some("amneziawg"), |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        let dns = x.swap_dns();
        dns.set(Ok("192.0.2.1"));
        x.adopted().await;
        dns.set(Ok("192.0.2.7"));
        x.ev(Event::Wan(WanChange::Addr("PPPoE0".into())));
        x.sync().await;
        let lines = x.lines();
        assert!(has(&lines, "set opkgtun3 peer AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= endpoint 192.0.2.7:51820"), "{lines:?}");
        assert!(has(&lines, "route del 192.0.2.1/32"), "{lines:?}");
        assert!(has(&lines, "route replace 192.0.2.7/32"), "{lines:?}");
        assert_eq!(x.posts(), Vec::<Value>::new());
        assert_eq!(x.mem().endpoint, Some("192.0.2.7:51820".parse().unwrap()));
        assert_eq!(x.reason(), None);
    }

    // pingcheck B11: адрес держится, пока он среди ответов, а смена WAN kernel перенацеливает и на нём (C1).
    // Мутация: первый адрес ответа вместо прежнего → `awg set` и POST с другим, красный.
    #[tokio::test(start_paused = true)]
    async fn wan_change_keeps_address_still_in_answer() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
            let dns = x.swap_dns();
            dns.set_all(&["192.0.2.1", "192.0.2.7"]);
            x.converge().await;
            let ep = x.mem().endpoint.unwrap();
            for _ in 0..3 {
                x.f.clear();
                x.lines_from = x.rec.lines().len();
                x.ev(Event::Wan(WanChange::Addr("PPPoE0".into())));
                x.sync().await;
                assert_eq!(x.mem().endpoint, Some(ep), "{be:?}");
                assert_eq!(x.posts(), Vec::<Value>::new(), "{be:?}");
                let route = format!("route replace {}/32", ep.ip());
                assert_eq!(has(&x.lines(), &route), be == Be::K, "{be:?}: {:?}", x.lines());
                assert!(!has(&x.lines(), "route del"), "{be:?}: {:?}", x.lines());
            }
        }
    }

    // Перенацеливание nativewg — команды NDMS: их хуки повтором отказа не служат, чужой хук после
    // своего окна — служит. Мутация: своё окно не открыто → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_q8_native_retarget_opens_own_window() {
        let mut x = fx(Be::N, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        let dns = x.swap_dns();
        dns.set(Ok("192.0.2.1"));
        x.converge().await;
        tokio::time::sleep(OWN_WINDOW * 2).await;
        dns.set(Ok("192.0.2.7"));
        x.f.rule("192.0.2.7", Reply::Transport);
        x.ev(Event::Wan(WanChange::Addr("PPPoE0".into())));
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        x.f.clear_rules();
        x.f.clear();
        x.ev(Event::World);
        x.sync().await;
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.ev(Event::World);
        x.sync().await;
        assert!(!x.posts().is_empty());
    }

    // Отказ резолва: nativewg — команд нет; kernel — маршрут на известный адрес (C1).
    #[tokio::test(start_paused = true)]
    async fn tunnels_q8_resolve_failure_keeps_running() {
        for be in [Be::N, Be::K] {
            let mut x = fx(be, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
            let dns = x.swap_dns();
            dns.set(Ok("192.0.2.1"));
            x.converge().await;
            x.f.clear();
            x.lines_from = x.rec.lines().len();
            dns.set(Err("SERVFAIL"));
            crate::log::take_lines();
            x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
            x.sync().await;
            assert_eq!(logged("W ", "SERVFAIL").len(), 1, "{be:?}");
            assert_eq!(x.reason(), None);
            assert_eq!(x.posts(), Vec::<Value>::new(), "{be:?}");
            assert_eq!(has(&x.lines(), "route replace 192.0.2.1/32"), be == Be::K, "{be:?}: {:?}", x.lines());
            assert_eq!(x.mem().endpoint, Some("192.0.2.1:51820".parse().unwrap()));
        }
    }

    // Финальное ревью (minor): правка endpoint nativewg — новый адрес в памяти задачи, и
    // перерезолв на тот же новый адрес команд не шлёт. Мутация: память не обновлена →
    // `endpoint` прежний, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_native_endpoint_edit_updates_mem() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.converge().await;
        let p = x.t().peer().clone();
        let e = record::PeerEdit {
            public_key: p.public_key,
            preshared_key: None,
            endpoint: "192.0.2.9:51820".into(),
            allowed_ips: p.allowed_ips,
            persistent_keepalive: p.persistent_keepalive,
        };
        x.edit(record::TunnelEdit { peer: Some(e), ..record::TunnelEdit::default() }).await;
        assert_eq!(x.reason(), None);
        assert_eq!(x.mem().endpoint, Some("192.0.2.9:51820".parse().unwrap()));
        x.f.clear();
        x.ev(Event::Wan(WanChange::Addr("PPPoE0".into())));
        x.sync().await;
        assert_eq!(x.posts(), Vec::<Value>::new());
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_b18_parent_up_reroutes_child() {
        let parent: TunnelId = PARENT.parse().unwrap();
        let x = child_with(&parent, "disabled", "running", Some("amneziawg")).await;
        x.ev(Event::ParentUp);
        x.sync().await;
        let lines = x.lines();
        assert!(has(&lines, "set opkgtun3 peer"), "{lines:?}");
        assert!(has(&lines, "route replace 192.0.2.1/32 dev opkgtun4"), "{lines:?}");
        assert!(has(&lines, "route replace unreachable 192.0.2.1/32"), "{lines:?}");
        assert_eq!(x.posts(), Vec::<Value>::new());
        assert_eq!(x.reason(), None);
    }

    // Мутация: `Boot` у поднятого — холодный старт / обычный шаг → `link del`/POST, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b6_boot_adopt_syncs_without_recreate() {
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        let lines = x.lines();
        assert!(has(&lines, &format!("{AWG} syncconf")), "{lines:?}");
        assert!(!has(&lines, "link del") && !has(&lines, "link add"), "{lines:?}");
        assert_eq!(x.posts(), Vec::<Value>::new());
        assert_eq!(x.reason(), None);
        // nativewg: перерезолв на адрес пира в ядре — тот же, команд нет; другой (DDNS
        // сменился, пока ядро стояло) — перенацеливание. Мутация: `Boot` без перерезолва →
        // второй случай без POST, красный.
        for (at, moved) in [("192.0.2.1:51820", false), ("192.0.2.200:51820", true)] {
            let mut x = fx(Be::N, "running", None, |_| {}).await;
            x.wg.set("nwg2", vec![live(at, true)]);
            x.go();
            x.ev(Event::Boot);
            x.sync().await;
            assert_eq!(x.posts().iter().any(|p| p.to_string().contains("192.0.2.1:51820")), moved, "{:?}", x.posts());
            assert_eq!(x.ups(), Vec::<bool>::new());
            assert_eq!(x.reason(), None);
        }
    }

    // Ре-ревью: nativewg после рестарта ядра — активный WAN из текущего выбора, failback
    // работает. Мутация: `Boot` без заполнения → активный неизвестен, `connect` нет, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_boot_native_fills_active_wan_failback_works() {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.wg.set("nwg2", vec![live("192.0.2.1:51820", true)]);
        x.isp2(false);
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        assert_eq!(x.mem().active_wan.as_deref(), Some("ISP2"));
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        let mut map = map_from_fixture(KN1810);
        let mut i = map["PPPoE0"].clone();
        i.id = "ISP2".into();
        map.insert("ISP2".into(), i);
        map.get_mut("PPPoE0").unwrap().priority = 10;
        let ch = x.wan.lock().unwrap().update(&map, &BTreeSet::new(), &|_| Some("eth3".into()));
        assert_eq!(ch, [WanChange::Up("PPPoE0".into())]);
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        assert_eq!(x.mem().active_wan.as_deref(), Some("PPPoE0"));
        assert!(x.posts().iter().any(|p| p.to_string().contains("\"connect\":true")), "{:?}", x.posts());
    }

    // Ре-ревью: kernel, привязанный к другому WAN, на `Wan(Up|Addr)` чужого WAN не трогается;
    // привязанный к этому — маршрут заново. Мутация: перерезолв на любой WAN → команды, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_kernel_reresolve_only_own_or_auto_wan() {
        for (bound, touched) in [("ISP2", false), ("PPPoE0", true)] {
            let mut x = fx(Be::K, "disabled", None, |c| c.wan = WanRef::Iface(bound.into())).await;
            x.isp2(true);
            x.converge().await;
            x.f.clear();
            x.lines_from = x.rec.lines().len();
            x.ev(Event::Wan(WanChange::Addr("PPPoE0".into())));
            x.sync().await;
            assert_eq!(has(&x.lines(), "route replace"), touched, "{bound}: {:?}", x.lines());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_r20_boot_enabled_but_disabled_starts_with_info_line() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "disabled", None, |_| {}).await;
            crate::log::take_lines();
            x.go();
            x.ev(Event::Boot);
            x.sync().await;
            assert_eq!(x.ups(), [true], "{be:?}");
            assert_eq!(x.reason(), None);
            assert_eq!(logged("I ", "интерфейс выключен — поднимаю").len(), 1, "{be:?}");
        }
    }

    // Финальное ревью (declined#2): запись NDMS по `link` пропала, пока ядро не работало, —
    // `Boot` её не пересоздаёт. Мутация: без проверки записи на `Boot` → создание/импорт,
    // красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_boot_link_record_gone_removed_externally() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "disabled", None, |_| {}).await;
            x.f.drop_iface(be.ndms());
            x.w.ndms.ifaces().mark_dirty();
            x.go();
            x.ev(Event::Boot);
            x.sync().await;
            assert_eq!(x.reason(), Some(Reason::RemovedExternally), "{be:?}");
            assert_eq!(x.posts(), Vec::<Value>::new(), "{be:?}");
            assert!(x.t().link().is_none(), "{be:?}");
            assert!(x.t().enabled(), "{be:?}");
        }
    }

    // Мутация: `Boot` при `!enabled` без W / со стопом → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r5_boot_disabled_but_up_untouched_one_w() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
            x.intent(false).await;
            crate::log::take_lines();
            x.go();
            x.ev(Event::Boot);
            x.sync().await;
            assert_eq!(x.sent(), (0, 0), "{be:?}: {:?}", x.posts());
            assert_eq!(logged("W ", NOT_US_UP).len(), 1, "{be:?}");
            assert_eq!(x.observed().await, State::External);
        }
    }

    // Мутации: имя — стоп/старт; `default_route` не шлётся; `interface` у kernel без
    // перезапуска; у выключенного kernel — команды → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_edit_matrix() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
            x.adopted().await;
            x.edit(x.rename()).await;
            let posts = x.posts();
            assert_eq!(posts.len(), 1, "{be:?}: {posts:?}");
            assert!(posts[0].to_string().contains("\"description\":\"renamed [awgm:t-aaaaaa]\""), "{posts:?}");
            assert!(x.ups().is_empty() && x.lines().is_empty(), "{be:?}: {:?}", x.lines());
            assert_eq!(x.reason(), None);
        }
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        x.adopted().await;
        x.edit(record::TunnelEdit { default_route: Some(true), ..record::TunnelEdit::default() }).await;
        let posts = x.posts();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0], json!({"ip": {"route": posts[0]["ip"]["route"].clone()}}));
        assert!(x.lines().is_empty(), "{:?}", x.lines());

        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        x.adopted().await;
        x.edit(x.new_mtu()).await;
        let lines = x.lines();
        assert_eq!(x.ups(), [false, true], "{:?}", x.posts());
        assert!(has(&lines, &format!("{AWG} setconf")) && !has(&lines, "syncconf"), "{lines:?}");
        assert_eq!(x.reason(), None);

        let mut x = fx(Be::K, "disabled", Some("tun"), |_| {}).await;
        x.intent(false).await;
        x.go();
        x.edit(x.new_mtu()).await;
        assert_eq!(x.sent(), (0, 0), "{:?}", x.posts());
        assert_eq!(x.reason(), None);
    }

    // Мутация: команда до `prove` → POST, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i4_rename_of_unlabelled_record_sends_nothing() {
        for (be, dev) in [(Be::N, None), (Be::K, Some("tun"))] {
            let mut x = fx(be, "running", dev, |_| {}).await;
            x.iface(be.ndms(), "tun", "running");
            x.go();
            x.edit(x.rename()).await;
            assert_eq!(x.sent(), (0, 0), "{be:?}: {:?}", x.posts());
            assert_eq!(x.reason(), Some(Reason::Foreign(be.ndms().into())), "{be:?}");
        }
    }

    // Мутация: без `confirm` (запись по карте) → POST по отсутствующей, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i4_edit_when_record_absent_sends_nothing() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
            x.go();
            // Карта видела запись: решение по ней прошло бы мимо сноса.
            x.w.ndms.ifaces().snapshot(Duration::MAX).await.unwrap();
            x.f.drop_iface(be.ndms());
            x.edit(x.rename()).await;
            assert_eq!(x.sent(), (0, 0), "{be:?}: {:?}", x.posts());
            assert_eq!(x.reason(), Some(Reason::RemovedExternally), "{be:?}");
        }
    }

    // Мутация: страж без сравнения / и в своём окне / и для IPv4 → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_native_v6_endpoint_guard_resets_on_hook() {
        let stat = |ep: &str| vec![PeerStat { public_key: PEER_KEY, endpoint: Some(ep.parse().unwrap()), last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![] }];
        let guard = format!("{WG} set nwg2 peer AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= endpoint {V6_EP}");
        // Иной endpoint — одна команда `wg set`, в NDMS ничего.
        let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = V6_EP.into()).await;
        x.wg.set("nwg2", stat("[2001:db8::9]:51820"));
        x.go();
        x.ev(Event::Hook(x.own_hook()));
        x.sync().await;
        assert_eq!(x.lines(), std::slice::from_ref(&guard));
        assert_eq!(x.posts(), Vec::<Value>::new());
        // Тот же — команд нет.
        let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = V6_EP.into()).await;
        x.wg.set("nwg2", stat(V6_EP));
        x.go();
        x.ev(Event::Hook(x.own_hook()));
        x.sync().await;
        assert_eq!(x.sent(), (0, 0));
        // IPv4 — тоже: его адрес ведёт сам NDMS.
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.wg.set("nwg2", stat("192.0.2.9:51820"));
        x.go();
        x.ev(Event::Hook(x.own_hook()));
        x.sync().await;
        assert_eq!(x.sent(), (0, 0));
        // В своём окне — команд нет; после него — есть.
        let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = V6_EP.into()).await;
        x.wg.set("nwg2", stat("[2001:db8::9]:51820"));
        x.go();
        x.edit(x.rename()).await;
        assert_eq!(x.posts().len(), 1);
        x.ev(Event::Hook(x.own_hook()));
        x.sync().await;
        assert!(x.lines().is_empty(), "{:?}", x.lines());
        x.after_window().await;
        x.ev(Event::Hook(x.own_hook()));
        x.sync().await;
        assert_eq!(x.lines(), [guard]);
    }

    // CARRY задачи 13 (t2): выключение в веб-морде в окне правки имени — без `up`/`down` —
    // разбирается пробой через `CONF_SETTLE` (стенд 21.12 08:41). Мутация: поглощение в
    // любом своём окне → проба только в конце окна, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_t2_window_after_name_edit_still_settles() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "disabled", None, |_| {}).await;
            x.settled().await;
            x.edit(x.rename()).await;
            let t0 = Instant::now();
            let posts = x.posts().len();
            assert!(x.posts()[posts - 1].to_string().contains("renamed"), "{be:?}: {:?}", x.posts());
            tokio::time::sleep(Duration::from_secs(10)).await;
            x.disabled_burst().await;
            tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
            x.sync().await;
            assert!(!x.t().enabled(), "{be:?}");
            assert!(Instant::now() < t0 + OWN_WINDOW);
            assert_eq!(x.posts().len(), posts, "{be:?}");
        }
    }

    // --- Неприменённая правка (`stale`), ревью задачи 14 ---

    impl Fx {
        async fn stale(&self, on: bool) {
            self.owned(move |d, id| record::set_stale(d, id, on)).await;
        }

        fn batch_text(&self) -> String {
            self.posts().iter().map(Value::to_string).collect::<Vec<_>>().join("\n")
        }
    }

    fn peer_edit(t: &Tunnel, f: impl FnOnce(&mut record::PeerEdit)) -> record::TunnelEdit {
        let p = t.peer().clone();
        let mut e = record::PeerEdit {
            public_key: p.public_key,
            preshared_key: None,
            endpoint: p.endpoint,
            allowed_ips: p.allowed_ips,
            persistent_keepalive: p.persistent_keepalive,
        };
        f(&mut e);
        record::TunnelEdit { peer: Some(e), ..record::TunnelEdit::default() }
    }

    fn to_pppoe() -> record::TunnelEdit {
        record::TunnelEdit { wan: Some(WanRef::Iface("PPPoE0".into())), ..record::TunnelEdit::default() }
    }

    // Ревью круга 7, N6: ядро упало между запросами смены сервера или WAN — пир стоит без сетей, `stale` не
    // записан. Старт ядра видит это по устройству и применяет запись целиком; отказ оставляет повтор.
    // Мутация: без признака / признак не сохранён → красный.
    #[tokio::test]
    async fn tunnels_n6_boot_restores_nets_lost_between_edit_requests() {
        for (ok, wan) in [(true, false), (false, false), (true, true), (false, true)] {
            let mut x = fx(Be::N, "running", None, |c| c.peer.persistent_keepalive = Some("25".into())).await;
            x.f.peer_lag(u32::MAX);
            let old = x.t();
            let ep = if wan { "192.0.2.1:51820" } else { "192.0.2.77:2408" };
            let e = if wan { to_pppoe() } else { peer_edit(&old, |p| p.endpoint = ep.into()) };
            x.owned(move |d, id| record::edit(d, id, e, None)).await;
            tokio::select! {
                _ = native::apply_edit(&x.w, &x.id, &old, None) => panic!("ядро должно упасть во время ожидания"),
                () = x.f.wait_reqs(|r| r.iter().any(|q| q.method == "GET" && q.path.ends_with("/wireguard/peer"))) => {}
            }
            assert!(x.batch_text().contains(ep) && !x.batch_text().contains("allow-ips"), "{}", x.batch_text());
            assert!(!x.t().stale());
            x.wg.set("nwg2", vec![live(ep, false)]);
            x.f.clear();
            if !ok {
                x.f.rule("allow-ips", Reply::Status("nope"));
            }
            x.go();
            x.ev(Event::Boot);
            x.sync().await;
            let text = x.batch_text();
            assert!(text.contains("allow-ips") && text.contains(r#""keepalive-interval":{"interval":25}"#), "{text}");
            assert!(!text.contains(r#"=","no":true}"#), "{text}");
            assert_eq!((x.t().stale(), x.reason().is_some()), (!ok, !ok), "{:?}", x.reason());
        }
    }

    // Адрес IPv6 после правки полей пира — из памяти, пустой (рестарт ядра) — из устройства; DNS нет.
    // Адрес IPv4 держит сам NDMS. Мутация: только память / резолв / адрес не передан / `wg set` и для
    // IPv4 → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_v6_endpoint_after_edit_from_memory_or_device() {
        for mem in [true, false] {
            let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
            let dns = x.swap_dns();
            dns.set(Ok("2001:db8::1"));
            x.wg.set("nwg2", vec![live(V6_EP, true)]);
            if mem {
                x.adopted().await;
                x.wg.set("nwg2", vec![live(conf::NDMS_ENDPOINT_PLACEHOLDER, true)]);
            } else {
                x.go();
            }
            let calls = dns.calls.load(std::sync::atomic::Ordering::SeqCst);
            x.edit(peer_edit(&x.t(), |p| p.persistent_keepalive = Some("25".into()))).await;
            assert_eq!(x.lines(), [format!("{WG} set nwg2 peer {} endpoint {V6_EP}", forms::base64(&PEER_KEY))], "{mem}");
            assert_eq!(dns.calls.load(std::sync::atomic::Ordering::SeqCst), calls);
            assert_eq!(x.reason(), None);
        }
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.wg.set("nwg2", vec![live("192.0.2.1:51820", true)]);
        x.adopted().await;
        x.edit(peer_edit(&x.t(), |p| p.persistent_keepalive = Some("25".into()))).await;
        assert_eq!((x.posts().len(), x.lines().len()), (1, 0), "{:?}", x.lines());
    }

    // Смена WAN ставит нового пира на адрес из памяти или из устройства, DNS нет. `0.0.0.0` в
    // устройстве — не адрес: резолв. Мутация: адрес не передан / только IPv6 / `0.0.0.0` в счёт →
    // красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_wan_edit_renews_peer_at_known_endpoint() {
        for (mem, at, resolved) in [(true, "192.0.2.5:51820", false), (false, "192.0.2.5:51820", false), (false, "0.0.0.0:51820", true)] {
            let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
            let dns = x.swap_dns();
            dns.set(Ok("192.0.2.5"));
            x.wg.set("nwg2", vec![live(at, true)]);
            if mem {
                x.adopted().await;
                x.wg.set("nwg2", vec![]);
            } else {
                x.go();
            }
            let calls = dns.calls.load(std::sync::atomic::Ordering::SeqCst);
            x.edit(to_pppoe()).await;
            assert_eq!(x.reason(), None);
            let text = x.batch_text();
            assert!(text.contains(r#""no":true"#) && text.contains(r#""endpoint":{"address":"192.0.2.5:51820"}"#), "{text}");
            assert_eq!(dns.calls.load(std::sync::atomic::Ordering::SeqCst) - calls, usize::from(resolved), "{mem} {at}");
            assert_eq!(x.mem().endpoint, Some("192.0.2.5:51820".parse().unwrap()));
        }
    }

    // Состояние после смены WAN показывает новый: явная привязка — она, и когда это не WAN модели
    // (`Wireguard0`), авто — выбор модели. Списков сверх обычной правки нет, событие WAN после неё
    // лишнего не шлёт. Мутация: память прежняя / явная только из модели → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_wan_edit_updates_active_wan() {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.wg.set("nwg2", vec![live("192.0.2.1:51820", true)]);
        x.adopted().await;
        let mut lists = Vec::new();
        x.edit(x.rename()).await;
        lists.push(x.gets());
        for (wan, active) in [(WanRef::Iface("Wireguard0".into()), "Wireguard0"), (WanRef::Auto, "PPPoE0")] {
            let before = x.gets();
            x.edit(record::TunnelEdit { wan: Some(wan), ..record::TunnelEdit::default() }).await;
            assert_eq!(x.reason(), None);
            assert_eq!(observe(&x.w, &x.t(), &x.mem()).await.active_wan.as_deref(), Some(active));
            lists.push(x.gets() - before);
        }
        // Чтение адреса пира — одно на смену, список — один, как у любой правки.
        assert_eq!(lists, [1, 2, 2]);
        let posts = x.posts().len();
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        assert_eq!(x.posts().len(), posts, "{:?}", x.posts());
    }

    // Отказ правки и лежащая запись память не меняют; поднятая не нами — меняет. Мутация: без
    // проверки итога / без проверки, что поднята → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_wan_edit_keeps_active_wan_unless_applied_to_raised() {
        for (conf, enabled, ok, want) in [
            ("running", true, true, "Wireguard0"),
            ("running", false, true, "Wireguard0"),
            ("running", true, false, "PPPoE0"),
            ("disabled", false, true, "PPPoE0"),
        ] {
            let mut x = fx(Be::N, "running", None, |_| {}).await;
            x.wg.set("nwg2", vec![live("192.0.2.1:51820", true)]);
            x.adopted().await;
            x.intent(enabled).await;
            x.conf(conf);
            if !ok {
                x.f.rule("allow-ips", Reply::Status("nope"));
            }
            // Вместе с сервером: правка лежащей тоже применяется.
            let e = peer_edit(&x.t(), |p| p.endpoint = "192.0.2.7:2408".into());
            x.edit(record::TunnelEdit { wan: Some(WanRef::Iface("Wireguard0".into())), ..e }).await;
            assert_eq!(x.mem().active_wan.as_deref(), Some(want), "{conf} {enabled} {ok}");
        }
    }

    // Полное применение до нового резолва: имя не разрешилось — пир остаётся на прежнем IPv6-адресе,
    // а не на заглушке. Мутация: адрес не передан → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_v6_endpoint_survives_reapply_without_dns() {
        let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        x.swap_dns().set(Err("SERVFAIL"));
        x.wg.set("nwg2", vec![live(V6_EP, true)]);
        x.stale(true).await;
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        assert_eq!(x.lines(), [format!("{WG} set nwg2 peer {} endpoint {V6_EP}", forms::base64(&PEER_KEY))]);
        assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
    }

    // Смена IPv6-сервера не применилась: в памяти ещё прежний, повтор ставит новый — из записи.
    // Мутация: память раньше записи → `wg set` прежнего, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_v6_endpoint_after_failed_server_change_is_the_new_one() {
        let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = V6_EP.into()).await;
        x.wg.set("nwg2", vec![live(V6_EP, true)]);
        x.adopted().await;
        x.f.rule("\"endpoint\"", Reply::Status("nope"));
        x.edit(peer_edit(&x.t(), |p| p.endpoint = "[2001:db8::2]:51820".into())).await;
        assert!(x.t().stale());
        x.f.clear_rules();
        x.ev(Event::Enable);
        x.sync().await;
        assert!(!x.t().stale());
        let lines = x.lines();
        assert!(!lines.is_empty() && lines.iter().all(|l| l.ends_with("endpoint [2001:db8::2]:51820")), "{lines:?}");
    }

    // Ревью круга 8, N10: сервер задан именем, новый пир встал, а сети отвергнуты — прежний
    // IPv6-адрес новому пиру повтор не ставит. Отказ правки без смены сервера, и смены WAN, адрес не
    // забывает.
    // Мутация: память не забыта / забыта при любом отказе → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_v6_endpoint_of_old_server_forgotten_after_failed_change() {
        for case in ["сервер", "сети", "WAN"] {
            let moved = case == "сервер";
            let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
            let dns = x.swap_dns();
            dns.set(Ok("2001:db8::1"));
            x.wg.set("nwg2", vec![live(V6_EP, true)]);
            x.adopted().await;
            x.f.rule("allow-ips", Reply::Status("nope"));
            if moved {
                dns.set(Ok("192.0.2.77"));
            }
            let e = match case {
                "сервер" => peer_edit(&x.t(), |p| p.endpoint = "other.example.com:51820".into()),
                "сети" => peer_edit(&x.t(), |p| p.allowed_ips = vec!["10.0.0.0/8".into()]),
                _ => to_pppoe(),
            };
            x.edit(e).await;
            assert!(x.t().stale());
            // Новый пир — с заглушкой и без сетей.
            x.wg.set("nwg2", vec![live(conf::NDMS_ENDPOINT_PLACEHOLDER, false)]);
            x.lines_from = x.rec.lines().len();
            x.f.clear_rules();
            x.ev(Event::Enable);
            x.sync().await;
            assert!(!x.t().stale());
            let lines = x.lines();
            assert_eq!(lines.is_empty(), moved, "{case}: {lines:?}");
            if !moved {
                // Первым — ещё до перенацеливания: повтор с адресом из памяти.
                assert_eq!(lines.len(), 2, "{lines:?}");
            }
            assert_eq!(x.mem().endpoint, Some(if moved { "192.0.2.77:51820" } else { V6_EP }.parse().unwrap()));
        }
    }

    // CARRY задачи 11/12: неприменённая правка видна причиной, переживает время без
    // повтора и применяется заново по событию таблицы. Мутация: `stale` не повод повтора по
    // таблице → описание не дослано, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_failed_edit_reapplied_by_event() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
            x.adopted().await;
            x.f.rule("description", Reply::Transport);
            x.edit(x.rename()).await;
            assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{be:?}: {:?}", x.reason());
            assert!(x.t().stale(), "{be:?}");
            assert_eq!(x.posts().len(), 1);
            x.f.clear_rules();
            tokio::time::sleep(Duration::from_secs(3600)).await;
            x.sync().await;
            assert_eq!(x.posts().len(), 1, "{be:?}");
            x.ev(Event::World);
            x.sync().await;
            assert!(x.posts()[1].to_string().contains("renamed"), "{be:?}: {:?}", x.posts());
            assert!(!x.t().stale(), "{be:?}");
            // Причину снял факт приёма (ревью I3), а не применение.
            assert_eq!(x.reason(), None, "{be:?}");
            assert!(x.ups().is_empty(), "{be:?}: {:?}", x.posts());
        }
    }

    // Смена сервера снимает пира. Снятие прошло, постановка — нет: запись не применена, и
    // второй проход ставит пира целиком, с новым сервером и `connect`. Повод — тот же, что у
    // смены ключа: отказ NDMS повторяют действия пользователя, обрыв — и события таблицы.
    // Так же — отказ второго запроса, с сетями и keepalive: повтор возвращает и их. Мутация:
    // полное применение без пира / без старта после него / отказ второго не в счёт → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_endpoint_edit_half_done_peer_restored_by_second_pass() {
        for (at, reply, again) in [
            ("\"endpoint\"", Reply::Status("nope"), Event::Enable),
            ("\"endpoint\"", Reply::Transport, Event::World),
            ("allow-ips", Reply::Status("nope"), Event::Enable),
            ("allow-ips", Reply::Transport, Event::World),
        ] {
            let mut x = fx(Be::N, "running", Some("amneziawg"), |_| {}).await;
            x.adopted().await;
            let p = x.t().peer().clone();
            let no = format!(r#"{{"key":"{}","no":true}}"#, p.public_key);
            x.f.rule(at, reply);
            let e = record::PeerEdit {
                public_key: p.public_key,
                preshared_key: None,
                endpoint: "192.0.2.77:2408".into(),
                allowed_ips: p.allowed_ips,
                persistent_keepalive: Some("25".into()),
            };
            x.edit(record::TunnelEdit { peer: Some(e), ..record::TunnelEdit::default() }).await;
            assert!(x.batch_text().contains(&no), "{}", x.batch_text());
            assert!(x.t().stale());
            assert!(x.reason().is_some());
            // Пира на устройстве нет, либо он там без сетей: второму проходу всё равно.
            x.wg.set("nwg2", vec![]);
            x.f.clear_rules();
            let sent = x.posts().len();
            // Событие таблицы внутри своего окна — эхо, не повод.
            tokio::time::sleep(Duration::from_secs(3600)).await;
            x.ev(again);
            x.sync().await;
            let second = json!(x.posts()[sent..]).to_string();
            let ep = r#""endpoint":{"address":"192.0.2.77:2408"}"#;
            for want in ["allow-ips", "keepalive-interval", ep, r#""connect":"#] {
                assert!(second.contains(want), "{want}: {second}");
            }
            assert!(!second.contains(&no), "{second}");
            assert!(!x.t().stale());
            assert_eq!(x.reason(), None);
        }
    }

    // C1: детерминированный отказ полного применения не держит шаг. Мутация: отказ
    // применения — конец шага → `up:false` не ушёл, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_c1_stale_rejected_disable_still_stops() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
            x.adopted().await;
            x.f.rule("description", Reply::Status("nope"));
            x.edit(x.rename()).await;
            assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{be:?}: {:?}", x.reason());
            assert!(x.t().stale());
            x.intent(false).await;
            x.ev(Event::Disable);
            x.sync().await;
            assert_eq!(x.ups(), [false], "{be:?}: {:?}", x.posts());
            assert!(x.t().stale(), "{be:?}");
        }
    }

    // C1, вариант «Старт»: отказ полного применения не держит старт. Мутация: отказ —
    // конец шага → `up:true` не ушёл, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_c1_stale_rejected_enable_still_starts() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "disabled", None, |_| {}).await;
            x.intent(false).await;
            x.f.rule("description", Reply::Status("nope"));
            x.go();
            x.edit(x.rename()).await;
            assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{be:?}: {:?}", x.reason());
            assert!(x.t().stale());
            x.intent(true).await;
            x.ev(Event::Enable);
            x.sync().await;
            assert_eq!(x.ups(), [true], "{be:?}: {:?}", x.posts());
            assert!(x.t().stale(), "{be:?}");
        }
    }

    // Р5: поднятый не нами при «выключен» полным применением не трогается ни по одному
    // поводу; `stale` остаётся. Мутация: без проверки → POST, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r5_external_running_not_reapplied() {
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
            x.intent(false).await;
            x.stale(true).await;
            x.go();
            x.ev(Event::Boot);
            x.ev(Event::KmodLoaded);
            x.sync().await;
            x.edit(x.rename()).await;
            assert_eq!(x.sent(), (0, 0), "{be:?}: {:?}", x.posts());
            assert!(x.t().stale(), "{be:?}");
            // Карта не прочитана — неизвестно, лежит ли: применение и не начинается (его отказ
            // оставил бы причину). Мутация: молчащая карта = «лежит» → красный.
            x.f.rule("", Reply::FailList);
            x.w.ndms.ifaces().mark_dirty();
            x.ev(Event::KmodLoaded);
            x.sync().await;
            assert_eq!((x.sent(), x.reason()), ((0, 0), None), "{be:?}: {:?}", x.posts());
        }
    }

    impl Fx {
        /// Адрес сервера в последнем конфиге `awg setconf`.
        fn setconf_endpoint(&self) -> String {
            let calls = self.rec.calls();
            let (_, _, conf) = calls.iter().rfind(|(_, args, _)| args[0] == "setconf").expect("setconf");
            let conf = String::from_utf8(conf.clone().unwrap()).unwrap();
            conf.lines().find_map(|l| l.strip_prefix("Endpoint = ")).unwrap().to_owned()
        }

        /// Поднятый kernel на `HOST`, разрешённом в 192.0.2.5; DNS после — молчит.
        async fn kernel_dns_lost() -> (Fx, Arc<SwapDns>) {
            let mut x = fx(Be::K, "running", Some("amneziawg"), |c| c.peer.endpoint = format!("{HOST}:51820")).await;
            let dns = x.swap_dns();
            dns.set(Ok("192.0.2.5"));
            x.adopted().await;
            x.wg.set("opkgtun3", vec![live("192.0.2.5:51820", true)]);
            dns.set(Err("нет ответа"));
            (x, dns)
        }

        /// Ядро перезапущено: новая задача, память пуста.
        async fn rebooted(&mut self) {
            self.go();
            self.ev(Event::Boot);
            self.sync().await;
        }

        fn new_server(&self) -> record::TunnelEdit {
            let key = forms::base64(&[7; 32]);
            let mut e = peer_edit(&self.t(), |p| (p.endpoint, p.public_key) = ("other.example:443".into(), key));
            e.interface = self.new_mtu().interface;
            e
        }
    }

    // Р14, R065: правка MTU или порта сервера у поднятого kernel при молчащем DNS. Имя прежнее —
    // холодный старт на адресе, на котором туннель работает: из памяти, после рестарта ядра — из
    // устройства. DNS отвечает — на новом. Мутация: отказ DNS → правка не применена / адрес
    // прежний и при ответе DNS / порт прежний / без адреса из устройства → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_kernel_edit_with_silent_dns_keeps_address() {
        for (case, want) in [("MTU", "192.0.2.5:51820"), ("рестарт", "192.0.2.5:51820"), ("порт", "192.0.2.5:443"), ("DNS", "192.0.2.6:51820")] {
            let (mut x, dns) = Fx::kernel_dns_lost().await;
            match case {
                "рестарт" => x.rebooted().await,
                "DNS" => dns.set(Ok("192.0.2.6")),
                _ => {}
            }
            let e = match case {
                "порт" => peer_edit(&x.t(), |p| p.endpoint = format!("{HOST}:443")),
                _ => x.new_mtu(),
            };
            x.edit(e).await;
            assert_eq!(x.ups(), [false, true], "{case}: {:?}", x.posts());
            assert_eq!(x.setconf_endpoint(), want, "{case}");
            assert_eq!(x.mem().endpoint, Some(want.parse().unwrap()), "{case}");
            assert_eq!((x.reason(), x.t().restart_pending()), (None, false), "{case}");
        }
    }

    // Р14, R065: новое имя сервера не разрешилось — ни одной команды, туннель работает на прежнем,
    // причина видна; DNS ожил — запись применена целиком холодным стартом, один раз. Так же после
    // рестарта ядра. Мутация: резолв после остановки / прежний адрес новому имени / повтор приёмом
    // (`syncconf`) / признак не сохранён → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_kernel_new_server_without_dns_waits_running() {
        for reboot in [false, true] {
            let (mut x, dns) = Fx::kernel_dns_lost().await;
            x.edit(x.new_server()).await;
            if reboot {
                x.rebooted().await;
            }
            assert!(x.posts().is_empty(), "{:?}", x.posts());
            assert!(!has(&x.lines(), "link") && !has(&x.lines(), "conf"), "{:?}", x.lines());
            assert_eq!(x.lines().is_empty(), !reboot, "{:?}", x.lines());
            assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
            assert!(observe(&x.w, &x.t(), &x.mem()).await.stale);
            assert_eq!(x.mem().endpoint, Some("192.0.2.5:51820".parse().unwrap()));
            // Времени мало: повтор — по событию таблицы.
            dns.set(Ok("192.0.2.77"));
            tokio::time::sleep(Duration::from_secs(3600)).await;
            x.sync().await;
            assert!(x.posts().is_empty(), "{:?}", x.posts());
            x.ev(Event::World);
            x.sync().await;
            assert_eq!(x.ups(), [false, true], "{:?}", x.posts());
            assert!(x.batch_text().contains("1380"), "{}", x.batch_text());
            assert!(!has(&x.lines(), "syncconf"), "{:?}", x.lines());
            assert_eq!(x.setconf_endpoint(), "192.0.2.77:443");
            assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
        }
    }

    // Пока правка ждёт DNS, туннель на прежнем сервере живёт как обычно: WAN пересоздан — маршрут
    // до прежнего адреса ставится, причина и повтор остаются; пира с ключом записи в устройство не
    // добавляем — работал бы второй. Мутация: без событий поднятого / `awg set` ключом записи /
    // причина снята перенацеливанием / своё окно от маршрута → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_c1_route_kept_while_edit_waits_for_dns() {
        let (x, dns) = waiting().await;
        let old = x.t().working_peer().unwrap().public_key.clone();
        for ev in [Event::Wan(WanChange::Addr("PPPoE0".into())), Event::Wan(WanChange::Down("PPPoE0".into()))] {
            let n = x.lines().len();
            x.ev(ev);
            x.sync().await;
            let new = x.lines()[n..].to_vec();
            assert!(has(&new, "route replace 192.0.2.5/32 via 10.1.1.1 dev ppp0"), "{new:?}");
            assert!(has(&new, &format!("set opkgtun3 peer {old} endpoint 192.0.2.5:51820")), "{new:?}");
            assert!(!has(&new, &x.t().peer().public_key), "{new:?}");
            assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
        }
        dns.set(Ok("192.0.2.77"));
        // Своего окна маршрут не открывает: повтор — сразу.
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(x.setconf_endpoint(), "192.0.2.77:443");
        assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
    }

    // B18: неприменённая правка ребёнка — подъём родителя доказывает сам повод, карта могла ещё не
    // увидеть. Мутация: без `parent_proven` → остановлен и ждёт следующего подъёма, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b18_waiting_edit_applied_on_parent_up() {
        let parent: TunnelId = PARENT.parse().unwrap();
        let mut x = child_with(&parent, "disabled", "running", Some("amneziawg")).await;
        let dns = x.swap_dns();
        x.wg.set("opkgtun3", vec![live("192.0.2.5:51820", true)]);
        let e = peer_edit(&x.t(), |p| p.endpoint = format!("{HOST}:51820"));
        x.owned(move |d, id| record::edit(d, id, e, None)).await;
        x.rebooted().await;
        assert_eq!((x.reason(), x.ups()), (Some(Reason::ParentDown), vec![]));
        dns.set(Ok("192.0.2.77"));
        x.ev(Event::ParentUp);
        x.sync().await;
        assert_eq!((x.reason(), x.ups()), (None, vec![false, true]), "{:?}", x.lines());
        assert!(has(&x.lines(), "route replace 192.0.2.77/32 dev opkgtun4"), "{:?}", x.lines());
    }

    /// `Fx` с ждущей правкой сервера; своих окон нет, счёт команд — с нуля.
    async fn waiting() -> (Fx, Arc<SwapDns>) {
        let (mut x, dns) = Fx::kernel_dns_lost().await;
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.edit(x.new_server()).await;
        assert!(matches!(x.reason(), Some(Reason::Dns(_))) && x.t().restart_pending());
        x.f.clear();
        x.lines_from = x.rec.lines().len();
        (x, dns)
    }

    impl Fx {
        fn conf_hook(&self, level: &str) -> Vec<(Duration, Hook)> {
            vec![(Duration::ZERO, Hook { layer: "conf".into(), level: level.into(), ..self.own_hook() })]
        }

        /// Правка применена целиком: стоп, холодный старт на `ep`, ждать нечего.
        fn assert_restarted(&self, ep: &str) {
            assert_eq!(self.ups(), [false, true], "{:?}", self.posts());
            assert!(self.batch_text().contains("1380"), "{}", self.batch_text());
            assert!(!has(&self.lines(), "syncconf"), "{:?}", self.lines());
            assert_eq!(self.setconf_endpoint(), ep);
            assert_eq!((self.reason(), self.t().restart_pending()), (None, false));
        }
    }

    // Р14: список NDMS один раз не ответил — правка ждёт дальше, а не уходит в приём.
    // Мутация: отказ `kernel_own` — «устройства нет» → `syncconf`/признак снят, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_waiting_edit_survives_list_failure() {
        let (x, dns) = waiting().await;
        dns.set(Ok("192.0.2.77"));
        x.f.rule("", Reply::FailList);
        x.ev(Event::World);
        x.f.wait_reqs(|r| r.iter().any(|q| q.method == "GET" && q.path.starts_with("/rci/show/interface"))).await;
        x.f.clear_rules();
        x.sync().await;
        assert!(x.posts().is_empty() && x.lines().is_empty(), "{:?} {:?}", x.posts(), x.lines());
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        x.ev(Event::World);
        x.sync().await;
        x.assert_restarted("192.0.2.77:443");
    }

    // Р14: правка MTU поверх недосланного имени. NDMS ожил — и имя, и холодный старт, а не приём.
    // Мутация: признак правки ставится только разбором события → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_body_edit_over_stale_name_restarts() {
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        x.adopted().await;
        x.f.rule("", Reply::Transport);
        x.edit(x.rename()).await;
        x.edit(x.new_mtu()).await;
        assert!(x.t().stale() && x.t().restart_pending());
        x.f.clear_rules();
        x.f.clear();
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.ev(Event::World);
        x.sync().await;
        assert!(x.batch_text().contains("renamed"), "{}", x.batch_text());
        x.assert_restarted("192.0.2.1:51820");
        assert!(!x.t().stale());
    }

    // Р25: выключение из веб-морды сильнее ждущей правки — и когда DNS уже ожил: ни от своих хуков, ни
    // от чужих, пока проба не решила, команд нет; намерение — «выключен». «Старт» — холодный, со
    // всей правкой. Обратно включили из веб-морды — тоже. Мутация: не поднятый — всегда обычный
    // шаг или холодный старт / подъём не нами приёмом → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r25_external_off_beats_waiting_edit() {
        for by_us in [true, false] {
            for ready in [true, false] {
                let (x, dns) = waiting().await;
                if ready {
                    dns.set(Ok("192.0.2.77"));
                }
                x.hooks(x.conf_hook("disabled"), true).await;
                x.hooks(vec![(Duration::ZERO, x.own_hook())], false).await;
                x.ev(Event::World);
                x.ev(Event::Wan(WanChange::Addr("PPPoE0".into())));
                tokio::time::sleep(CONF_SETTLE * 2).await;
                x.sync().await;
                assert!(!x.t().enabled(), "{ready}");
                assert_eq!((x.sent(), x.reason()), ((0, 0), None), "{ready}: {:?} {:?}", x.posts(), x.lines());
                dns.set(Ok("192.0.2.77"));
                if by_us {
                    x.intent(true).await;
                    x.ev(Event::Enable);
                    x.sync().await;
                    assert_eq!(x.ups(), [true], "{:?}", x.posts());
                } else {
                    x.hooks(x.conf_hook("running"), true).await;
                    tokio::time::sleep(CONF_SETTLE * 2).await;
                    x.sync().await;
                    x.assert_restarted("192.0.2.77:443");
                }
                assert!(x.t().enabled());
                assert!(has(&x.lines(), "link add dev opkgtun3") && !has(&x.lines(), "syncconf"), "{:?}", x.lines());
                assert_eq!(x.setconf_endpoint(), "192.0.2.77:443");
                assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
            }
        }
    }

    // Выключили, пока шёл резолв: ответ DNS туннель не поднимает. Так же — «Стоп» и новая правка: их
    // разберёт своё событие, а адрес прежнего имени новому не достаётся. Мутация: без проверки
    // интерфейса / записи после резолва → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_change_during_resolve_wins() {
        for case in ["веб", "стоп", "правка"] {
            let (mut x, _) = waiting().await;
            let gate = Arc::new(GateDns::default());
            x.w.dns = gate.clone();
            // Задача держит копию мира: новая — с этим резолвером.
            x.go();
            x.ev(Event::World);
            until(|| gate.asked.load(Ordering::SeqCst) == 1).await;
            let old = x.t();
            match case {
                "веб" => x.conf("disabled"),
                "стоп" => x.intent(false).await,
                _ => {
                    let e = peer_edit(&old, |p| p.endpoint = "third.example:1".into());
                    x.owned(move |d, id| record::edit(d, id, e, None)).await;
                }
            }
            x.w.ndms.ifaces().mark_dirty();
            gate.open.add_permits(1);
            x.sync().await;
            assert_eq!(x.sent(), (0, 0), "{case}: {:?} {:?}", x.posts(), x.lines());
            if case == "правка" {
                gate.open.add_permits(1);
                x.ev(Event::Edited(Box::new(old)));
                x.sync().await;
                x.assert_restarted("192.0.2.33:1");
            }
        }
    }

    /// Резолвер, который отвечает по разрешению: `third.example` — 192.0.2.33, прочие — 192.0.2.77.
    struct GateDns {
        asked: AtomicUsize,
        open: tokio::sync::Semaphore,
    }

    impl Default for GateDns {
        fn default() -> Self {
            GateDns { asked: AtomicUsize::new(0), open: tokio::sync::Semaphore::new(0) }
        }
    }

    impl route::Resolve for GateDns {
        fn resolve<'a>(
            &'a self,
            host: &'a str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<IpAddr>, String>> + Send + 'a>> {
            Box::pin(async move {
                self.asked.fetch_add(1, Ordering::SeqCst);
                self.open.acquire().await.unwrap().forget();
                Ok(vec![if host == "third.example" { "192.0.2.33" } else { "192.0.2.77" }.parse().unwrap()])
            })
        }
    }

    // Смена WAN, имени и маршрута по умолчанию у ждущего действуют сразу, на прежнем адресе: DNS для
    // них не нужен. Мутация: применяются вместе с сервером → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_rest_of_edit_does_not_wait_for_dns() {
        let (x, dns) = waiting().await;
        x.isp2(true);
        x.edit(record::TunnelEdit { wan: Some(WanRef::Iface("ISP2".into())), ..record::TunnelEdit::default() }).await;
        assert!(has(&x.lines(), "route replace 192.0.2.5/32"), "{:?}", x.lines());
        assert_eq!(x.t().endpoint_route().unwrap().wan.as_deref(), Some("ISP2"));
        assert_eq!(x.mem().active_wan.as_deref(), Some("ISP2"));
        x.edit(record::TunnelEdit { name: Some("renamed".into()), default_route: Some(true), ..record::TunnelEdit::default() }).await;
        let text = x.batch_text();
        assert!(text.contains("renamed [awgm:t-aaaaaa]") && text.contains(r#""ip":{"route""#), "{text}");
        assert!(x.ups().is_empty(), "{text}");
        assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
        dns.set(Ok("192.0.2.77"));
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.ev(Event::World);
        x.sync().await;
        x.assert_restarted("192.0.2.77:443");
        // Одной правкой с сервером — так же.
        let (x, _) = Fx::kernel_dns_lost().await;
        let mut e = x.new_server();
        (e.name, e.default_route) = (Some("renamed".into()), Some(true));
        x.edit(e).await;
        let text = x.batch_text();
        assert!(text.contains("renamed [awgm:t-aaaaaa]") && text.contains(r#""ip":{"route""#), "{text}");
        assert!(x.ups().is_empty() && !x.t().stale(), "{text}");
    }

    // Причину `Dns` вытеснила причина пути: путь ожил — `Dns` возвращается, а повод повтора не
    // терялся и при вытесненной. Мутация: причина просто снята / возвращается и без ожидания / повод — по
    // показанной причине → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b18_path_reason_does_not_stall_waiting_edit() {
        for back in [true, false] {
            let parent: TunnelId = PARENT.parse().unwrap();
            let mut x = child_with(&parent, "running", "running", Some("amneziawg")).await;
            let dns = x.swap_dns();
            x.wg.set("opkgtun3", vec![live("192.0.2.5:51820", true)]);
            x.adopted().await;
            // Своё окно приёма глушило бы `World`.
            tokio::time::sleep(OWN_WINDOW * 2).await;
            x.edit(x.new_server()).await;
            // Адрес занят другим туннелем в другом устройстве — маршрут не встаёт.
            x.route_taken(true).await;
            x.ev(Event::ParentUp);
            x.sync().await;
            assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
            if back {
                x.route_taken(false).await;
                x.ev(Event::ParentUp);
                x.sync().await;
                assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
            }
            dns.set(Ok("192.0.2.77"));
            x.ev(Event::World);
            x.sync().await;
            x.assert_restarted("192.0.2.77:443");
            // Следующую правку вернули назад — её `Dns` после причины пути не возвращается.
            dns.set(Err("нет ответа"));
            let was = x.t();
            x.edit(peer_edit(&was, |p| p.endpoint = "third.example:1".into())).await;
            assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
            x.edit(peer_edit(&was, |_| {})).await;
            assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
            x.route_taken(true).await;
            x.ev(Event::ParentUp);
            x.sync().await;
            assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
            x.route_taken(false).await;
            x.ev(Event::ParentUp);
            x.sync().await;
            assert_eq!(x.reason(), None);
        }
    }

    impl Fx {
        async fn route_taken(&self, on: bool) {
            let other: TunnelId = "t-cccccc".parse().unwrap();
            let ip = self.mem().endpoint.unwrap().ip();
            self.owned(move |d, _| {
                if d.tunnels.get(&other).is_none() {
                    record::create(d, other.clone(), sample("other"), None, 1)?;
                }
                let r = on.then(|| EndpointRoute { ip, dev: "eth9".into(), wan: None, guard: false });
                record::set_endpoint_route(d, &other, r)
            })
            .await;
        }
    }

    // Запись вернули к тому, с чем туннель работает, — ждать нечего: причина снята, перезапуска нет ни
    // сейчас, ни когда DNS оживёт. Мутация: правка не сверяется с работающим → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_edit_back_to_working_ends_wait() {
        let (x, dns) = Fx::kernel_dns_lost().await;
        let was = x.t();
        x.edit(x.new_server()).await;
        let i = was.interface().clone();
        let mut back = peer_edit(&was, |_| {});
        back.interface = Some(record::InterfaceEdit { private_key: None, addresses: i.addresses, mtu: i.mtu, dns: i.dns, awg: i.awg });
        x.edit(back).await;
        assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
        dns.set(Ok("192.0.2.5"));
        x.ev(Event::World);
        x.sync().await;
        assert!(x.ups().is_empty() && !has(&x.lines(), "setconf"), "{:?} {:?}", x.posts(), x.lines());
    }

    // Ядро упало между записью правки и её разбором: `Boot` доводит её холодным стартом; DNS молчит —
    // ждёт, а не принимает работающий. Мутация: признак правки ставится только разбором события →
    // красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_boot_finishes_edit_never_handled() {
        for silent in [false, true] {
            let (mut x, dns) = Fx::kernel_dns_lost().await;
            let e = x.new_server();
            x.owned(move |d, id| record::edit(d, id, e, None)).await;
            if !silent {
                dns.set(Ok("192.0.2.77"));
            }
            x.rebooted().await;
            if silent {
                assert!(x.ups().is_empty() && matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
                dns.set(Ok("192.0.2.77"));
                x.ev(Event::World);
                x.sync().await;
            }
            x.assert_restarted("192.0.2.77:443");
        }
    }

    // Остановка ради правки оборвана: `down` мог примениться, а устройство осталось. Это не выключение
    // из веб-морды — повтор доводит до конца. Мутация: без `restarting` → туннель лежит, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i1_cut_stop_of_edit_is_finished() {
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        x.adopted().await;
        x.f.rule("\"up\":false", Reply::Transport);
        x.edit(x.new_mtu()).await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        x.conf("disabled");
        x.w.ndms.ifaces().mark_dirty();
        x.f.clear_rules();
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(x.ups().last(), Some(&true), "{:?}", x.posts());
        assert!(has(&x.lines(), "setconf") && !has(&x.lines(), "syncconf"), "{:?}", x.lines());
        assert_eq!((x.reason(), x.t().restart_pending()), (None, false));

        // Вторая попытка упала на сносе устройства (`down` уже не слала) — третья всё ещё доводит.
        // Мутация: признак по последней попытке → красный.
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        x.adopted().await;
        x.f.rule("\"up\":false", Reply::Transport);
        x.edit(x.new_mtu()).await;
        x.conf("disabled");
        x.w.ndms.ifaces().mark_dirty();
        x.f.clear_rules();
        x.rec.rule("link del dev opkgtun3", Run::Fail);
        let dels = |x: &Fx| x.lines().iter().filter(|l| l.contains("link del dev opkgtun3")).count();
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.ev(Event::World);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
        let n = dels(&x);
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        assert_eq!(dels(&x), n + 1, "{:?}", x.lines());
    }

    // Р14, Р25: правка выключенного из веб-морды — устройство живо со старой конфигурацией; обратно
    // включили там же — холодный старт, а не приём, и прежний сервер имён снят. Мутация: у выключенного не
    // помнится / серверы имён не сняты / снятый снова записан поставленным → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r25_edit_while_externally_off_restarts_on_enable() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let mut x = fx(Be::K, "running", Some("amneziawg"), |c| c.interface.dns = vec!["10.0.0.53".parse().unwrap()]).await;
        x.owned(move |d, id| record::set_dns(d, id, vec![ip("10.0.0.53")])).await;
        x.adopted().await;
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.hooks(x.conf_hook("disabled"), true).await;
        tokio::time::sleep(CONF_SETTLE * 2).await;
        x.sync().await;
        assert!(!x.t().enabled());
        let mut e = x.new_mtu();
        e.interface.as_mut().unwrap().dns = vec![ip("10.0.0.99")];
        x.edit(e).await;
        assert!(x.posts().is_empty() && !x.t().restart_pending(), "{:?}", x.posts());
        x.hooks(x.conf_hook("running"), true).await;
        tokio::time::sleep(CONF_SETTLE * 2).await;
        x.sync().await;
        assert!(x.t().enabled());
        x.assert_restarted("192.0.2.1:51820");
        // Прежний сервер имён снят: в записи его уже нет, «Стоп» был не наш.
        assert_eq!(x.t().dns_set(), [ip("10.0.0.99")]);
        let gone = |p: &Value| p.to_string().contains("10.0.0.53") && p.to_string().contains(r#""no":true"#);
        assert!(x.posts().iter().any(gone), "{:?}", x.posts());
    }

    // Перезапуск закончен — выключение снова не наше: повтор его не отменяет, даже если разбор новой
    // правки интерфейса не увидел, а хук выключения потерялся (тогда намерение решит следующая проба).
    // Мутация: признак перезапуска не снят стартом → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r25_external_off_after_restart_wins() {
        for hook in [true, false] {
            let (x, dns) = waiting().await;
            dns.set(Ok("192.0.2.77"));
            x.ev(Event::World);
            x.sync().await;
            x.assert_restarted("192.0.2.77:443");
            tokio::time::sleep(OWN_WINDOW * 2).await;
            if hook {
                x.f.rule("", Reply::FailList);
            } else {
                dns.set(Err("нет ответа"));
            }
            x.edit(peer_edit(&x.t(), |p| p.endpoint = "third.example:1".into())).await;
            x.f.clear_rules();
            dns.set(Ok("192.0.2.33"));
            assert!(x.t().restart_pending());
            x.f.clear();
            if hook {
                x.hooks(x.conf_hook("disabled"), true).await;
            } else {
                x.conf("disabled");
                x.w.ndms.ifaces().mark_dirty();
            }
            x.ev(Event::World);
            tokio::time::sleep(CONF_SETTLE * 2).await;
            x.sync().await;
            assert_eq!(x.t().enabled(), !hook);
            assert!(x.posts().is_empty(), "{hook}: {:?}", x.posts());
        }
    }

    // «Стоп» ждущего снимает ожидание: устройства нет, следующий старт и так холодный. Мутация: не
    // снимать → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_stop_ends_wait() {
        let (x, _) = waiting().await;
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        assert_eq!((x.ups(), x.reason()), (vec![false], None));
        assert!(x.t().working_peer().is_none());
        // «Стоп» не прошёл — устройство живо, «Старт» после него холодный. Мутация: снимать и при
        // отказе → приём, красный.
        let (x, dns) = waiting().await;
        dns.set(Ok("192.0.2.77"));
        x.f.rule("\"up\":false", Reply::Transport);
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        x.f.clear_rules();
        x.f.clear();
        x.intent(true).await;
        x.ev(Event::Enable);
        x.sync().await;
        x.assert_restarted("192.0.2.77:443");
    }

    // Прежний сервер сменил адрес (DDNS), пока новое имя не разрешается: туннель идёт за ним — маршрут
    // и пир с прежним ключом. Мутация: адрес из памяти / имя записи → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_q8_waiting_follows_ddns_of_old_server() {
        let (mut x, _) = waiting().await;
        x.w.dns = Arc::new(OnlyOld);
        x.go();
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        let old = x.t().working_peer().unwrap().public_key.clone();
        assert!(has(&x.lines(), &format!("set opkgtun3 peer {old} endpoint 192.0.2.6:51820")), "{:?}", x.lines());
        assert!(has(&x.lines(), "route replace 192.0.2.6/32"), "{:?}", x.lines());
        assert_eq!(x.mem().endpoint, Some("192.0.2.6:51820".parse().unwrap()));
        assert!(matches!(x.reason(), Some(Reason::Dns(_))) && x.t().restart_pending(), "{:?}", x.reason());

        // Ядро перезапущено, пир в устройстве без адреса: резолв — тоже имени прежнего сервера.
        // Мутация: имя записи → красный.
        x.wg.set("opkgtun3", vec![PeerStat { public_key: PEER_KEY, endpoint: None, last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![] }]);
        x.go();
        let n = x.lines().len();
        x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
        x.sync().await;
        let new = x.lines()[n..].to_vec();
        assert!(has(&new, &format!("set opkgtun3 peer {old} endpoint 192.0.2.6:51820")), "{new:?}");
    }

    /// Разрешается только прежний сервер — в новый адрес.
    struct OnlyOld;

    impl route::Resolve for OnlyOld {
        fn resolve<'a>(
            &'a self,
            host: &'a str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<IpAddr>, String>> + Send + 'a>> {
            let r = if host == HOST { Ok(vec!["192.0.2.6".parse().unwrap()]) } else { Err("нет такого имени".into()) };
            Box::pin(async move { r })
        }
    }

    // «Старт» (или `Boot`) ждущего, выключенного из веб-морды, сорвался — не снеслось устройство либо
    // NDMS не отдал список: следующий повод доводит. Мутация: включение не помнится / помнится до первого
    // повода → туннель лежит, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_cut_enable_of_waiting_is_finished() {
        for boot in [false, true] {
            for list in [false, true] {
                let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
                x.adopted().await;
                tokio::time::sleep(OWN_WINDOW * 2).await;
                x.hooks(x.conf_hook("disabled"), true).await;
                tokio::time::sleep(CONF_SETTLE * 2).await;
                x.sync().await;
                assert!(!x.t().enabled());
                x.edit(x.new_mtu()).await;
                x.conf("disabled");
                x.w.ndms.ifaces().mark_dirty();
                if list {
                    x.f.rule("", Reply::FailList);
                } else {
                    x.rec.rule("link del dev opkgtun3", Run::Fail);
                }
                x.intent(true).await;
                if boot {
                    x.rebooted().await;
                } else {
                    x.ev(Event::Enable);
                    x.sync().await;
                }
                assert!(x.reason().is_some() && x.ups().is_empty(), "{:?}", x.posts());
                // Первый повод — тоже без списка: просьба включить его переживает.
                tokio::time::sleep(OWN_WINDOW * 2).await;
                x.ev(Event::World);
                x.sync().await;
                x.f.clear_rules();
                x.w.ndms.ifaces().mark_dirty();
                tokio::time::sleep(OWN_WINDOW * 2).await;
                let dels = |x: &Fx| x.lines().iter().filter(|l| l.contains("link del dev opkgtun3")).count();
                let n = dels(&x);
                x.ev(if list { Event::World } else { Event::Wan(WanChange::Up("PPPoE0".into())) });
                x.sync().await;
                assert!(dels(&x) > n, "{boot} {list}: {:?}", x.lines());
                if list {
                    assert_eq!((x.ups(), x.reason(), x.t().restart_pending()), (vec![true], None, false), "{boot}");
                }
            }
        }
    }

    // Р25: просьба («Старт», правка, `Boot`, `KmodLoaded`) сорвалась на списке, а туннель и так работает —
    // включать нечего. Выключили из веб-морды: список показывает это раньше хука `conf`. Мутация: просьба
    // помнится и у поднятого → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r25_external_off_beats_cut_enable() {
        for dns_ok in [true, false] {
            for how in ["старт", "правка", "boot", "kmod"] {
                let (mut x, dns) = waiting().await;
                if dns_ok {
                    dns.set(Ok("192.0.2.77"));
                }
                x.f.rule("", Reply::FailList);
                x.w.ndms.ifaces().mark_dirty();
                match how {
                    "старт" => x.ev(Event::Enable),
                    "правка" => x.edit(peer_edit(&x.t(), |p| p.endpoint = "third.example:1".into())).await,
                    "boot" => {
                        x.go();
                        x.ev(Event::Boot);
                    }
                    _ => x.ev(Event::KmodLoaded),
                }
                x.sync().await;
                assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{how}: {:?}", x.reason());
                x.list_back();
                if !dns_ok {
                    tokio::time::sleep(OWN_WINDOW * 2).await;
                    x.ev(Event::World);
                    x.sync().await;
                    assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{how}: {:?}", x.reason());
                }
                x.web(false).await;
                assert!(!x.t().enabled(), "{how} {dns_ok}");
                assert!(x.posts().is_empty() && !has(&x.lines(), "link del"), "{how} {dns_ok}: {:?}", x.posts());
                assert_eq!(x.reason(), None, "{how} {dns_ok}");
            }
        }
    }

    // Р25: наш `down` прошёл, снос устройства упал; в веб-морде включили и снова выключили — второе
    // выключение не эхо нашего, и повод WAN не поднимает ни после пробы, ни до неё. Мутация: подъём
    // не нами не закрывает нашу команду / выключение не нами не снимает признак → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r25_web_on_off_after_our_down_is_external() {
        for settled in [true, false] {
            let (x, dns) = waiting().await;
            dns.set(Ok("192.0.2.77"));
            x.rec.rule(LINK_DEL, Run::Fail);
            x.ev(Event::World);
            x.sync().await;
            x.hooks(x.conf_hook("disabled"), true).await;
            assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
            x.rec.unrule(LINK_DEL);
            x.web(true).await;
            assert!(x.t().enabled());
            if settled {
                x.web(false).await;
                assert!(!x.t().enabled());
            } else {
                x.f.clear();
                x.hooks(x.conf_hook("disabled"), true).await;
            }
            x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
            tokio::time::sleep(CONF_SETTLE * 2).await;
            x.sync().await;
            assert!(!x.t().enabled() && x.posts().is_empty(), "{settled}: {:?}", x.posts());
        }
    }

    // Р25, контроль: перезапуск закончен, новая правка ждёт DNS — намерение следует за веб-мордой, правка
    // доводится, когда DNS ожил. Мутация: признак перезапуска не снят → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r25_web_toggle_of_waiting_follows_user() {
        let (x, dns) = waiting().await;
        dns.set(Ok("192.0.2.77"));
        x.ev(Event::World);
        x.sync().await;
        dns.set(Err("нет ответа"));
        x.edit(peer_edit(&x.t(), |p| p.endpoint = "third.example:1".into())).await;
        x.web(false).await;
        assert!(!x.t().enabled() && x.posts().is_empty(), "{:?}", x.posts());
        x.web(true).await;
        assert!(x.t().enabled() && x.t().restart_pending());
        assert!(x.posts().is_empty() && matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
        dns.set(Ok("192.0.2.33"));
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(x.setconf_endpoint(), "192.0.2.33:1");
        assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
    }

    // Снос устройства упал посреди перезапуска, дальше — действия в панели, падение ядра, смена WAN: после
    // «Стоп» туннель не поднимается ни от чего, после повода включить — поднят со всей правкой.
    // Мутация: незаконченный перезапуск поднимает и остановленный → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_cut_restart_then_panel() {
        for how in ["стоп", "стоп упал", "падение", "снос", "wan"] {
            let (mut x, dns) = waiting().await;
            dns.set(Ok("192.0.2.77"));
            x.rec.rule(LINK_DEL, Run::Fail);
            x.ev(Event::World);
            x.sync().await;
            x.hooks(x.conf_hook("disabled"), true).await;
            assert!(x.t().restart_pending() && x.reason().is_some(), "{how}");
            if how != "стоп упал" {
                x.rec.unrule(LINK_DEL);
            }
            match how {
                "стоп" | "стоп упал" => {
                    x.intent(false).await;
                    x.ev(Event::Disable);
                    x.sync().await;
                    x.rec.unrule(LINK_DEL);
                    x.f.clear();
                    for ev in [Event::World, Event::Wan(WanChange::Up("PPPoE0".into()))] {
                        tokio::time::sleep(OWN_WINDOW * 2).await;
                        x.ev(ev);
                        x.sync().await;
                    }
                    assert!(!x.t().enabled() && x.ups().is_empty(), "{how}: {:?}", x.posts());
                    x.intent(true).await;
                    x.ev(Event::Enable);
                }
                "падение" => {
                    x.go();
                    x.ev(Event::Boot);
                }
                "снос" => {
                    x.f.drop_iface(Be::K.ndms());
                    x.w.ndms.ifaces().mark_dirty();
                    x.f.clear();
                    x.ev(Event::Hook(Hook { kind: HookKind::IfDestroyed, layer: String::new(), level: String::new(), ..x.own_hook() }));
                    x.sync().await;
                    assert_eq!(x.reason(), Some(Reason::RemovedExternally));
                    assert!(x.posts().is_empty() && x.t().link().is_none(), "{:?}", x.posts());
                    continue;
                }
                _ => {
                    x.isp2(true);
                    x.edit(record::TunnelEdit { wan: Some(WanRef::Iface("ISP2".into())), ..record::TunnelEdit::default() }).await;
                }
            }
            x.sync().await;
            assert_eq!(x.ups().last(), Some(&true), "{how}: {:?}", x.posts());
            assert_eq!(x.setconf_endpoint(), "192.0.2.77:443", "{how}");
            assert_eq!((x.reason(), x.t().restart_pending()), (None, false), "{how}");
        }
    }

    const LINK_DEL: &str = "link del dev opkgtun3";

    impl Fx {
        /// NDMS снова отдаёт список.
        fn list_back(&self) {
            self.f.clear_rules();
            self.f.rule("\"name\":\"PPPoE0\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
            self.w.ndms.ifaces().mark_dirty();
        }

        /// Переключение в веб-морде: слои — в порядке захвата (`hookcap`, `OpkgTun0` 00:18:18), после
        /// каждого хука — `World` ждущему, как шлёт супервизор; список уже показывает новое.
        async fn web(&self, on: bool) {
            tokio::time::sleep(OWN_WINDOW * 2).await;
            self.f.clear();
            let level = if on { "running" } else { "disabled" };
            self.conf(level);
            self.w.ndms.ifaces().mark_dirty();
            let layers = if on { ["conf", "link", "ipv4", "ctrl"] } else { ["ctrl", "ipv4", "link", "conf"] };
            for layer in layers {
                let h = Hook { layer: layer.into(), level: level.into(), ..self.own_hook() };
                self.w.ndms.ifaces().apply(h.clone());
                self.ev(Event::Hook(h));
                self.ev(Event::World);
                self.sync().await;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            tokio::time::sleep(CONF_SETTLE * 2).await;
            self.sync().await;
        }
    }

    // Маршрут ждущего снят, новый не встал: видна причина маршрута, а не `dns`. По хукам она не
    // повторяется (таблица причин), по WAN, правке и `KmodLoaded` — одна попытка на повод; встал —
    // возвращается `dns`. Мутация: нет маршрута — не повод / попытка на каждый `World` / две на повод →
    // красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b18_failed_route_of_waiting_is_shown_and_retried() {
        const REPLACE: &str = "route replace";
        let (x, _) = waiting().await;
        let wan = |w: &str| record::TunnelEdit { wan: Some(WanRef::Iface(w.into())), ..record::TunnelEdit::default() };
        let tries = |x: &Fx| x.lines().iter().filter(|l| l.contains(REPLACE)).count();
        x.isp2(true);
        x.rec.rule(REPLACE, Run::Fail);
        x.edit(wan("ISP2")).await;
        assert_eq!(tries(&x), 1, "{:?}", x.lines());
        assert!(x.t().endpoint_route().is_none());
        for (case, (ev, n)) in [
            (Event::World, 0),
            (Event::World, 0),
            (Event::Wan(WanChange::Up("ISP2".into())), 1),
            (Event::World, 0),
            (Event::KmodLoaded, 1),
        ]
        .into_iter()
        .enumerate()
        {
            assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
            let (was, all) = (tries(&x), x.lines().len());
            x.ev(ev);
            x.sync().await;
            assert_eq!(tries(&x) - was, n, "{case}: {:?}", x.lines());
            assert!(n > 0 || x.lines().len() == all, "{case}: {:?}", x.lines());
        }
        let was = tries(&x);
        x.edit(record::TunnelEdit { name: Some("renamed".into()), ..record::TunnelEdit::default() }).await;
        assert_eq!(tries(&x) - was, 1);
        x.rec.unrule(REPLACE);
        x.ev(Event::Wan(WanChange::Addr("ISP2".into())));
        x.sync().await;
        assert_eq!(x.t().endpoint_route().unwrap().wan.as_deref(), Some("ISP2"));
        assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
    }

    // То же, но маршрут не встал на прежнем месте (WAN или родитель тот же): запись о нём осталась и с
    // WAN сходится, а попытка на повод всё равно одна, и причина — маршрута; встал — `dns`. Мутация:
    // повод — только расхождение с записью / попытка и после своей в этом же событии → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b18_failed_route_in_place_is_retried() {
        const REPLACE: &str = "route replace";
        let tries = |x: &Fx| x.lines().iter().filter(|l| l.contains(REPLACE) && !l.contains("unreachable")).count();
        for child in [false, true] {
            let (x, own) = if child {
                let mut x = child_with(&PARENT.parse().unwrap(), "running", "running", Some("amneziawg")).await;
                x.swap_dns().set(Err("нет ответа"));
                x.adopted().await;
                x.edit(x.new_server()).await;
                (x, Event::ParentUp)
            } else {
                let (x, _) = waiting().await;
                x.isp2(true);
                x.edit(record::TunnelEdit { wan: Some(WanRef::Iface("ISP2".into())), ..record::TunnelEdit::default() }).await;
                (x, Event::Wan(WanChange::Up("ISP2".into())))
            };
            assert!(x.t().endpoint_route().is_some() && matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
            x.rec.rule(REPLACE, Run::Fail);
            let other = || Event::Wan(WanChange::Up("PPPoE0".into()));
            for (case, (ev, n)) in [(own, 1), (Event::World, 0), (Event::Enable, 1), (other(), 1), (Event::KmodLoaded, 1)].into_iter().enumerate() {
                tokio::time::sleep(OWN_WINDOW * 2).await;
                let was = tries(&x);
                x.ev(ev);
                x.sync().await;
                assert_eq!(tries(&x) - was, n, "{child} {case}: {:?}", x.lines());
                assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{child} {case}: {:?}", x.reason());
                assert!(x.t().endpoint_route().is_some());
            }
            x.rec.unrule(REPLACE);
            let was = tries(&x);
            x.ev(other());
            x.sync().await;
            assert_eq!(tries(&x) - was, 1, "{child}: {:?}", x.lines());
            assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{child}: {:?}", x.reason());
            x.ev(Event::Enable);
            x.sync().await;
            assert_eq!(tries(&x) - was, 1, "{child}: {:?}", x.lines());
        }
    }

    // Р14, Р25: наш `down` прошёл, снос упал, а его хук ещё в пути — карта хуков показывает «поднят».
    // Просьба включить, сорвавшаяся на списке, помнится: туннель поднимает следующий повод. Мутация: карте
    // верят и при неподтверждённом `down` → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_cut_enable_after_our_down_is_finished() {
        let (x, dns) = waiting().await;
        dns.set(Ok("192.0.2.77"));
        x.rec.rule(LINK_DEL, Run::Fail);
        x.ev(Event::Suspend(tokio::sync::oneshot::channel().0));
        x.sync().await;
        assert_eq!(x.ups(), [false], "{:?}", x.posts());
        x.f.rule("", Reply::FailList);
        x.w.ndms.ifaces().mark_dirty();
        x.ev(Event::KmodLoaded);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        x.rec.unrule(LINK_DEL);
        x.list_back();
        x.hooks(x.conf_hook("disabled"), true).await;
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        assert!(x.t().enabled());
        assert_eq!((x.ups().last(), x.reason(), x.t().restart_pending()), (Some(&true), None, false), "{:?}", x.posts());
    }

    // Р25: две правки подряд, старт второй упал, а хуки всех трёх наших команд пришли после — ни один не
    // «выключение не нами»: намерение и причина на месте, повод поднимает. Мутация: `running` закрывает нашу
    // команду и в своём окне → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r25_late_own_hooks_are_not_external() {
        for at in ["setconf", "link add", "wan"] {
            let (x, dns) = waiting().await;
            dns.set(Ok("192.0.2.77"));
            x.ev(Event::World);
            x.sync().await;
            if at == "wan" {
                x.no_wan();
            } else {
                x.rec.rule(at, Run::Fail);
            }
            let mut e = x.new_mtu();
            e.interface.as_mut().unwrap().mtu = 1300;
            x.edit(e).await;
            assert_eq!(x.ups(), [false, true, false], "{at}: {:?}", x.posts());
            let reason = x.reason();
            assert!(reason.is_some(), "{at}");
            for level in ["disabled", "running", "disabled"] {
                x.hooks(x.conf_hook(level), true).await;
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            tokio::time::sleep(CONF_SETTLE * 2).await;
            x.sync().await;
            assert_eq!((x.t().enabled(), x.reason()), (true, reason), "{at}");
            x.rec.unrule(at);
            x.isp2(true);
            x.ev(Event::Wan(WanChange::Up("ISP2".into())));
            x.sync().await;
            assert_eq!((x.ups().last(), x.reason()), (Some(&true), None), "{at}: {:?}", x.posts());
        }
    }

    // WAN сменили у ждущего, когда NDMS молчал: ожил — маршрут переезжает, хотя DNS всё ещё нет; дальше
    // команд нет. Мутация: маршрут с записью не сверяется / переставляется каждый раз → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_wan_change_of_waiting_survives_silent_ndms() {
        let (x, _) = waiting().await;
        x.isp2(true);
        x.f.rule("", Reply::FailList);
        x.edit(record::TunnelEdit { wan: Some(WanRef::Iface("ISP2".into())), ..record::TunnelEdit::default() }).await;
        assert!(x.t().stale() && matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        assert_eq!(x.t().endpoint_route().unwrap().wan.as_deref(), Some("PPPoE0"));
        x.f.clear_rules();
        // Правила имён WAN снялись вместе с отказом.
        x.isp2(true);
        x.f.rule("\"name\":\"PPPoE0\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
        x.w.ndms.ifaces().mark_dirty();
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(x.t().endpoint_route().unwrap().wan.as_deref(), Some("ISP2"), "{:?}", x.lines());
        assert_eq!(x.mem().active_wan.as_deref(), Some("ISP2"));
        assert!(matches!(x.reason(), Some(Reason::Dns(_))) && !x.t().stale(), "{:?}", x.reason());
        tokio::time::sleep(OWN_WINDOW * 2).await;
        let n = x.lines().len();
        x.ev(Event::World);
        x.sync().await;
        assert!(x.lines()[n..].is_empty(), "{:?}", &x.lines()[n..]);
    }

    // То же — смена родителя на другого: у обоих WAN в маршруте нет. Мутация: сверка только по WAN →
    // красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_parent_change_of_waiting_survives_silent_ndms() {
        let (first, second): (TunnelId, TunnelId) = (PARENT.parse().unwrap(), "t-cccccc".parse().unwrap());
        let mut x = child_with(&first, "running", "running", Some("amneziawg")).await;
        x.iface("OpkgTun5", "par2 [awgm:t-cccccc]", "running");
        x.dev("opkgtun5", "amneziawg");
        let p = second.clone();
        x.owned(move |d, _| {
            record::create(d, p.clone(), sample("par2"), None, 1)?;
            record::set_enabled(d, &p, true)?;
            record::set_link(d, &p, Some(Link::from_system(Backend::Kernel, "OpkgTun5".into(), "opkgtun5".into())))
        })
        .await;
        x.swap_dns().set(Err("нет ответа"));
        x.adopted().await;
        x.edit(x.new_server()).await;
        x.f.rule("", Reply::FailList);
        x.edit(record::TunnelEdit { wan: Some(WanRef::Tunnel(second)), ..record::TunnelEdit::default() }).await;
        assert_eq!(x.t().endpoint_route().unwrap().dev, "opkgtun4");
        x.f.clear_rules();
        x.w.ndms.ifaces().mark_dirty();
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(x.t().endpoint_route().unwrap().dev, "opkgtun5", "{:?}", x.lines());
        assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
    }

    // Р28, Р25: NDMS отверг остановку ради правки — по хукам она не повторяется; туннель работает, и
    // выключение из веб-морды — не наше. «Старт» — повод. Мутация: повтор по признаку без отказа /
    // отвергнутая остановка — «наша» → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r28_rejected_stop_of_waiting_edit() {
        for web in [false, true] {
            let (x, dns) = waiting().await;
            dns.set(Ok("192.0.2.77"));
            x.f.rule("\"up\":false", Reply::Status("busy"));
            for _ in 0..3 {
                x.ev(Event::World);
                x.sync().await;
                tokio::time::sleep(OWN_WINDOW * 2).await;
            }
            assert_eq!(x.ups(), [false], "{:?}", x.posts());
            assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
            x.f.clear_rules();
            x.f.clear();
            if web {
                // Отказ сменился на `Dns`: повод повтора — снова любой хук.
                dns.set(Err("нет ответа"));
                x.ev(Event::Enable);
                x.sync().await;
                assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
                dns.set(Ok("192.0.2.77"));
                x.web(false).await;
                assert!(!x.t().enabled() && x.posts().is_empty(), "{:?}", x.posts());
            } else {
                x.ev(Event::Enable);
                x.sync().await;
                x.assert_restarted("192.0.2.77:443");
            }
        }
    }

    // Новое имя не разрешается никогда: в журнале одна строка, а не на каждую пачку хуков. Мутация: W на
    // каждую попытку / отказ прежней правки глушит строку новой → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_unresolvable_name_logged_once() {
        crate::log::take_lines();
        let (x, dns) = waiting().await;
        for _ in 0..5 {
            x.ev(Event::World);
            x.sync().await;
        }
        assert_eq!(logged("W ", "правка не применена").len(), 1);
        // Правка применена; позже то же имя не разрешилось снова — новая строка.
        dns.set(Ok("192.0.2.77"));
        x.ev(Event::World);
        x.sync().await;
        dns.set(Err("нет ответа"));
        x.edit(peer_edit(&x.t(), |p| p.endpoint = "192.0.2.9:1".into())).await;
        assert!(!x.t().restart_pending(), "{:?}", x.reason());
        x.edit(x.new_server()).await;
        assert_eq!(logged("W ", "правка не применена").len(), 1);
    }

    // Ядро убито между нашим `down` и сносом устройства: конфигурация прежняя, интерфейс выключен,
    // намерение «включён» — `Boot` поднимает со всей правкой. Мутация: `Boot` — не повод поднять →
    // красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_boot_raises_waiting_with_live_device() {
        let (mut x, dns) = waiting().await;
        dns.set(Ok("192.0.2.77"));
        x.conf("disabled");
        x.w.ndms.ifaces().mark_dirty();
        x.rebooted().await;
        assert_eq!(x.ups(), [true], "{:?}", x.posts());
        assert_eq!(x.setconf_endpoint(), "192.0.2.77:443");
        assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
    }

    // Запись ждущего снесли, пока ядро не работало: как у любого — своё убрано, `link` снят, без
    // пересоздания. «Старт» создаёт заново. Мутация: снос — отказ правки → `link`
    // остаётся, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_removed_while_waiting() {
        let (mut x, dns) = waiting().await;
        dns.set(Ok("192.0.2.77"));
        x.f.drop_iface(Be::K.ndms());
        x.w.ndms.ifaces().mark_dirty();
        x.rebooted().await;
        assert_eq!(x.reason(), Some(Reason::RemovedExternally));
        assert!(x.posts().is_empty() && x.t().link().is_none(), "{:?}", x.posts());
        x.ev(Event::Enable);
        x.sync().await;
        assert!(!x.posts().is_empty(), "создание записи");
    }

    // I1: признак в записи переживает рестарт; `Boot` новой задачи применяет запись целиком.
    // Мутация: `Boot` не повод полного применения → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i1_stale_survives_restart_boot_full_apply() {
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        let e = x.rename();
        x.owned(move |d, id| record::edit(d, id, e, None)).await;
        x.stale(true).await;
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        let text = x.batch_text();
        assert!(text.contains("renamed [awgm:t-aaaaaa]"), "{text}");
        assert!(text.contains(r#""ip":{"route""#), "снятие маршрута по умолчанию: {text}");
        assert!(has(&x.lines(), "syncconf"), "{:?}", x.lines());
        assert!(x.ups().is_empty());
        assert!(!x.t().stale());
        assert_eq!(x.reason(), None);

        let mut x = fx(Be::N, "running", None, |_| {}).await;
        let e = x.rename();
        x.owned(move |d, id| record::edit(d, id, e, None)).await;
        x.stale(true).await;
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        let text = x.batch_text();
        for part in ["renamed [awgm:t-aaaaaa]", "\"mtu\"", PRIV, "allow-ips"] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert!(!x.t().stale());
        assert_eq!(x.reason(), None);
    }

    // I1: частичная смена ключа — `peer no` только для живых ключей устройства, кроме ключа
    // записи. Мутация: `peer no` и для ключа записи / прежнего ключа из правки → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i1_native_partial_key_swap_peer_no_live_only() {
        let new_key = [0x10u8; 32];
        let new_b64 = forms::base64(&new_key);
        let old_b64 = forms::base64(&PEER_KEY);
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        let p = x.t().peer().clone();
        let k = new_b64.clone();
        x.owned(move |d, id| {
            let e = record::PeerEdit {
                public_key: k,
                preshared_key: None,
                endpoint: p.endpoint,
                allowed_ips: p.allowed_ips,
                persistent_keepalive: p.persistent_keepalive,
            };
            record::edit(d, id, record::TunnelEdit { peer: Some(e), ..record::TunnelEdit::default() }, None)
        })
        .await;
        x.stale(true).await;
        let stat = |k: [u8; 32]| PeerStat { public_key: k, endpoint: None, last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![] };
        x.wg.set("nwg2", vec![stat(PEER_KEY), stat(new_key)]);
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        let text = x.batch_text();
        let no = |k: &str| text.matches(&format!(r#"{{"key":"{k}","no":true}}"#)).count();
        assert_eq!((no(&old_b64), no(&new_b64)), (1, 0), "{text}");
        assert!(!x.t().stale());
        // Устройства нет — дампа нет, `peer no` не шлётся вовсе.
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.stale(true).await;
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        assert!(!x.batch_text().contains(r#"=","no":true}"#), "{}", x.batch_text());
    }

    // Запись — правда: PSK в ней нет — снятие в полном применении. Мутация: `Keep` → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_reapply_removes_psk_absent_in_record() {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.stale(true).await;
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        assert!(x.batch_text().contains(r#""preshared-key":{"no":true}"#), "{}", x.batch_text());
    }

    // Приёмка задачи 17: поле `allow-ips` инкрементальное — полное применение снимает
    // сети пира из дампа, которых нет в записи; сеть записи не снимается. Мутация: без
    // снятий → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_reapply_removes_allow_ips_absent_in_record() {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.stale(true).await;
        let live = ["0.0.0.0/0", "10.250.250.0/25", "fd00:250::/64"]
            .map(|s| s.split_once('/').map(|(a, p)| (a.parse().unwrap(), p.parse().unwrap())).unwrap());
        x.wg.set("nwg2", vec![PeerStat { public_key: PEER_KEY, endpoint: None, last_handshake: None, rx: 0, tx: 0, allowed_ips: live.to_vec() }]);
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        let text = x.batch_text();
        let no = |a: &str, m: &str| text.matches(&format!(r#"{{"address":"{a}","mask":"{m}","no":true}}"#)).count();
        assert_eq!((no("10.250.250.0", "255.255.255.128"), no("fd00:250::", "64"), no("0.0.0.0", "0.0.0.0")), (1, 1, 0), "{text}");
        let (gone, full) = (text.find(r#""no":true}]"#).unwrap(), text.find("keepalive-interval").unwrap());
        assert!(gone > full, "{text}");
        assert!(!x.t().stale());
    }

    // Ревью приёмки: дамп равен нормализованной записи — снимать нечего. Мутация: запись
    // без нормализации → снятие сети записи, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_reapply_dump_equal_to_record_no_allow_ips_removal() {
        let mut x = fx(Be::N, "running", None, |c| c.peer.allowed_ips = vec!["10.250.250.7/24".into(), "fd00:0250::/64".into()]).await;
        x.stale(true).await;
        let live = ["10.250.250.0/24", "fd00:250::/64"]
            .map(|s| s.split_once('/').map(|(a, p)| (a.parse().unwrap(), p.parse().unwrap())).unwrap());
        x.wg.set("nwg2", vec![PeerStat { public_key: PEER_KEY, endpoint: None, last_handshake: None, rx: 0, tx: 0, allowed_ips: live.to_vec() }]);
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        let text = x.batch_text();
        assert!(text.contains("keepalive-interval"), "{text}");
        assert!(!text.contains(r#""no":true}]"#), "{text}");
        assert!(!x.t().stale());
    }

    // `stale` виден в наблюдении и после того, как причину снял удачный стоп. Мутация: флаг
    // не из записи → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_observe_shows_stale_after_reason_cleared() {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.adopted().await;
        x.f.rule("description", Reply::Status("nope"));
        x.edit(x.rename()).await;
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        assert_eq!(x.ups(), [false]);
        assert_eq!(x.reason(), None);
        let o = observe(&x.w, &x.t(), &x.mem()).await;
        assert!(o.stale);
        assert_eq!(o.state, State::Stopped);
    }

    // I2 (Р16): постановку маршрута по умолчанию у выключенного делает старт; снятие —
    // всегда. Мутация: постановка и у выключенного → POST, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i2_default_route_set_only_by_start_when_disabled() {
        let mut x = fx(Be::K, "disabled", Some("tun"), |_| {}).await;
        x.intent(false).await;
        x.go();
        x.edit(record::TunnelEdit { default_route: Some(true), ..record::TunnelEdit::default() }).await;
        assert_eq!(x.sent(), (0, 0), "{:?}", x.posts());
        let mut x = fx(Be::K, "disabled", Some("tun"), |c| c.default_route = true).await;
        x.intent(false).await;
        x.go();
        x.edit(record::TunnelEdit { default_route: Some(false), ..record::TunnelEdit::default() }).await;
        let posts = x.posts();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert!(posts[0].to_string().contains(r#""no":true"#), "{posts:?}");
    }

    /// Другой туннель держит адрес endpoint в другом устройстве — маршрут не встаёт (Р16).
    async fn conflict(x: &Fx, on: bool) {
        let other: TunnelId = "t-cccccc".parse().unwrap();
        x.owned(move |d, _| {
            if d.tunnels.get(&other).is_none() {
                record::create(d, other.clone(), sample("other"), None, 1)?;
            }
            let r = on.then(|| EndpointRoute { ip: "192.0.2.1".parse().unwrap(), dev: "eth9".into(), wan: None, guard: false });
            record::set_endpoint_route(d, &other, r)
        })
        .await;
    }

    // I3: после полного применения поднятого — приём (`start(Adopt)`); чужая причина
    // остаётся, пока её не снимет факт. Мутация: снять причину вместо приёма → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i3_reapply_keeps_foreign_reason_until_adopt_fixes() {
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        conflict(&x, true).await;
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
        x.stale(true).await;
        x.ev(Event::Boot);
        x.sync().await;
        assert!(!x.t().stale());
        assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
        conflict(&x, false).await;
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        assert_eq!(x.reason(), None);
    }

    // I4: успешное перенацеливание снимает только причины пути. Мутации: не снимать ни
    // одной / снимать любую → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i4_retarget_clears_only_path_reasons() {
        let parent: TunnelId = PARENT.parse().unwrap();
        let x = child_with(&parent, "running", "running", Some("amneziawg")).await;
        conflict(&x, true).await;
        x.ev(Event::Boot);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
        conflict(&x, false).await;
        x.ev(Event::ParentUp);
        x.sync().await;
        assert_eq!(x.reason(), None, "{:?}", x.lines());
        // Отказ записи (правка имени отвергнута) перенацеливание не снимает.
        x.f.rule("description", Reply::Status("nope"));
        x.edit(x.rename()).await;
        assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
        let lines = x.lines().len();
        x.ev(Event::ParentUp);
        x.sync().await;
        assert!(has(&x.lines()[lines..], "set opkgtun3 peer"), "{:?}", x.lines());
        assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
    }

    // M1: nativewg после рестарта — адрес пира из ядра, без DNS: первый WAN не перенацеливает
    // на тот же адрес. Мутация: без адреса из ядра → POST, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_m1_native_endpoint_from_kernel_after_restart() {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        let ep = "192.0.2.1:51820".parse().unwrap();
        x.wg.set("nwg2", vec![PeerStat { public_key: PEER_KEY, endpoint: Some(ep), last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![] }]);
        x.go();
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        assert_eq!(x.sent(), (0, 0), "{:?}", x.posts());
        assert_eq!(x.mem().endpoint, Some(ep));
    }

    // M5: стражи выключенного kernel — каждый своим тестом. Мутация раннего (запись нужна и
    // для `interface` выключенного) → лишний свежий список, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_m5_disabled_kernel_body_edit_reads_no_record() {
        let mut x = fx(Be::K, "disabled", Some("tun"), |_| {}).await;
        x.intent(false).await;
        x.go();
        x.sync().await;
        let gets = x.gets();
        x.edit(x.new_mtu()).await;
        assert_eq!(x.gets(), gets);
        assert_eq!(x.sent(), (0, 0));
    }

    // Мутация позднего (после описания — перезапуск и у выключенного) → стоп/старт, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_m5_disabled_kernel_name_and_body_edit_no_restart() {
        let mut x = fx(Be::K, "disabled", Some("tun"), |_| {}).await;
        x.intent(false).await;
        x.go();
        let mut e = x.new_mtu();
        e.name = Some("renamed".into());
        x.edit(e).await;
        let posts = x.posts();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert!(posts[0].to_string().contains("renamed"));
        assert!(x.lines().is_empty() && x.ups().is_empty(), "{:?}", x.lines());
    }

    // --- tunnel.changed от задачи (П2, F2) ---
    //
    // F2: уведомление о памяти видно отдельно от опустения очереди — очередь держит тест
    // (`hold`), счёт — после `sync`, без окон по времени.

    // Смена памяти (`send_if_modified`): Boot nativewg — активный WAN (573) и адрес после
    // перенацеливания (727); с адресом пира из ядра — ещё 657. Повтор того же события память
    // не меняет — два уведомления: начало работы и опустение. Мутации: без уведомления о
    // памяти → меньше при удержании; уведомление без проверки итога `send_if_modified` → 3 на
    // повторе; без уведомления на опустении → 1 на повторе. Красный.
    #[tokio::test(start_paused = true)]
    async fn tunnel_changed_on_task_memory_change() {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.go();
        x.hold();
        x.ev(Event::Boot);
        x.sync().await;
        assert_eq!(x.changes(), 2);
        assert_eq!(x.mem().active_wan.as_deref(), Some("PPPoE0"));
        assert_eq!(x.mem().endpoint, Some("192.0.2.1:51820".parse().unwrap()));
        x.release();
        x.ev(Event::Boot);
        x.sync().await;
        assert_eq!(x.changes(), 2);

        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.wg.set(Be::N.kernel(), vec![live("192.0.2.1:51820", true)]);
        x.go();
        x.hold();
        x.ev(Event::Boot);
        x.sync().await;
        // 573 и 657; перенацеливания нет — адрес в ядре тот же.
        assert_eq!(x.changes(), 2);
        assert_eq!(x.mem().endpoint, Some("192.0.2.1:51820".parse().unwrap()));
    }

    // Событие без смены памяти и записи — ровно два уведомления: начало работы из простоя и
    // опустение очереди. Мутация: не слать на одном из переходов → 1, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnel_changed_when_queue_drains() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.intent(false).await;
        x.go();
        let before = x.mem();
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(x.changes(), 2);
        assert_eq!(x.mem(), before);
        assert_eq!(x.sent(), (0, 0));
    }

    // Причина, активный WAN, адрес и снятие причины (места 348, 727, 769, 897; 324 —
    // неподтверждённый `up`) — каждое со своим уведомлением при удержанной очереди. Мутация:
    // любое из мест без уведомления → счёт меньше, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnel_changed_on_reason_wan_endpoint_change() {
        // Отказ шага ставит причину.
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.f.rule("\"up\":true", Reply::Status("busy"));
        x.go();
        x.hold();
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!(x.changes(), 1);
        assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());

        // Снятие причины удачным стартом (897): неподтверждённый `up` (324) и сама причина.
        x.f.clear_rules();
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!(x.changes(), 2);
        assert_eq!(x.reason(), None);

        // Смена активного WAN (727): failover nativewg на ISP2.
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.converge().await;
        x.isp2(false);
        x.hold();
        x.ev(Event::Wan(WanChange::Up("ISP2".into())));
        x.sync().await;
        assert_eq!(x.changes(), 1);
        assert_eq!(x.mem().active_wan.as_deref(), Some("ISP2"));

        // Новый адрес правкой (769).
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.converge().await;
        let p = x.t().peer().clone();
        let e = record::PeerEdit {
            public_key: p.public_key,
            preshared_key: None,
            endpoint: "192.0.2.9:51820".into(),
            allowed_ips: p.allowed_ips,
            persistent_keepalive: p.persistent_keepalive,
        };
        let old = x.t();
        x.owned(move |d, id| record::edit(d, id, record::TunnelEdit { peer: Some(e), ..record::TunnelEdit::default() }, None)).await;
        x.hold();
        x.ev(Event::Edited(Box::new(old)));
        x.sync().await;
        assert_eq!(x.changes(), 1);
        assert_eq!(x.mem().endpoint, Some("192.0.2.9:51820".parse().unwrap()));
    }

    // П2: занятость по любому поводу — `tunnel.changed` на переходе простой → занята, сразу
    // при постановке события, до шага. Включённый туннель стоит с `WanDown`; `Wan(Up)` его
    // поднимает — без записи и своего хука. Мутация: без уведомления на этом переходе → 0,
    // красный.
    #[tokio::test(start_paused = true)]
    async fn tunnel_changed_when_wan_starts_work() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.no_wan();
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        assert_eq!(x.reason(), Some(Reason::WanDown));
        x.changes();
        let up = x.wan.lock().unwrap().update(&map_from_fixture(KN1810), &BTreeSet::new(), &|_| Some("eth3".into()));
        assert_eq!(up, [WanChange::Up("PPPoE0".into())]);
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        assert!(x.mem().busy);
        assert_eq!(x.changes(), 1);
        x.sync().await;
        assert_eq!(x.reason(), None);
        assert_eq!(x.ups(), [true]);
    }

    // --- Проверка туннеля (pingcheck B2–B6) ---

    use crate::tunnel::checks::Transition;
    use crate::tunnel::probe::FakeProbe;
    use awgm_proto::check::{CheckEdit, CheckMethod, CheckProbe, CheckSettings, CheckState, TunnelCheck};

    const NO_LINK: Option<CheckCause> = Some(CheckCause::NoLink);

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    impl Fx {
        /// Пробы — подставные; карта знает интерфейсы, список ради проверки не нужен. До `go`.
        async fn fake_probe(&mut self) -> Arc<FakeProbe> {
            let p = Arc::new(FakeProbe::default());
            self.w.probe = p.clone();
            self.w.ndms.ifaces().snapshot(Duration::MAX).await.unwrap();
            p
        }

        fn check(&self) -> TunnelCheck {
            self.w.checks.view(&self.id).expect("состояния проверки нет").1
        }

        fn log(&self) -> Vec<LogEntry> {
            self.w.checks.log(Some(&self.id), 0).0
        }

        /// Прошло `n` секунд, всё накопившееся разобрано.
        async fn pass(&self, n: u64) {
            tokio::time::sleep(secs(n)).await;
            self.sync().await;
        }

        fn new_endpoint(&self) -> record::TunnelEdit {
            let p = self.t().peer().clone();
            let e = record::PeerEdit {
                public_key: p.public_key,
                preshared_key: None,
                endpoint: "192.0.2.9:51820".into(),
                allowed_ips: p.allowed_ips,
                persistent_keepalive: p.persistent_keepalive,
            };
            record::TunnelEdit { peer: Some(e), ..record::TunnelEdit::default() }
        }
    }

    fn check_edit(e: CheckEdit) -> record::TunnelEdit {
        record::TunnelEdit { check: Some(e), ..record::TunnelEdit::default() }
    }

    fn dev_of(be: Be) -> Option<&'static str> {
        (be == Be::K).then_some("amneziawg")
    }

    /// Поднятый туннель принят, первая проба — в полёте.
    async fn probed(be: Be, after: u64, cause: Option<CheckCause>) -> (Fx, Arc<FakeProbe>) {
        let mut x = fx(be, "running", dev_of(be), |_| {}).await;
        let p = x.fake_probe().await;
        p.answer(secs(after), cause);
        x.adopted().await;
        assert_eq!(p.count(), 1);
        (x, p)
    }

    // B5. Мутация: срок следующей — от конца пробы → 0, 52, 104, красный.
    #[tokio::test(start_paused = true)]
    async fn probe_starts_at_once_then_by_period() {
        let (x, p) = probed(Be::K, 7, None).await;
        x.pass(100).await;
        let runs = p.runs();
        let at: Vec<u64> = runs.iter().map(|(t, _)| (*t - runs[0].0).as_secs()).collect();
        assert_eq!(at, [0, 45, 90]);
        let s = &runs[0].1;
        assert_eq!((s.iface.as_str(), s.method), ("opkgtun3", CheckMethod::Http));
        let c = x.check();
        assert_eq!((c.state, c.last.unwrap().latency_ms), (CheckState::Ok, Some(40)));
    }

    // B3. Интерфейс поднят не нами. Мутация: условие без `enabled` → красный.
    #[tokio::test(start_paused = true)]
    async fn disabled_tunnel_not_probed() {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        let p = x.fake_probe().await;
        x.intent(false).await;
        x.go();
        x.ev(Event::World);
        x.pass(100).await;
        assert_eq!((p.count(), x.check().state), (0, CheckState::Paused));
        x.intent(true).await;
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(p.count(), 1);
    }

    // B3. Мутация: условие без `check.enabled` → красный.
    #[tokio::test(start_paused = true)]
    async fn check_off_not_probed() {
        let mut x = fx(Be::N, "running", None, |c| c.check = Some(CheckEdit { enabled: Some(false), ..CheckEdit::default() })).await;
        let p = x.fake_probe().await;
        x.adopted().await;
        x.pass(100).await;
        x.ev(Event::CheckNow);
        x.sync().await;
        assert_eq!((p.count(), x.check().state, x.log()), (0, CheckState::Off, vec![]));
        // Включили — проба сразу; выключили посреди неё — брошена.
        x.edit(check_edit(CheckEdit { enabled: Some(true), ..CheckEdit::default() })).await;
        assert_eq!((p.count(), p.live(), x.check().state), (1, 1, CheckState::Waiting));
        x.edit(check_edit(CheckEdit { enabled: Some(false), ..CheckEdit::default() })).await;
        until(|| p.live() == 0).await;
        assert_eq!(x.check().state, CheckState::Off);
    }

    // B4. Мутация: `sync_check` без `admin_up` → проба живёт, красный.
    #[tokio::test(start_paused = true)]
    async fn iface_down_pauses() {
        for be in [Be::K, Be::N] {
            let (x, p) = probed(be, 0, None).await;
            x.pass(1).await;
            p.hang();
            x.pass(45).await;
            assert_eq!((p.count(), p.live(), x.check().state), (2, 1, CheckState::Ok), "{be:?}");
            x.disabled_burst().await;
            // Сразу, а не когда выключение не нами дойдёт до намерения записи.
            assert_eq!((x.t().enabled(), x.check().state), (true, CheckState::Paused), "{be:?}");
            until(|| p.live() == 0).await;
            x.pass(100).await;
            assert_eq!((p.count(), x.check().state), (2, CheckState::Paused), "{be:?}");
            let log = x.log();
            assert_eq!(log.last().unwrap().transition, Some(Transition::Paused), "{be:?}: {log:?}");
            assert_eq!(log.len(), 2, "{be:?}: {log:?}");
        }
    }

    // B4. Мутация: первая проба после паузы — через период → красный.
    #[tokio::test(start_paused = true)]
    async fn iface_up_resumes_with_immediate_probe() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        let p = x.fake_probe().await;
        p.answer(Duration::ZERO, None);
        x.converge().await;
        assert_eq!(p.count(), 1);
        x.pass(1).await;
        x.disabled_burst().await;
        let paused = p.count();
        x.hooks(Be::N.burst(11..=18, 110..=113), true).await;
        assert_eq!(p.count(), paused + 1);
        x.pass(1).await;
        let log = x.log();
        assert_eq!(log.last().unwrap().transition, Some(Transition::Resumed), "{log:?}");
        assert_eq!(x.check().state, CheckState::Ok);
    }

    // B6, П2. Мутация: `check_edited` без сравнения `peer` → второй пробы нет, красный.
    #[tokio::test(start_paused = true)]
    async fn endpoint_edit_restarts_probe() {
        for be in [Be::K, Be::N] {
            let (x, p) = probed(be, 20, NO_LINK).await;
            p.answer(secs(1), None);
            x.edit(x.new_endpoint()).await;
            if be == Be::K {
                // Правка у kernel — холодный старт: интерфейс поднят, когда об этом скажет хук.
                assert_eq!(x.check().state, CheckState::Paused);
                x.hooks(be.burst(11..=11, 110..=110), true).await;
            }
            assert_eq!((p.count(), x.check().state), (2, CheckState::Waiting), "{be:?}");
            x.pass(30).await;
            let log = x.log();
            assert!(log.iter().all(|e| e.cause.is_none()), "{be:?}: {log:?}");
            assert!(log.last().is_some_and(|e| e.ok && e.server_changed), "{be:?}: {log:?}");
        }
    }

    // П2: итог пробы ждёт в канале, пока идёт шаг, а за шагом в очереди — смена сервера: итог —
    // о прежнем, в счёт не идёт. Мутация: итог любого поколения засчитан → провал в журнале, красный.
    #[tokio::test(start_paused = true)]
    async fn late_answer_of_old_server_dropped() {
        let (x, p) = probed(Be::N, 5, NO_LINK).await;
        x.f.rule("description", Reply::Delay(secs(10), Box::new(Reply::Ok)));
        for e in [x.rename(), x.new_endpoint()] {
            let old = x.t();
            x.owned(move |d, id| record::edit(d, id, e, None)).await;
            x.ev(Event::Edited(Box::new(old)));
        }
        p.hang();
        x.sync().await;
        assert!(x.posts().iter().any(|v| v.to_string().contains("renamed")), "{:?}", x.posts());
        x.pass(1).await;
        assert_eq!((p.count(), x.log(), x.check().state), (2, vec![], CheckState::Waiting));
    }

    // Р14 и П2: правка kernel ждёт DNS — туннель на прежнем сервере, и его ответы новому не засчитаны: проверка
    // на паузе, пока холодный старт не прошёл. Мутация: проба идёт и у ждущей правки → красный.
    #[tokio::test(start_paused = true)]
    async fn waiting_edit_is_not_probed() {
        let mut x = fx(Be::K, "running", dev_of(Be::K), |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        let dns = x.swap_dns();
        dns.set(Ok("192.0.2.5"));
        let p = x.fake_probe().await;
        p.answer(Duration::ZERO, None);
        x.adopted().await;
        x.wg.set("opkgtun3", vec![live("192.0.2.5:51820", true)]);
        dns.set(Err("нет ответа"));
        x.pass(1).await;
        assert_eq!(x.check().state, CheckState::Ok);
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.edit(x.new_server()).await;
        assert!(x.t().restart_pending());
        let (was, rows) = (p.count(), x.log().len());
        x.pass(100).await;
        assert_eq!((p.count(), x.check().state), (was, CheckState::Paused));
        assert!(x.log()[rows..].iter().all(|e| !e.ok && !e.server_changed), "{:?}", x.log());
        dns.set(Ok("192.0.2.77"));
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        assert!(!x.t().restart_pending(), "{:?}", x.reason());
        x.hooks(Be::K.burst(11..=11, 110..=110), true).await;
        x.pass(1).await;
        assert!(p.count() > was);
        assert_eq!(x.check().state, CheckState::Ok);
        assert!(x.log().last().is_some_and(|e| e.ok && e.server_changed), "{:?}", x.log());
    }

    // П2: правка уже в хранилище, а её событие ещё не в очереди (`edit_body`): итог — о прежнем сервере.
    // Мутация: счёт без сверки записи → лечение и `failed`, красный.
    #[tokio::test(start_paused = true)]
    async fn edit_stored_before_event_drops_answer() {
        for be in [Be::K, Be::N] {
            let period = check_edit(CheckEdit { interval_sec: Some(60), ..CheckEdit::default() });
            let (x, _p) = probed(be, 10, NO_LINK).await;
            for e in [x.new_endpoint(), x.new_mtu(), period] {
                let (mut x, p) = probed(be, 10, NO_LINK).await;
                // Два провала засчитаны, третья проба летит.
                x.pass(95).await;
                assert_eq!((p.count(), p.live(), x.check().fails), (3, 1, 2), "{be:?}");
                let old = x.t();
                x.owned(move |d, id| record::edit(d, id, e, None)).await;
                x.pass(10).await;
                assert_eq!((x.check_events(), x.log().len(), x.check().fails), (vec![], 2, 2), "{be:?}");
                assert_eq!((x.lines(), x.posts()), (vec![], vec![]), "{be:?}");
                x.ev(Event::Edited(Box::new(old)));
                x.sync().await;
                let c = x.check();
                assert_eq!((c.fails, c.last), (0, None), "{be:?}");
            }
        }
    }

    // То же, а правка или выключение легли, пока шло лечение. Мутации: без сверки после него → `failed`;
    // счёт не возвращён → `recovered` от нового сервера без `failed`, красный.
    #[tokio::test(start_paused = true)]
    async fn edit_stored_during_repair_withholds_failed() {
        for off in [true, false] {
            let (mut x, p, _dns) = moved(Be::N).await;
            x.f.rule("192.0.2.77", Reply::Delay(secs(10), Box::new(Reply::Ok)));
            // Третья проба кончилась на 91-й секунде, лечение — до 101-й.
            tokio::time::sleep(secs(95)).await;
            assert_eq!((x.posts().len(), x.check().fails), (1, 2), "{:?}", x.posts());
            let (old, e) = (x.t(), x.new_endpoint());
            x.owned(move |d, id| if off { record::set_enabled(d, id, false) } else { record::edit(d, id, e, None) }).await;
            x.pass(10).await;
            assert_eq!((x.check_events(), x.log().iter().filter(|e| e.transition == Some(Transition::Failed)).count()), (vec![], 0));
            if off {
                continue;
            }
            p.answer(secs(1), None);
            x.ev(Event::Edited(Box::new(old)));
            x.pass(5).await;
            assert_eq!((x.check_events(), x.check().state), (vec![], CheckState::Ok));
            assert!(x.log().last().is_some_and(|e| e.ok && e.server_changed), "{:?}", x.log());
        }
    }

    // Сервер сменили у туннеля, который не работает: проверять некому, а последняя проба — о прежнем.
    // Мутация: состояние — как у счёта → красный.
    #[tokio::test(start_paused = true)]
    async fn paused_edit_forgets_last_answer() {
        let (x, _p) = probed(Be::K, 1, NO_LINK).await;
        x.pass(5).await;
        assert!(x.check().last.is_some());
        x.disabled_burst().await;
        assert_eq!((x.check().state, x.check().last.is_some()), (CheckState::Paused, true));
        x.edit(x.new_endpoint()).await;
        assert_eq!((x.check().state, x.check().last), (CheckState::Paused, None));
    }

    // Мутации: `check` в сравнении `kernel_edit` вместе со снятием обхода в `handle`; один снятый обход
    // (у лежащего правка повторяет шаг) → красный.
    #[tokio::test(start_paused = true)]
    async fn check_only_edit_sends_nothing() {
        let period = |n| check_edit(CheckEdit { interval_sec: Some(n), ..CheckEdit::default() });
        for be in [Be::K, Be::N] {
            let (x, p) = probed(be, 0, None).await;
            x.edit(period(60)).await;
            assert_eq!((x.posts(), x.lines()), (vec![], vec![]), "{be:?}");
            assert!(!x.t().stale(), "{be:?}");
            assert_eq!((p.count(), x.check().settings.interval_sec), (2, 60), "{be:?}");
            // Лежит с причиной, которую снимает правка.
            let mut x = fx(be, "disabled", None, |_| {}).await;
            x.f.rule("\"up\":true", Reply::Status("busy"));
            x.go();
            x.ev(Event::Enable);
            x.sync().await;
            assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{be:?}: {:?}", x.reason());
            let before = x.sent();
            x.edit(period(60)).await;
            assert_eq!(x.sent(), before, "{be:?}");
        }
    }

    // Первая удача из `down` — `tunnel.changed`: состояние то же, но связь через туннель уже есть, и модуль
    // не ждёт второй. Рядовая удачная проба события не даёт. Мутации: без `rising` → 0 вместо 1; событие на
    // каждую удачную пробу → не 0 в конце; красный.
    #[tokio::test(start_paused = true)]
    async fn first_success_in_down_is_announced() {
        let (mut x, p) = probed(Be::N, 1, Some(CheckCause::NotWarp)).await;
        x.pass(95).await;
        assert_eq!(x.check().state, CheckState::Down);
        p.answer(secs(1), None);
        x.changes();
        x.pass(45).await;
        assert_eq!((x.check().state, x.changes()), (CheckState::Down, 1));
        x.pass(45).await;
        assert_eq!(x.check().state, CheckState::Ok);
        x.changes();
        x.pass(90).await;
        assert_eq!((x.check().state, x.changes()), (CheckState::Ok, 0));
    }

    // П4. Мутация: `path_ok = true` → `down`, красный.
    #[tokio::test(start_paused = true)]
    async fn fail_without_wan_not_counted() {
        let (x, p) = probed(Be::N, 1, NO_LINK).await;
        x.no_wan();
        x.pass(150).await;
        assert_eq!(p.count(), 4);
        let log = x.log();
        // Пауза записана один раз, счёта в ней нет.
        assert_eq!((x.check().state, x.check().fails, log.len()), (CheckState::Paused, 0, 1), "{log:?}");
        assert_eq!((log[0].cause, log[0].transition), (NO_LINK, Some(Transition::Paused)));
        // WAN вернулся — счёт пошёл.
        x.wan.lock().unwrap().update(&map_from_fixture(KN1810), &BTreeSet::new(), &|_| Some("eth3".into()));
        x.pass(45).await;
        assert_eq!((x.check().state, x.check().fails), (CheckState::Waiting, 1));
    }

    fn parent_check(cause: Option<CheckCause>) -> TunnelCheck {
        let last = CheckProbe { at: 1, ok: cause.is_none(), latency_ms: None, colo: String::new(), loc: String::new(), cause, error: String::new() };
        let state = if cause.is_none() { CheckState::Ok } else { CheckState::Failing };
        TunnelCheck { settings: CheckSettings::default(), state, fails: 0, failing_since: None, target: String::new(), last: Some(last) }
    }

    // П4. Мутации: у родителя смотреть только на интерфейс → `failed` в первом случае; родитель здоров без
    // своего WAN → в последнем, красный.
    #[tokio::test(start_paused = true)]
    async fn fail_with_dead_parent_not_counted() {
        let parent: TunnelId = PARENT.parse().unwrap();
        for (parent_conf, cause, wan, want) in [
            ("running", NO_LINK, true, CheckState::Paused),
            ("running", None, true, CheckState::Down),
            // Выход родителя не в том месте, но трафик через него идёт.
            ("running", Some(CheckCause::SkippedPlace), true, CheckState::Down),
            ("disabled", None, true, CheckState::Paused),
            ("running", None, false, CheckState::Paused),
        ] {
            let case = format!("{parent_conf} {cause:?} {wan}");
            let mut x = child_with(&parent, parent_conf, "running", Some("amneziawg")).await;
            let p = x.fake_probe().await;
            p.answer(secs(1), NO_LINK);
            x.w.checks.set(&parent, x.t().probe(), parent_check(cause));
            if !wan {
                x.no_wan();
            }
            // Задача `child_with` держит прежний мир — новая с подставной пробой.
            x.go();
            x.ev(Event::World);
            x.pass(100).await;
            assert_eq!((p.count(), x.check().state), (3, want), "{case}");
        }
    }

    // П6. Мутация: `load.changed()` на каждый итог → красный.
    #[tokio::test(start_paused = true)]
    async fn routine_success_is_silent() {
        let (mut x, p) = probed(Be::N, 1, None).await;
        x.changes();
        tokio::time::sleep(secs(10)).await;
        assert_eq!(x.changes(), 1, "waiting → ok");
        // Своё окно приёма позади: его проба — тоже работа задачи.
        tokio::time::sleep(secs(90)).await;
        x.changes();
        tokio::time::sleep(secs(450)).await;
        assert_eq!((p.count(), x.log().len()), (13, 13));
        assert_eq!(x.changes(), 0);
        // Первый провал — смена состояния, второй — рядовой, третий — порог.
        p.answer(secs(1), NO_LINK);
        for want in [1, 0, 1] {
            tokio::time::sleep(secs(45)).await;
            assert_eq!(x.changes(), want);
        }
    }

    // B2, B11. Файл заменяется записью целиком: тот же inode — записи не было. Адресов у имени два, порядок
    // каждый раз другой. Мутации: первый адрес ответа вместо прежнего → `core.json` переписан, у nativewg —
    // POST; прежний адрес перенацеливает и nativewg → POST, красный.
    #[tokio::test(start_paused = true)]
    async fn probes_write_no_flash() {
        use std::os::unix::fs::MetadataExt;
        for be in [Be::K, Be::N] {
            let mut x = fx(be, "running", dev_of(be), |c| c.peer.endpoint = format!("{HOST}:51820")).await;
            let dns = x.swap_dns();
            dns.set_all(&["192.0.2.1", "192.0.2.7"]);
            let p = x.fake_probe().await;
            p.answer(secs(1), NO_LINK);
            x.adopted().await;
            let core = x._d.join("core.json");
            let stat = || std::fs::metadata(&core).map(|m| (m.ino(), m.mtime_nsec(), m.len())).unwrap();
            let (before, asked) = (stat(), dns.calls.load(Ordering::SeqCst));
            x.pass(45 * 99 + 10).await;
            assert_eq!((p.count(), x.check().fails), (100, 100), "{be:?}");
            assert_eq!(dns.calls.load(Ordering::SeqCst) - asked, 33, "{be:?}");
            assert_eq!((stat(), x.posts()), (before, vec![]), "{be:?}");
            // kernel ставит адрес и маршрут заново, но те же.
            let ip = x.mem().endpoint.unwrap().ip();
            let (lines, want) = (x.lines(), if be == Be::K { 33 } else { 0 });
            for cmd in [format!("endpoint {ip}:51820"), format!("route get {ip} "), format!("route replace {ip}/32 "), RENEW.into()] {
                assert_eq!(lines.iter().filter(|l| l.contains(&cmd)).count(), want, "{be:?} {cmd}: {lines:?}");
            }
            assert_eq!(lines.len(), 4 * want, "{be:?}: {lines:?}");
        }
    }

    // B2. Мутация: `counted` считает `CheckNow` → `tunnel.changed`, красный.
    #[tokio::test(start_paused = true)]
    async fn probe_not_busy() {
        let (mut x, p) = probed(Be::K, 7, None).await;
        x.wg.set("opkgtun3", vec![peer(Some(now_unix()), 1, 1)]);
        assert_eq!((x.mem().busy, x.observed().await), (false, State::Running));
        x.changes();
        x.ev(Event::CheckNow);
        assert!(!x.mem().busy);
        x.sync().await;
        assert_eq!((p.live(), x.changes(), x.observed().await), (1, 0, State::Running));
    }

    // B20. Мутация: `CheckNow` без условия «проба не в полёте» → вторая проба, красный.
    #[tokio::test(start_paused = true)]
    async fn check_now_skips_probe_in_flight() {
        let (x, p) = probed(Be::N, 7, None).await;
        x.ev(Event::CheckNow);
        x.sync().await;
        assert_eq!(p.count(), 1);
        x.pass(10).await;
        let asked = Instant::now();
        x.ev(Event::CheckNow);
        x.pass(100).await;
        // Внеочередная идёт в счёт, и период — от неё.
        let at: Vec<u64> = p.runs().iter().skip(1).map(|(t, _)| (*t - asked).as_secs()).collect();
        assert_eq!((at, x.log().len()), (vec![0, 45, 90], 4));
    }

    // B20: туннель не работает — запись без пробы и счёта, как и состояние.
    #[tokio::test(start_paused = true)]
    async fn check_now_of_lowered_iface_logged_as_skipped() {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        let p = x.fake_probe().await;
        x.go();
        x.ev(Event::CheckNow);
        x.sync().await;
        let log = x.log();
        assert_eq!((p.count(), log.len(), x.check().state), (0, 1, CheckState::Paused));
        assert_eq!((log[0].error.as_str(), log[0].transition, log[0].threshold), ("пропущено: проверка сейчас не идёт", None, 0));
    }

    // --- Порог (pingcheck B11, B13, B17) ---

    const RENEW: &str = "listen-port 0";

    impl Fx {
        /// События модулям, уже отправленные задачей.
        fn check_events(&mut self) -> Vec<CheckEvent> {
            let rx = self.notices.as_mut().unwrap();
            std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|n| if let Notice::Check(_, e) = n { Some(e) } else { None }).collect()
        }

        fn renewed(&self) -> usize {
            self.lines().iter().filter(|l| l.contains(RENEW)).count()
        }
    }

    /// Принятый туннель без связи, чьё имя уже ведёт на другой адрес.
    async fn moved(be: Be) -> (Fx, Arc<FakeProbe>, Arc<SwapDns>) {
        let mut x = fx(be, "running", dev_of(be), |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        let dns = x.swap_dns();
        dns.set(Ok("192.0.2.1"));
        let p = x.fake_probe().await;
        p.answer(secs(1), NO_LINK);
        x.adopted().await;
        dns.set(Ok("192.0.2.77"));
        (x, p, dns)
    }

    // Мутация: порог без перерезолва → прежний адрес, красный.
    #[tokio::test(start_paused = true)]
    async fn threshold_reresolves_domain_endpoint() {
        for be in [Be::K, Be::N] {
            let (x, p, dns) = moved(be).await;
            // Два провала — порога нет, имя не спрашивается.
            let asked = dns.calls.load(Ordering::SeqCst);
            x.pass(50).await;
            assert_eq!((p.count(), dns.calls.load(Ordering::SeqCst)), (2, asked), "{be:?}");
            x.pass(50).await;
            assert_eq!((p.count(), x.check().state), (3, CheckState::Down), "{be:?}");
            assert_eq!(x.mem().endpoint, Some("192.0.2.77:51820".parse().unwrap()), "{be:?}");
            let sent = format!("{:?}{:?}", x.lines(), x.posts());
            assert!(sent.contains("192.0.2.77"), "{be:?}: {sent}");
            // Интерфейс не опускался, причины нет.
            assert_eq!((x.ups(), x.reason()), (vec![], None), "{be:?}");
            assert!(!sent.contains("link del"), "{be:?}: {sent}");
        }
    }

    // У nativewg порт ведёт NDMS. Мутация: порт — любому бэкенду → красный.
    #[tokio::test(start_paused = true)]
    async fn threshold_renews_kernel_port_only() {
        for (be, want) in [(Be::K, 1), (Be::N, 0)] {
            let (mut x, _p) = probed(be, 1, NO_LINK).await;
            x.pass(100).await;
            assert_eq!((x.renewed(), x.check_events()), (want, vec![CheckEvent::Failed]), "{be:?}: {:?}", x.lines());
        }
        // Устройства не стало, а хука ещё нет: это опущенный интерфейс, а не порог.
        let (mut x, _p) = probed(Be::K, 1, NO_LINK).await;
        x.pass(50).await;
        std::fs::remove_dir_all(x.w.sysfs.join(Be::K.kernel())).unwrap();
        x.pass(100).await;
        assert_eq!((x.lines(), x.check_events(), x.check().state), (vec![], vec![], CheckState::Paused));
    }

    // П5: связь есть — чинить нечего. Мутация: лечение без условия на причину → красный.
    #[tokio::test(start_paused = true)]
    async fn skipped_place_has_no_repair() {
        for cause in [CheckCause::SkippedPlace, CheckCause::NotWarp] {
            let (mut x, _p) = probed(Be::K, 1, Some(cause)).await;
            x.pass(100).await;
            assert_eq!((x.check_events(), x.check().state), (vec![CheckEvent::Failed], CheckState::Down), "{cause:?}");
            assert_eq!((x.lines(), x.posts()), (vec![], vec![]), "{cause:?}");
        }
    }

    // B13. Мутация: лечение один раз на переход в `down` → красный.
    #[tokio::test(start_paused = true)]
    async fn repair_repeats_every_series() {
        let (mut x, p) = probed(Be::K, 1, NO_LINK).await;
        x.pass(45 * 5 + 10).await;
        assert_eq!((p.count(), x.renewed()), (6, 2), "{:?}", x.lines());
        assert_eq!(x.check_events(), [CheckEvent::Failed; 2]);
        // Восстановление — событие без команд.
        p.answer(secs(1), None);
        x.pass(90).await;
        assert_eq!((x.renewed(), x.check_events()), (2, vec![CheckEvent::Recovered]));
    }

    // Строка маршрута пропала (её снесли, запись о ней цела), адрес сервера прежний: лечение ставит её, а живую
    // заменяет — не снимает. Мутации: kernel на прежнем адресе без команд; строка снимается перед постановкой →
    // красный.
    #[tokio::test(start_paused = true)]
    async fn repair_restores_missing_route() {
        let (x, _p) = probed(Be::K, 1, NO_LINK).await;
        let route = x.t().endpoint_route().cloned();
        assert!(route.is_some());
        x.pass(95).await;
        let lines = x.lines();
        let want = ["endpoint 192.0.2.1:51820", "route get 192.0.2.1 ", "route replace 192.0.2.1/32 ", RENEW];
        assert_eq!(lines.len(), want.len(), "{lines:?}");
        assert!(lines.iter().zip(want).all(|(l, w)| l.contains(w)), "{lines:?}");
        assert_eq!((x.t().endpoint_route().cloned(), x.reason()), (route, None));
    }

    // Причина отказа лечения уходит вместе с `recovered`: туннель работает. Мутации: не снимать; вторая серия с
    // той же причиной считается чужой → `error`, красный.
    #[tokio::test(start_paused = true)]
    async fn recovered_clears_repair_reason() {
        for series in [1, 2] {
            let (mut x, p) = probed(Be::K, 1, NO_LINK).await;
            x.rec.rule("route replace", Run::Fail);
            x.pass(45 * (3 * series - 1) + 5).await;
            assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
            x.wg.set("opkgtun3", vec![peer(Some(now_unix()), 1, 1)]);
            assert!(matches!(x.observed().await, State::Error(_)));
            p.answer(secs(1), None);
            x.pass(45).await;
            assert!(x.reason().is_some(), "первый успех из двух");
            x.changes();
            tokio::time::sleep(secs(45)).await;
            assert_eq!((x.reason(), x.observed().await), (None, State::Running), "{series}");
            let last = std::iter::from_fn(|| x.notices.as_mut().unwrap().try_recv().ok()).collect::<Vec<_>>();
            let at = |f: fn(&Notice) -> bool| last.iter().position(f);
            let changed = at(|n| matches!(n, Notice::Changed(_)));
            assert!(changed.is_some() && changed < at(|n| matches!(n, Notice::Check(_, CheckEvent::Recovered))), "{series}");
        }
    }

    // Чужая причина `recovered` переживает: отказ поднятия — с тем же текстом, что у лечения, и перекрытый им;
    // WAN — поставленная после лечения. Мутации: снимать любую; `set_reason` не забывает о лечении → красный.
    #[tokio::test(start_paused = true)]
    async fn recovered_keeps_foreign_reason() {
        for repair_fails_at in ["route replace", "endpoint"] {
            let mut x = fx(Be::K, "running", dev_of(Be::K), |_| {}).await;
            x.rec.rule("route replace", Run::Fail);
            x.rec.rule(repair_fails_at, Run::Fail);
            let p = x.fake_probe().await;
            p.answer(secs(1), NO_LINK);
            x.go();
            x.ev(Event::Boot);
            x.sync().await;
            let start = x.reason();
            assert!(matches!(start, Some(Reason::Kernel(_))), "{start:?}");
            x.pass(95).await;
            assert_eq!(x.reason() == start, repair_fails_at == "route replace", "{:?}", x.reason());
            p.answer(secs(1), None);
            x.pass(90).await;
            assert_eq!((x.check_events(), x.reason()), (vec![CheckEvent::Failed, CheckEvent::Recovered], start), "{repair_fails_at}");
        }

        let mut x = fx(Be::K, "running", dev_of(Be::K), |c| c.wan = WanRef::Iface("PPPoE0".into())).await;
        let p = x.fake_probe().await;
        p.answer(secs(1), NO_LINK);
        x.adopted().await;
        x.rec.rule("route replace", Run::Fail);
        x.pass(95).await;
        assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
        x.no_wan();
        x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
        p.answer(secs(1), None);
        x.pass(90).await;
        assert_eq!((x.check_events(), x.reason()), (vec![CheckEvent::Failed, CheckEvent::Recovered], Some(Reason::WanDown)));
    }

    // Отказ поднятия, перекрытый лечением, снят удачным стартом: возвращать нечего. Мутация: `started` не
    // забывает о лечении → отказ поднятия у работающего, красный.
    #[tokio::test(start_paused = true)]
    async fn recovered_after_restart_brings_no_old_reason() {
        let mut x = fx(Be::K, "running", dev_of(Be::K), |_| {}).await;
        x.rec.rule("route replace", Run::Fail);
        x.rec.rule("endpoint", Run::Fail);
        let p = x.fake_probe().await;
        p.answer(secs(1), NO_LINK);
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        let start = x.reason();
        x.pass(95).await;
        assert!(start.is_some() && x.reason().is_some() && x.reason() != start, "{start:?} {:?}", x.reason());
        x.rec.unrule("route replace");
        x.rec.unrule("endpoint");
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        assert_eq!(x.reason(), None);
        p.answer(secs(1), None);
        x.pass(90).await;
        assert_eq!((x.check_events(), x.reason()), (vec![CheckEvent::Failed, CheckEvent::Recovered], None));
    }

    // Выключенная проверка `recovered` не даст: причина лечения уходит с ней, а с правкой периода — остаётся.
    // Мутации: не снимать; снимать при любой правке проверки → красный.
    #[tokio::test(start_paused = true)]
    async fn check_off_clears_repair_reason() {
        let (x, _p) = probed(Be::K, 1, NO_LINK).await;
        x.rec.rule("route replace", Run::Fail);
        x.pass(95).await;
        x.edit(check_edit(CheckEdit { interval_sec: Some(60), ..CheckEdit::default() })).await;
        assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
        x.edit(check_edit(CheckEdit { enabled: Some(false), ..CheckEdit::default() })).await;
        assert_eq!((x.reason(), x.check().state), (None, CheckState::Off));
    }

    // Правка одной проверки во время лечения: провал отброшен, `failed` не ушёл — не будет и `recovered`, который
    // снял бы причину. Мутация: причина остаётся → красный.
    #[tokio::test(start_paused = true)]
    async fn dropped_repair_leaves_no_reason() {
        let (x, _p, _dns) = moved(Be::N).await;
        x.f.rule("192.0.2.77", Reply::Delay(secs(10), Box::new(Reply::Status("busy"))));
        tokio::time::sleep(secs(95)).await;
        assert_eq!(x.posts().len(), 1, "{:?}", x.posts());
        crate::log::take_lines();
        x.edit(check_edit(CheckEdit { interval_sec: Some(60), ..CheckEdit::default() })).await;
        assert_eq!(logged("W ", "адрес сервера не применён").len(), 1);
        assert_eq!((x.reason(), x.check().fails), (None, 0));
    }

    // Команды лечения kernel хуков не дают: своё окно подавило бы повтор причин, а его конец — лишние
    // `tunnel.changed`. Мутации: окно после смены порта; после перенацеливания → красный.
    #[tokio::test(start_paused = true)]
    async fn kernel_repair_opens_no_window() {
        let (mut x, p) = probed(Be::K, 1, NO_LINK).await;
        x.pass(95).await;
        assert_eq!((p.count(), x.renewed()), (3, 1));
        x.changes();
        // До следующей серии: провалы в `down` — рядовые.
        tokio::time::sleep(secs(100)).await;
        assert_eq!((p.count(), x.renewed(), x.changes()), (5, 1, 0));
    }

    // B17: отказ шага событие не отменяет. Мутация: `return` на отказе → события нет, красный.
    #[tokio::test(start_paused = true)]
    async fn repair_refusal_still_announces() {
        for refused in ["endpoint", RENEW] {
            let (mut x, _p) = probed(Be::K, 1, NO_LINK).await;
            x.rec.rule(refused, Run::Fail);
            crate::log::take_lines();
            x.pass(100).await;
            assert_eq!(x.check_events(), [CheckEvent::Failed], "{refused}");
            assert_eq!(logged("W ", "проверка:").len(), 1, "{refused}");
            assert_eq!(x.renewed(), 1, "{refused}");
            assert_eq!(x.log().last().unwrap().transition, Some(Transition::Failed), "{refused}");
        }
    }
}
