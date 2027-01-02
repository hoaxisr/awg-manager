//! Супервизор туннелей (B22, B23, B25, Q2, Q11): задача на каждую запись, команды
//! пользователя, старт ядра по устоявшемуся шлюзу, разбор хуков, удаление и перезагрузка
//! модуля ядра. Сам в NDMS не пишет — команды шлют задачи туннелей; кроме одного: снятие
//! своего маршрута до endpoint у записи, оставленной пользователю (Р24).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::Instant;

use super::carry;
use super::checks::{LogEntry, shown};
use super::conf;
use super::kernel;
use super::observe::{Mem, Observed, admin_up, observe_on};
use super::probe::{Outcome, ProbeSpec};
use super::reason::Reason;
use super::record::{self, Backend, RecordError, Tunnel, TunnelCreate, TunnelEdit, TunnelId};
use super::task::{self, Event, Notice, TaskHandle};
use super::wan::{WanChange, WanModel, Wans};
use super::world::World;
use crate::bus::Event as BusEvent;
use crate::data::CoreData;
use crate::grant::{Granted, TunnelsWrite};
use awgm_proto::check::{CheckEvent, CheckSettings, TunnelCheck};
use awgm_proto::events::{CoreEvent, HookName};
use awgm_proto::name::ModuleName;
use awgm_proto::tunnel::AnyTunnelId;
use crate::ndms::hooks::{Hook, HookKind};
use crate::ndms::ifaces::Iface;
use crate::store::UpdateError;
use crate::sys::netdev;
use crate::sys::sync::lock;

mod adopt;
mod check_url;
mod commands;
mod dispatch;
mod boot;
mod convert;
mod mtu;
mod restore;

use boot::run;
use boot::read_hooks;
pub use restore::RestoreError;

/// Старт ядра: столько WAN должен простоять поднятым без переходов, прежде чем лежащие
/// туннели получат `Boot` (B22). Одиночное ожидание, не повтор.
pub const GATEWAY_STABLE: Duration = Duration::from_secs(5);

