//! kernel-бэкенд (tunnels B3–B10, B16–B18): запись `OpkgTun` в NDMS, устройство amneziawg,
//! маршрут до endpoint. Каждая команда идёт через `Op` — отчёт знает, что ушло (`Sent`).

use std::collections::BTreeMap;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};

use awgm_proto::ndms::IfaceClass;
use serde_json::Value;

use super::conf;
use super::link::{self, Link};
use super::own::{self, Claim, OwnedIface};
use super::reason::Reason;
use super::record::{self, Backend, EndpointRoute, RecordError, Tunnel, TunnelId};
use super::route::{self, RouteError};
use super::world::{Report, Sent, World};
use crate::data::CoreData;
use crate::ndms::facade::{CreateError, Created, Flight};
use crate::ndms::forms::tolerate_file_exists;
use crate::ndms::ifaces::Iface;
use crate::ndms::save::RemovalHold;
use crate::ndms::write::{Tolerate, WriteError, tolerate_none};
use crate::sys::exec::{AWG, Cmd, ExecError, IP, Output, Runner};
use crate::store::UpdateError;
use crate::sys::netdev::{self, DevKind};

mod create;
mod bring_up;
mod path;
mod teardown;

pub(super) use bring_up::{drop_dns, replace_addresses};
pub use teardown::forget_link;
pub(super) use teardown::{drop_iface, has_v6, leave, remove_labelled, remove_stray, remove_strays, v4};
pub(super) use path::{free as path_free, release_route, through_wan};

use create::start_steps;
use teardown::remove_steps;
use teardown::renew_port_steps;
use teardown::retarget_steps;
use teardown::stop_steps;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartMode {
    Cold,
    Adopt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Started {
    /// Поднят на этом адресе endpoint; `None` — адрес не узнан (приём работающего при
    /// отказе DNS: живёт на прежнем, отправленного нами здесь нет).
    Up(Option<SocketAddr>),
    /// Намерение сменилось до `up` — шаг откатан (ревью C2).
    Withdrawn,
}

#[derive(Debug, Clone, Copy)]
pub struct WanDev<'a> {
    pub id: &'a str,
    pub dev: &'a str,
    pub src: Option<IpAddr>,
}

/// Родитель (B18): чей интерфейс — помнится в маршруте, устройство бывает пересоздано под другим именем.
#[derive(Debug, Clone, Copy)]
pub struct ParentDev<'a> {
    pub id: &'a TunnelId,
    pub dev: &'a str,
}

/// Старт (B8). Запись туннеля читается здесь же (`w.store.get()`). Ни `WAN`, ни родителя —
/// отказ `WanDown` до любой команды. `ep` — уже разрешённый адрес с именем, чей он:
/// имя в записи успели сменить — резолв здесь, как и без него.
///
/// Не отменять (не класть в `select!`): брошенный после POST создания шаг оставит запись
/// без подтверждения и сноса (контракт `Ndms::create`), а начатую подмену устройства — на
/// середине.
pub async fn start(
    w: &World,
    id: &TunnelId,
    wan: Option<WanDev<'_>>,
    parent: Option<ParentDev<'_>>,
    ep: Option<(&str, SocketAddr)>,
    mode: StartMode,
) -> Report<Started> {
    let mut op = Op::new(w, id);
    let r = start_steps(&mut op, wan, parent, ep, mode).await;
    op.report(r)
}

pub async fn stop(w: &World, id: &TunnelId) -> Report<()> {
    let mut op = Op::new(w, id);
    let r = stop_steps(&mut op).await;
    op.report(r)
}

/// Снос (B9, B10). Отчёт — и при отказе: упавшее удаление уже могло послать `down`.
/// Не отменять (не класть в `select!`): брошенный снос оставит запись и устройство на
/// середине порядка B9.
pub async fn remove(w: &World, id: &TunnelId) -> Report<()> {
    let mut op = Op::new(w, id);
    let r = remove_steps(&mut op).await;
    op.report(r)
}

/// Новый адрес endpoint без перезапуска (failover, DDNS, B18): `awg set … endpoint` и
/// перестановка маршрута до endpoint.
pub async fn retarget(
    w: &World,
    id: &TunnelId,
    endpoint: SocketAddr,
    wan: Option<WanDev<'_>>,
    parent: Option<ParentDev<'_>>,
) -> Report<()> {
    let mut op = Op::new(w, id);
    let r = retarget_steps(&mut op, endpoint, wan, parent).await;
    op.report(r)
}

/// Новый исходный порт (pingcheck B11): провайдер режет по кортежу адресов и портов. Интерфейс не опускается.
pub async fn renew_port(w: &World, id: &TunnelId) -> Report<()> {
    let op = Op::new(w, id);
    let r = renew_port_steps(&op).await;
    op.report(r)
}

/// Шаг с учётом ушедшего: все команды NDMS и ядра — через него (и nativewg-бэкенда).
pub(super) struct Op<'a> {
    pub(super) w: &'a World,
    pub(super) id: &'a TunnelId,
    any: AtomicBool,
    pub(super) updown: Option<bool>,
    /// `Sent::lost`. У kernel за `up`/`down` всегда идут свои шаги (маршрут, подмена
    /// устройства, серверы имён) — не ставится никогда; ставит nativewg.
    pub(super) lost: bool,
    /// `Sent::mtu`; ставит nativewg.
    pub(super) mtu: bool,
}

