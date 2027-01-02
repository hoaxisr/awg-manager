//! Задача туннеля: события по одному, в порядке прихода; шаг `start`/`stop` — только по
//! поводу; повтор отказа — только по событию из таблицы причин (Q3, ADR-0013), таймера
//! повтора нет. Своё окно и переключатель не от нас (задача 13) решает автомат `Window`;
//! его таймер — проба `Settle`, она команд не шлёт. Второй и последний — период проверки
//! туннеля (pingcheck B5): пробу ведёт отдельная задача, счёт — здесь.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use awgm_proto::check::{CheckCause, CheckEvent, CheckState};
use awgm_proto::events::CoreEvent;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

use super::carry;
use super::check::Checker;
use super::check_words::tell;
use super::checks::{LogEntry, shown};
use super::kernel::{self, ParentDev, StartMode, Started, WanDev};
use super::link;
use super::native;
use super::observe::{Mem, admin_up, router_mtu};
use super::own::{self, Claim};
use super::peer::{self, via_of};
use super::probe::{Outcome, ProbeSpec};
use super::prober::{self, Probed, Prober};
use super::conf;
use super::reason::Reason;
use super::record::{self, Backend, Probe, RecordError, Tunnel, TunnelId, WanRef};
use super::route;
use super::supervisor::TunnelError;
use super::wan::{WanChange, WanModel, WanWait};
use super::window::{HookVerdict, Settled, Window};
use super::world::{Report, Sent, World};
use crate::data::CoreData;
use crate::store::Changed;
use crate::ndms::hooks::{Hook, HookKind};
use crate::ndms::ifaces::Iface;
use crate::ndms::write::tolerate_none;
use crate::sys::netdev::{self, DevKind};
use awgm_net::wgnl::{Family, PeerStat};

mod run;
mod health;
mod linked;
mod held;
mod hold;
mod mem;
mod step;
mod start;
mod running;
mod apply;
mod convert;
mod external;
mod retry;
mod reapply;
mod swap;
mod parent;
mod orphan;
mod relay;
mod via;

use orphan::listed;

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
    /// Задача родителя его подняла; хук об этом мог ещё не прийти.
    ParentUp(TunnelId),
    /// Хук `conf` родителя, записанного или действующего: поднят он или нет. Только kernel.
    Parent(TunnelId, bool),
    /// Запись родителя снесли мимо нас. Только nativewg.
    ParentLost(TunnelId),
    KmodLoaded,
    /// Остановить, намерение не менять.
    Suspend(oneshot::Sender<Result<(), Reason>>),
    /// Проба своего интерфейса на поколение окна; шлёт сама задача по сроку.
    Settle(u64),
    /// Связь доказана пробой (R057); в очередь не ставится.
    Linked,
    /// Внеочередная проба туннеля (pingcheck B20).
    CheckNow,
    /// Порог проверки прошёл туннель, через который идёт этот, — сам или через других (pingcheck B11).
    PathDead(TunnelId),
    /// Другой туннель снял свой маршрут до сервера: адрес, может быть, свободен.
    RouteFreed,
    /// Стоп и старт включённого; намерение прежнее.
    Restart,
    Delete(oneshot::Sender<Result<(), Reason>>),
    /// Перевести с модуля ядра на средства Keenetic.
    Convert(oneshot::Sender<Result<(), TunnelError>>),
    /// Тестовая точка синхронизации: ответ — все события до неё разобраны.
    #[cfg(test)]
    Probe(oneshot::Sender<()>),
}