/// Граница ожидания идущих шагов при остановке ядра (бюджет остановки — `main.rs`,
/// `HTTP_DRAIN_BOUND`). Одиночное ожидание, не повтор.
pub const TUNNELS_STOP_BOUND: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub struct TunnelView {
    pub id: TunnelId,
    pub tunnel: Tunnel,
    pub observed: Observed,
    pub check: TunnelCheck,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KmodStatus {
    pub loaded: bool,
    /// Загружен или загрузится при старте туннеля kernel (`Kmod::available`).
    pub available: bool,
    pub loaded_version: Option<String>,
    pub disk_version: Option<String>,
    pub restart_needed: bool,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum TunnelError {
    #[error(transparent)]
    Record(RecordError),
    #[error("core.json не записан: {0}")]
    Store(String),
    #[error(transparent)]
    Failed(Reason),
    #[error("туннели остановлены")]
    Closed,
}

impl From<UpdateError<RecordError>> for TunnelError {
    fn from(e: UpdateError<RecordError>) -> TunnelError {
        match e {
            UpdateError::Rejected(r) => TunnelError::Record(r),
            UpdateError::Io(e) => TunnelError::Store(e.to_string()),
            UpdateError::Closed => TunnelError::Closed,
        }
    }
}

/// Очередь цикла супервизора.
enum Msg {
    Hook(Hook),
    Stop,
    /// Все сообщения до этого разобраны.
    #[cfg(test)]
    Probe(oneshot::Sender<()>),
}

/// Строка `GET /api/wan`.
#[derive(Debug, serde::Serialize)]
pub struct WanEntry {
    pub id: String,
    /// Описание интерфейса в NDMS; пустое — id.
    pub label: String,
    pub up: bool,
}

#[derive(Clone)]
pub struct Tunnels {
    x: Arc<Inner>,
}

struct Inner {
    w: World,
    wan: Arc<Mutex<WanModel>>,
    /// Сколько раз поднимался WAN (`Tunnels::wan_ups`).
    wan_ups: watch::Sender<u64>,
    /// Выходы в интернет (`Tunnels::wans`).
    wans: watch::Sender<Wans>,
    /// `None` — остановлен (`shutdown`): приём событий закрыт.
    tasks: Mutex<Option<BTreeMap<TunnelId, TaskHandle>>>,
    notify: mpsc::UnboundedSender<Notice>,
    msgs: mpsc::UnboundedSender<Msg>,
    rand: Mutex<Box<dyn Read + Send>>,
    now: fn() -> u64,
    /// Удаления в полёте.
    deleting: Mutex<BTreeSet<TunnelId>>,
    /// Читатель приёмника хуков и цикл супервизора.
    jobs: Mutex<Option<(JoinHandle<()>, JoinHandle<()>)>>,
    /// Тела вызовов в своих задачах (`detached`): снятие и признак конца (отправитель
    /// живёт в теле — его закрытие и есть конец).
    bodies: Mutex<Vec<(AbortHandle, watch::Receiver<()>)>>,
}

/// Задача на каждую запись `core.json`, читатель хуков и цикл (нужен tokio-рантайм).
/// `hooks` — приёмник `facade::start`; `rand` — источник id (`/dev/urandom`); `now` —
/// unix-секунды для `created_at`.
pub fn spawn(w: World, hooks: mpsc::Receiver<Hook>, rand: Box<dyn Read + Send>, now: fn() -> u64) -> Tunnels {
    let (notify, notices) = mpsc::unbounded_channel();
    let (msgs, rx) = mpsc::unbounded_channel();
    let wan = Arc::new(Mutex::new(WanModel::default()));
    let tasks = w
        .store
        .get()
        .tunnels
        .iter()
        .map(|(id, _)| (id.clone(), task::spawn(id.clone(), w.clone(), wan.clone(), notify.clone())))
        .collect();
    let x = Arc::new(Inner {
        w,
        wan,
        wan_ups: watch::channel(0).0,
        wans: watch::channel(Wans::default()).0,
        tasks: Mutex::new(Some(tasks)),
        notify,
        msgs: msgs.clone(),
        rand: Mutex::new(rand),
        now,
        deleting: Mutex::new(BTreeSet::new()),
        jobs: Mutex::new(None),
        bodies: Mutex::new(Vec::new()),
    });
    let reader = tokio::spawn(read_hooks(hooks, msgs));
    let main = tokio::spawn(run(x.clone(), rx, notices));
    *lock(&x.jobs) = Some((reader, main));
    Tunnels { x }
}

#[cfg(test)]
mod tests {
    mod harness;
    mod commands;
    mod delete;
    mod boot;
    mod hooks;
    mod wan_batch;
    mod parent;
    mod native_parent;
    mod lost_hook;
    mod route;
    mod kmod;
    mod view;
    mod events;
    mod check;
    mod speed;
    mod router_tunnels;
    mod no_nativewg;
    mod restore;
    mod convert;
    mod mtu;

    use harness::*;
    use super::*;
    use crate::ndms::hooks::HOOKS_CAP;
    use crate::sys::exec::{AWG, Cmd, ExecError, INSMOD, Output, RMMOD, Recorder, Reply as Run, Runner, WG};
    use std::future::Future;
    use std::pin::Pin;
    use awgm_net::wgnl::{FakeWg, PeerStat};
    use crate::testutil::{FakeNdms, Reply, TmpDir, hookcap};
    use crate::tunnel::link::{self, Link};
    use crate::tunnel::observe::State;
    use crate::tunnel::record::{EndpointRoute, InterfaceEdit, WanRef, sample};
    use crate::tunnel::route::FakeResolve;
    use crate::tunnel::task::OWN_WINDOW;
    use crate::tunnel::window::CONF_SETTLE;
    use serde_json::{Value, json};
    use std::net::IpAddr;
}