impl<'a> Op<'a> {
    pub(super) fn new(w: &'a World, id: &'a TunnelId) -> Self {
        Op { w, id, any: AtomicBool::new(false), updown: None, lost: false, mtu: false }
    }

    pub(super) fn report<T>(self, result: Result<T, Reason>) -> Report<T> {
        Report { result, sent: Sent { any: self.any.into_inner(), updown: self.updown, lost: self.lost, mtu: self.mtu } }
    }

    /// Команда в NDMS сейчас уйдёт (запись, создание, снос).
    pub(super) fn mark(&self) {
        self.any.store(true, Ordering::Relaxed);
    }

    pub(super) async fn write(&self, body: &Value, tolerate: Tolerate) -> Result<Value, Reason> {
        self.mark();
        self.w.ndms.write(body, tolerate).await.map_err(Reason::from)
    }

    /// `own.up`/`own.down` — по правилу `Sent::updown`.
    pub(super) async fn updown(&mut self, body: &Value, dir: bool) -> Result<(), Reason> {
        self.mark();
        let r = self.w.ndms.write(body, tolerate_none).await;
        if may_apply(&r) {
            self.updown = Some(dir);
        }
        r.map(drop).map_err(Reason::from)
    }

    pub(super) async fn ip(&self, args: &[&str]) -> Result<Output, Reason> {
        let cmd = Cmd { program: IP, args: args.iter().map(|a| (*a).to_owned()).collect(), stdin: None };
        self.run(&cmd).await.map_err(kernel)
    }

    /// Свой раздел записи; мутатор получает id туннеля.
    pub(super) async fn save(
        &self,
        f: impl FnOnce(&mut CoreData, &TunnelId) -> Result<(), RecordError> + Send + 'static,
    ) -> Result<(), Reason> {
        let id = self.id.clone();
        self.w
            .store
            .update(move |d| f(d, &id))
            .await
            .map(drop)
            .map_err(|e| Reason::Kernel(format!("core.json: {e}")))
    }

    fn kind(&self, dev: &str) -> DevKind {
        netdev::kind(&self.w.sysfs, dev)
    }
}

impl Runner for Op<'_> {
    fn run<'b>(&'b self, cmd: &'b Cmd) -> Pin<Box<dyn Future<Output = Result<Output, ExecError>> + Send + 'b>> {
        self.mark();
        self.w.run.run(cmd)
    }
}

/// Команда могла примениться: принята, ответа нет (обрыв, таймаут) или ответ не той
/// формы — отказом NDMS это не доказано (осторожная сторона).
pub(super) fn may_apply<T>(r: &Result<T, WriteError>) -> bool {
    matches!(r, Ok(_) | Err(WriteError::Transport(_) | WriteError::Shape { .. }))
}

/// Индексы отвергнутых элементов; `None` — ответа нет, любой мог примениться.
pub(super) fn failed<T>(r: &Result<T, WriteError>) -> Option<Vec<usize>> {
    match r {
        Ok(_) => Some(Vec::new()),
        Err(WriteError::Batch { failures, .. }) => Some(failures.iter().map(|(n, _)| *n).collect()),
        Err(_) => None,
    }
}

pub(super) fn kernel(e: ExecError) -> Reason {
    Reason::Kernel(e.to_string())
}

pub(super) fn tunnel<'d>(d: &'d CoreData, id: &TunnelId) -> Result<&'d Tunnel, Reason> {
    d.tunnels.get(id).ok_or_else(|| Reason::Kernel(RecordError::NotFound(id.clone()).to_string()))
}

pub(super) async fn confirm(w: &World, ndms_id: &str) -> Result<Option<Iface>, Reason> {
    w.ndms.ifaces().confirm(ndms_id).await.map_err(|e| Reason::Ndms(e.to_string()))
}

fn prove_link(op: &Op<'_>, iface: Iface, l: &Link) -> Result<OwnedIface, Reason> {
    let amneziawg = op.kind(l.kernel()) == DevKind::Amneziawg;
    own::prove(iface, op.id, Claim::Link { link: l, amneziawg })
}

/// Запись, доказанно наша, и имя её устройства.
struct Claimed {
    own: OwnedIface,
    dev: String,
    /// Создана этой попыткой — откат её сносит (F560).
    created_now: bool,
}

#[cfg(test)]
mod tests {
    mod harness;
    mod start;
    mod bring_up;
    mod remove;
    mod resume;
    mod parent;
    mod route_owner;
    mod flight;

    use harness::*;
    use super::*;
    use crate::ndms::hooks::SPOOL_FILE;
    use crate::ndms::save::{SAVE_MAX_WAIT, SAVE_WINDOW};
    use crate::sys::exec::{Recorder, Reply as Run};
    use crate::sys::kmod::Kmod;
    use crate::testutil::{FakeNdms, Reply, TmpDir};
    use crate::tunnel::record::{TunnelCreate, sample};
    use crate::tunnel::world::test_world;
    use serde_json::json;
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tokio::time::Instant;
}