/// Уведомление супервизору.
pub(in crate::tunnel) enum Notice {
    /// Туннель поднят: он сам или, в конце своего окна, сверка со списком.
    Up(TunnelId),
    /// Туннель переведён на другой интерфейс и ещё не поднят.
    Fell(TunnelId),
    /// Туннель снял свой маршрут до сервера.
    RouteFreed(TunnelId),
    /// Наблюдаемое туннеля могло смениться (П2): память задачи изменилась, задача начала
    /// работу из простоя или очередь опустела после разбора — `tunnel.changed`.
    Changed(TunnelId),
    /// Порог проверки или восстановление (pingcheck B17) — готовый `tunnel.check`. Через супервизора, как и `Changed`:
    /// порядок событий модулям — порядок отправки задачей.
    Check(TunnelId, CoreEvent),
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
    !matches!(ev, Event::CheckNow | Event::PathDead(_))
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

pub(in crate::tunnel) fn spawn(
    id: TunnelId,
    w: World,
    wan: Arc<std::sync::Mutex<WanModel>>,
    notify: mpsc::UnboundedSender<Notice>,
) -> TaskHandle {
    let (events, rx) = mpsc::unbounded_channel();
    let (mem_tx, mem) = watch::channel(Mem::default());
    let load = Arc::new(Load { n: AtomicUsize::new(0), notify: notify.clone(), id: id.clone() });
    let task = Task::new(id, w, wan, notify, mem_tx, load.clone());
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
    /// События, ждущие решения о выключении не нами (`waits_decision`).
    held: VecDeque<Event>,
    /// Причина `Ndms` — обрыв самой команды `up` (`true`) / `down` (`false`): хук или проба
    /// с её уровнем её снимает. Отказ другого элемента шага — `None` (ревью T7).
    on_cmd: Option<bool>,
    /// Причину поставило лечение проверки; внутри — та, что была до него.
    before_repair: Option<Option<Reason>>,
    /// Отказ `Kernel` новый: удачной пробы после него ещё не было.
    unproven: bool,
    /// В журнал записан переход в ошибку, а обратно — ещё нет.
    told_error: bool,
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
    /// К какому интерфейсу NDMS привязан пир nativewg, удачной последней привязкой; старт ядра верит роутеру.
    /// `None` — неизвестно либо привязку стёр снос. Остановка не меняет: погашенного включат и в веб-морде.
    bound: Option<String>,
    /// Включённого в веб-морде уже привязали до пробы, и команд с тех пор не было: приём её не повторяет.
    prebound: bool,
    /// Туннель через реле: выход сменился, а пир был на связи — пропадёт она, повторить ему адрес и привязку (B35).
    nudge: bool,
    /// Имя сервера за реле и его адрес, до которого маршрут не встал: в записи его нет, а DNS может лежать.
    resolved: Option<(String, IpAddr)>,
    /// Старт ядра застал запись поднятой, а пира в устройстве не видно: его смотрит хук (`bare`), пока
    /// намерение — этой ревизии.
    unseen: Option<u64>,
    /// nativewg: запись, применённая последней (правкой, возвратом, целиком или импортом), — от неё считается следующая правка.
    applied: Option<Tunnel>,
    /// Родители, упавшие по хуку или лежавшие на старте ядра: поднимутся — путь через них ставится заново.
    fallen: BTreeSet<TunnelId>,
}

impl Task {
    fn new(
        id: TunnelId,
        w: World,
        wan: Arc<std::sync::Mutex<WanModel>>,
        notify: mpsc::UnboundedSender<Notice>,
        mem: watch::Sender<Mem>,
        load: Arc<Load>,
    ) -> Task {
        Task {
            checker: Checker::new(id.clone()),
            prober: None,
            probed: mpsc::channel(1),
            checked: None,
            server_changed: false,
            id,
            w,
            wan,
            notify,
            mem,
            load,
            window: Window::default(),
            settle_at: None,
            settle_by_hooks: false,
            held: VecDeque::new(),
            on_cmd: None,
            before_repair: None,
            unproven: false,
            told_error: false,
            rev: 0,
            refusal: None,
            restarting: false,
            routed: false,
            unseen: None,
            applied: None,
            fallen: BTreeSet::new(),
            bound: None,
            prebound: false,
            nudge: false,
            resolved: None,
        }
    }
}

/// Куда ведёт маршрут до endpoint: WAN (где маршрут ставим мы — его устройство и адрес) или родитель.
struct Target {
    wan_id: Option<String>,
    dev: Option<(String, Option<IpAddr>)>,
    parent: Option<(TunnelId, String)>,
}

impl Target {
    fn wan(&self) -> Option<WanDev<'_>> {
        let (id, (dev, src)) = (self.wan_id.as_deref()?, self.dev.as_ref()?);
        Some(WanDev { id, dev, src: *src })
    }

    fn parent(&self) -> Option<ParentDev<'_>> {
        self.parent.as_ref().map(|(id, dev)| ParentDev { id, dev })
    }
}

#[cfg(test)]
mod tests {
    mod bare_peer;
    mod native_parent;
    mod orphan;
    mod web_raise;
    mod rebound;
    mod bound;
    mod binding;
    mod parent_hook;
    mod lying;
    mod parent_map;
    mod parent_order;
    mod reapply;
    mod swap;
    mod swap_restart;

    mod harness;
    mod events;
    mod reasons;
    mod refusals;
    mod observe;
    mod life;
    mod window;
    mod external;
    mod intent;
    mod reroute;
    mod boot;
    mod stale;
    mod waiting;
    mod waiting_off;
    mod off_edit;
    mod on_edit;
    mod waiting_retry;
    mod reapply_record;
    mod changed;
    mod check;
    mod restart;
    mod threshold;
    mod proven;
    mod told;
    mod hold;
    mod hold_order;
    mod hold_life;
    mod hold_parent;
    mod relay;
    mod v6_wan;
    mod via;
    mod addresses;
    mod convert;
    mod convert_bound;

    use harness::*;
    use super::*;
    use crate::data::CoreData;
    use crate::ndms::ifaces::map_from_fixture;
    use crate::sys::exec::{AWG, IP, Recorder, Reply as Run, WG};
    use awgm_net::wgnl::{FakeWg, PeerStat};
    use crate::testutil::{FakeNdms, Reply, Req, TmpDir, hookcap};
    use crate::tunnel::link::Link;
    use crate::tunnel::observe::{State, observe};
    use crate::tunnel::record::{self, EndpointRoute, TunnelCreate, sample};
    use crate::tunnel::route::FakeResolve;
    use crate::tunnel::window::CONF_SETTLE;
    use serde_json::{Value, json};
    use std::sync::atomic::AtomicUsize;
}
