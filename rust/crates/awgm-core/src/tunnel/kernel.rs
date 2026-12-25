//! kernel-бэкенд (tunnels B3–B10, B16–B18): запись `OpkgTun` в NDMS, устройство amneziawg,
//! маршрут до endpoint. Каждая команда идёт через `Op` — отчёт знает, что ушло (`Sent`).

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};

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
use crate::ndms::write::{Tolerate, WriteError, tolerate_none};
use crate::sys::exec::{AWG, Cmd, ExecError, IP, Output, Runner};
use crate::store::UpdateError;
use crate::sys::netdev::{self, DevKind};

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
    parent_dev: Option<&str>,
    ep: Option<(&str, SocketAddr)>,
    mode: StartMode,
) -> Report<Started> {
    let mut op = Op::new(w, id);
    let r = start_steps(&mut op, wan, parent_dev, ep, mode).await;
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
    parent_dev: Option<&str>,
) -> Report<()> {
    let mut op = Op::new(w, id);
    let r = retarget_steps(&mut op, endpoint, wan, parent_dev).await;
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
}

impl<'a> Op<'a> {
    pub(super) fn new(w: &'a World, id: &'a TunnelId) -> Self {
        Op { w, id, any: AtomicBool::new(false), updown: None, lost: false }
    }

    pub(super) fn report<T>(self, result: Result<T, Reason>) -> Report<T> {
        Report { result, sent: Sent { any: self.any.into_inner(), updown: self.updown, lost: self.lost } }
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

    async fn ip(&self, args: &[&str]) -> Result<Output, Reason> {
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

pub(super) fn kernel(e: ExecError) -> Reason {
    Reason::Kernel(e.to_string())
}

fn no_route(e: RouteError) -> Reason {
    Reason::Kernel(format!("нет маршрута до endpoint: {e}"))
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

async fn start_steps(
    op: &mut Op<'_>,
    wan: Option<WanDev<'_>>,
    parent: Option<&str>,
    ep: Option<(&str, SocketAddr)>,
    mode: StartMode,
) -> Result<Started, Reason> {
    let w = op.w;
    let snap = w.store.get();
    let t = tunnel(&snap, op.id)?;
    // Приём неприменённой правки поставил бы её наполовину. Проверка — по той же записи, с
    // которой идёт старт: правка могла прийти после решения задачи.
    let mode = if t.restart_pending() { StartMode::Cold } else { mode };
    // Без пути до endpoint шаг 10 не встанет — отказ до любой команды (ревью M3).
    if wan.is_none() && parent.is_none() {
        return Err(Reason::WanDown);
    }
    // 1. Модуль и адрес endpoint — до любой команды в NDMS и ядро (ревью N8): повтор `Dns`
    // не крутит «создать запись → снести».
    w.kmod.ensure(&*op).await.map_err(|e| Reason::NoModule(e.to_string()))?;
    let resolved = match ep {
        Some((name, ep)) if name == t.peer().endpoint => Ok(ep),
        _ => route::resolve_endpoint(&*w.dns, &t.peer().endpoint).await,
    };
    let ep = match resolved {
        Ok(ep) => ep,
        Err(e) => {
            // Приём работающего (ревью T6): туннель живёт на прежнем адресе — отказ резолва
            // не причина, команд нет.
            if mode == StartMode::Adopt && admin_up(op, t).await {
                crate::log::warn(format_args!("туннель {}: DNS при приёме работающего: {e}", op.id));
                return Ok(Started::Up(None));
            }
            return Err(Reason::Dns(e));
        }
    };
    // 2. Запись.
    let Claimed { own, dev, created_now } = claim(op, t).await?;
    if mode == StartMode::Adopt && op.kind(&dev) == DevKind::Amneziawg && own.iface().conf == "running" {
        // Приём работающего (ревью N3): ни `down`, ни `up`, ни одного POST.
        return adopt_running(op, t, &dev, ep, wan, parent).await.map(|()| Started::Up(Some(ep)));
    }
    // 3–9; отказ — откат.
    let mut global = false;
    match bring_up(op, t, &own, &dev, ep, mode, &mut global).await {
        Ok(true) => {}
        Ok(false) => {
            rollback(op, &own, &dev, created_now, global).await;
            return Ok(Started::Withdrawn);
        }
        Err(e) => {
            rollback(op, &own, &dev, created_now, global).await;
            return Err(e);
        }
    }
    let config = t.config();
    op.save(move |d, id| record::set_working(d, id, Some(config))).await?;
    // 10. Без маршрута до endpoint маршрута по умолчанию нет (Р16): интерфейс остаётся поднят.
    place_route(op, ep.ip(), wan, parent, &dev).await?;
    // 11.
    if t.default_route() {
        op.write(&own.default_route(false), tolerate_none).await?;
        if has_v6(t) {
            op.write(&own.default_route6(false), tolerate_none).await?;
        }
    }
    Ok(Started::Up(Some(ep)))
}

/// Устройство amneziawg и `conf running` у доказанно нашей записи. Только чтение.
async fn admin_up(op: &Op<'_>, t: &Tunnel) -> bool {
    let Some(l) = t.link() else { return false };
    match confirm(op.w, l.ndms()).await {
        Ok(Some(i)) => {
            i.conf == "running" && op.kind(l.kernel()) == DevKind::Amneziawg && prove_link(op, i, l).is_ok()
        }
        _ => false,
    }
}

/// Шаг 2: проверка записи, при надобности — создание (rci B6, B8; Р22; F517).
async fn claim(op: &Op<'_>, t: &Tunnel) -> Result<Claimed, Reason> {
    let w = op.w;
    match (t.link(), t.creating()) {
        (Some(l), _) => match confirm(w, l.ndms()).await? {
            Some(iface) => {
                let own = prove_link(op, iface, l)?;
                Ok(Claimed { own, dev: l.kernel().to_owned(), created_now: false })
            }
            None => {
                let k = l.kernel();
                match op.kind(k) {
                    DevKind::Absent => {}
                    // Чужой tun с держателем не трогаем (F500).
                    DevKind::Tun if netdev::tun_holder(&w.proc, k).is_some() => {
                        return Err(Reason::Foreign(l.ndms().to_owned()));
                    }
                    // Запись не создать, пока живо устройство (B3).
                    _ => {
                        op.ip(&["link", "del", "dev", k]).await?;
                    }
                }
                // Р22: до POST запись переходит из `link` в `creating` одним мутатором —
                // прерванное пересоздание продолжит ветка `creating`, а не встретит свою
                // запись без метки как чужую. Замок создания (В3) — до него: номер занят
                // `creating` раньше, чем модуль выберет свой.
                let flight = w.ndms.creation_flight().await;
                let n = l.ndms().to_owned();
                op.save(move |d, id| {
                    record::set_link(d, id, None)?;
                    record::set_creating(d, id, Some(n))
                })
                .await?;
                create(op, t, l.ndms(), Some(k), &flight).await
            }
        },
        (None, Some(n)) => match confirm(w, n).await? {
            None => {
                op.save(|d, id| record::set_creating(d, id, None)).await?;
                create_free(op, t).await
            }
            Some(iface) => match own::prove(iface.clone(), op.id, Claim::Creating { name: n, held: held(op, &iface) }) {
                Err(e) => {
                    op.save(|d, id| record::set_creating(d, id, None)).await?;
                    Err(e)
                }
                Ok(own) => {
                    let k = w
                        .ndms
                        .ifaces()
                        .kernel_name(own.iface())
                        .ok_or_else(|| Reason::Ndms(format!("{n}: нет имени ядра")))?;
                    // Создана прерванной попыткой — для отката это создание этой же.
                    if let Err(e) = link_described(op, t, &own, &k).await {
                        discard(op, own.id(), &k, None).await;
                        return Err(e);
                    }
                    Ok(Claimed { own, dev: k, created_now: true })
                }
            },
        },
        (None, None) => create_free(op, t).await,
    }
}

/// Устройство ядра записи — `tun` с живым держателем (чужой процесс, F500).
fn held(op: &Op<'_>, iface: &Iface) -> bool {
    op.w.ndms.ifaces().kernel_name(iface).is_some_and(|k| op.kind(&k) == DevKind::Tun && netdev::tun_holder(&op.w.proc, &k).is_some())
}

/// Младший свободный `OpkgTun` по свежему списку (rci B8, В3): список не прочитан — номер не
/// выдаётся. Номер выбирается и занимается (`creating`) одним мутатором: два старта
/// разом не получат один номер (ревью I4). Входы мутатора — снимки до него. Замок создания
/// — до списка: снятый раньше замка, список не увидит интерфейс, созданный модулем между
/// списком и замком; держится до конца создания.
async fn create_free(op: &Op<'_>, t: &Tunnel) -> Result<Claimed, Reason> {
    let w = op.w;
    let flight = w.ndms.creation_flight().await;
    let map = w.ndms.ifaces().confirm_all().await.map_err(|e| Reason::Ndms(e.to_string()))?;
    let names = netdev::names(&w.sysfs).map_err(|e| Reason::Kernel(format!("{}: {e}", w.sysfs.display())))?;
    let live = link::live_opkgtun_devices(&names);
    let id = op.id.clone();
    let picked = w
        .store
        .update(move |d| {
            let name = link::free_opkgtun(&map, &d.tunnels, &|dev| live.contains(dev));
            record::set_creating(d, &id, Some(name))
        })
        .await;
    match picked {
        Ok(_) => {}
        Err(UpdateError::Rejected(e)) => return Err(Reason::Kernel(e.to_string())),
        Err(UpdateError::Io(e)) => return Err(Reason::Kernel(format!("core.json: {e}"))),
        Err(UpdateError::Closed) => return Err(Reason::Kernel("core.json: хранилище закрыто".into())),
    }
    let snap = w.store.get();
    // Только что записано мутатором выше.
    let name = tunnel(&snap, op.id)?.creating().ok_or_else(|| Reason::Kernel("core.json: creating пропал".into()))?;
    create(op, t, name, None, &flight).await
}

/// Создание записи `name`, уже записанной в `creating` (Р22: до POST); `want` — имя ядра,
/// которое запись обязана получить (пересоздание по прежнему `link`). Отказ после
/// создания — созданное сносится (rci B6, F560).
async fn create(op: &Op<'_>, t: &Tunnel, name: &str, want: Option<&str>, flight: &Flight) -> Result<Claimed, Reason> {
    op.mark();
    let created = match op.w.ndms.create(name, flight).await {
        Ok(c) => c,
        Err(e) => return Err(create_failed(op, name, e).await),
    };
    let k = created.kernel().to_owned();
    match describe_created(op, t, &created, want).await {
        Ok(own) => Ok(Claimed { own, dev: k, created_now: true }),
        Err(e) => {
            discard(op, name, &k, None).await;
            Err(e)
        }
    }
}

async fn describe_created(op: &Op<'_>, t: &Tunnel, created: &Created, want: Option<&str>) -> Result<OwnedIface, Reason> {
    let (name, k) = (created.id(), created.kernel());
    if let Some(want) = want
        && want != k
    {
        return Err(Reason::Rejected(format!("{name}: устройство {k}, а не {want}")));
    }
    let own = own::created(created, "OpkgTun");
    link_described(op, t, &own, k).await?;
    Ok(own)
}

/// Метка, затем `link` (он же снимает `creating`). Не наоборот: `link` без метки после
/// падения доказал бы свою запись чужой; `creating` с меткой — продолжение (Р22).
async fn link_described(op: &Op<'_>, t: &Tunnel, own: &OwnedIface, k: &str) -> Result<(), Reason> {
    op.write(&own.describe(&link::description(t.name(), op.id)), tolerate_none).await?;
    let l = Link::from_system(Backend::Kernel, own.id().to_owned(), k.to_owned());
    op.save(move |d, id| record::set_link(d, id, Some(l))).await
}

/// Отказ создания. Запись могла остаться — тогда `creating` держит её имя: следующий старт
/// продолжит по нему (Р22), а не бросит сиротой.
async fn create_failed(op: &Op<'_>, name: &str, e: CreateError) -> Reason {
    let (left, reason) = match e {
        // POST мог дойти.
        CreateError::Write(e @ WriteError::Transport(_)) => (true, Reason::from(e)),
        CreateError::Write(e) => (false, Reason::from(e)),
        CreateError::NotCreated { messages } => (false, Reason::Rejected(messages.join("; "))),
        // В3: следующий номер не пробуется.
        e @ CreateError::NoFreeIndex => (false, Reason::Rejected(e.to_string())),
        e @ CreateError::Unconfirmed { removed: true, .. } => (false, Reason::Ndms(e.to_string())),
        e @ CreateError::Unconfirmed { removed: false, .. } => {
            crate::log::error(format_args!("туннель {}: запись {name} осталась в NDMS: {e}", op.id));
            (true, Reason::Ndms(e.to_string()))
        }
    };
    if !left && let Err(e) = op.save(|d, id| record::set_creating(d, id, None)).await {
        crate::log::warn(format_args!("туннель {}: {e}", op.id));
    }
    reason
}

/// Снос записи, созданной этой попыткой (с удержанием сохранения, rci B9), и остатка
/// устройства. `global` — ставили `ip global` (шаг 4): снимается до `no interface` (B9).
/// Снос не прошёл — `creating` держит имя (Р22), `link` снят: запись не потеряна.
async fn discard(op: &Op<'_>, name: &str, k: &str, global: Option<&OwnedIface>) {
    let w = op.w;
    let hold = w.ndms.saver().hold_for_removal().await;
    if let Some(o) = global
        && let Err(e) = op.write(&o.no_ip_global(), tolerate_none).await
    {
        crate::log::warn(format_args!("туннель {}: откат: {e}", op.id));
    }
    op.mark();
    let gone = match w.ndms.remove(name, &hold).await {
        Ok(_) => true,
        Err(e) => {
            crate::log::error(format_args!("туннель {}: запись {name} не снесена: {e}", op.id));
            false
        }
    };
    drop(hold);
    if gone && let Err(e) = del_leftover(op, k).await {
        crate::log::warn(format_args!("туннель {}: откат: {e}", op.id));
    }
    let n = name.to_owned();
    let saved = op
        .save(move |d, id| {
            record::set_link(d, id, None)?;
            record::set_creating(d, id, (!gone).then_some(n))
        })
        .await;
    if let Err(e) = saved {
        crate::log::warn(format_args!("туннель {}: откат: {e}", op.id));
    }
}

/// Шаги 3–9. `Ok(false)` — намерение сменилось до `up` (ревью C2). `global` — батч шага 4
/// ушёл (`ip global` мог встать).
async fn bring_up(
    op: &mut Op<'_>,
    t: &Tunnel,
    own: &OwnedIface,
    k: &str,
    ep: SocketAddr,
    mode: StartMode,
    global: &mut bool,
) -> Result<bool, Reason> {
    let w = op.w;
    // 3. Подмена устройства — под барьером списков (B9): список посреди неё увидел бы
    // запись без устройства.
    {
        let _hold = w.ndms.hold_lists().await;
        let kind = op.kind(k);
        if own.iface().conf == "running" && kind != DevKind::Absent {
            op.updown(&own.down(), false).await?;
        }
        let holder = (kind == DevKind::Tun).then(|| netdev::tun_holder(&w.proc, k)).flatten();
        match kind {
            DevKind::Absent => {}
            // Сверка той же записи: сессия не рвётся (B6, F129).
            DevKind::Amneziawg if mode == StartMode::Adopt => {}
            _ if holder.is_some() => {
                return Err(Reason::Kernel(format!("{k}: устройство держит процесс {}", holder.unwrap_or_default())));
            }
            // Холодный старт пересоздаёт и живое amneziawg: setconf не сбрасывает убранные
            // параметры (B6, #1210).
            _ => {
                op.ip(&["link", "del", "dev", k]).await?;
            }
        }
        if op.kind(k) == DevKind::Absent {
            op.ip(&["link", "add", "dev", k, "type", "amneziawg"]).await?;
        }
        if op.kind(k) != DevKind::Amneziawg {
            return Err(Reason::Kernel(format!("{k}: устройство не amneziawg")));
        }
    }
    // Старт поверх неснятой конфигурации (без «Стоп»): её серверов имён в записи может уже не быть.
    if mode == StartMode::Cold {
        drop_dns(op, Some(own)).await?;
    }
    // 4. Настройки NDMS одним батчем; IPv6 в NDMS не идёт (B5).
    let i = t.interface();
    let mut cmds = Vec::new();
    if let Some((a, m)) = i.addresses.iter().find_map(|a| v4(a)) {
        cmds.push(own.address(a, m));
    }
    cmds.push(own.mtu_mss(i.mtu));
    // Отказ команд до этого индекса — откат; дальше — W (её пишет фасад).
    let critical = cmds.len();
    cmds.push(own.ip_global());
    let ns = cmds.len();
    cmds.extend(i.dns.iter().map(|a| own.name_server(*a, false)));
    op.mark();
    *global = true;
    let r = w.ndms.write_batch(&cmds, tolerate_none).await;
    let failed: Option<Vec<usize>> = match &r {
        Ok(_) => Some(Vec::new()),
        Err(WriteError::Batch { failures, .. }) => Some(failures.iter().map(|(n, _)| *n).collect()),
        // Ответа нет — любая команда могла примениться.
        Err(_) => None,
    };
    // Сервер имён, который мог встать, — в `owned` (ревью N10): снимет его откат или «Стоп».
    let mut set = tunnel(&w.store.get(), op.id)?.dns_set().to_vec();
    for (n, a) in i.dns.iter().enumerate() {
        let maybe = failed.as_ref().is_none_or(|f| !f.contains(&(ns + n)));
        if maybe && !set.contains(a) {
            set.push(*a);
        }
    }
    op.save(move |d, id| record::set_dns(d, id, set)).await?;
    match (r, failed) {
        (Ok(_), _) => {}
        (Err(e), Some(f)) if f.iter().all(|n| *n >= critical) => drop(e),
        (Err(e), _) => return Err(Reason::from(e)),
    }
    // 5–8.
    op.ip(&["link", "set", "dev", k, "mtu", &i.mtu.to_string()]).await?;
    let verb = match mode {
        StartMode::Cold => "setconf",
        // Сессия не рвётся (F129).
        StartMode::Adopt => "syncconf",
    };
    syncconf(op, t, k, verb, ep).await?;
    replace_addresses(op, t, k).await?;
    op.ip(&["link", "set", "up", "dev", k]).await?;
    // 9. Намерение — заново прямо перед `up` (ревью C2): «Стоп» во время старта.
    let Some(proof) = record::enabled_proof(&w.store.get(), op.id) else { return Ok(false) };
    op.updown(&own.up(&proof), true).await?;
    Ok(true)
}

/// Ключи — только через stdin (B8, Р3).
async fn syncconf(op: &Op<'_>, t: &Tunnel, k: &str, verb: &str, ep: SocketAddr) -> Result<(), Reason> {
    let cmd = Cmd {
        program: AWG,
        args: vec![verb.to_owned(), k.to_owned(), "/dev/stdin".to_owned()],
        stdin: Some(conf::setconf(t, Some(ep)).into_bytes()),
    };
    op.run(&cmd).await.map(drop).map_err(kernel)
}

/// `replace`, не `add`: хук NDMS кладёт адрес сам (B5).
async fn replace_addresses(op: &Op<'_>, t: &Tunnel, k: &str) -> Result<(), Reason> {
    for a in &t.interface().addresses {
        op.ip(&["address", "replace", a, "dev", k]).await?;
    }
    Ok(())
}

/// Приём работающего: только `syncconf`, адреса и маршрут (ревью N3).
async fn adopt_running(
    op: &Op<'_>,
    t: &Tunnel,
    k: &str,
    ep: SocketAddr,
    wan: Option<WanDev<'_>>,
    parent: Option<&str>,
) -> Result<(), Reason> {
    syncconf(op, t, k, "syncconf", ep).await?;
    replace_addresses(op, t, k).await?;
    place_route(op, ep.ip(), wan, parent, k).await
}

/// Маршрут до endpoint (B16, B18) в `owned`. Прежний свой в другое место снимается до
/// нового. Тот же по записи всё равно ставится (`replace`): устройство WAN или родителя
/// могло пересоздаться и унести строку с собой (PPPoE, финальное ревью C1), а запись
/// `owned` об этом не знает.
async fn place_route(op: &Op<'_>, ip: IpAddr, wan: Option<WanDev<'_>>, parent: Option<&str>, k: &str) -> Result<(), Reason> {
    let snap = op.w.store.get();
    let others: Vec<&EndpointRoute> =
        snap.tunnels.iter().filter(|(i, _)| *i != op.id).filter_map(|(_, t)| t.endpoint_route()).collect();
    let (dev, wan_id) = match (parent, wan) {
        (Some(p), _) => (p, None),
        (None, Some(w)) => (w.dev, Some(w.id)),
        (None, None) => return Err(Reason::WanDown),
    };
    if let Some(old) = tunnel(&snap, op.id)?.endpoint_route()
        && !(old.ip == ip && old.dev == dev && old.wan.as_deref() == wan_id)
    {
        route::unset(op, old, &others).await.map_err(|e| Reason::Kernel(e.to_string()))?;
        op.save(|d, id| record::set_endpoint_route(d, id, None)).await?;
    }
    let r = match (parent, wan) {
        (Some(p), _) => route::set_via_parent(op, ip, p, &others).await,
        (None, Some(w)) => route::set(op, ip, w.id, w.dev, w.src, k, &others).await,
        (None, None) => unreachable!("разобрано выше"),
    }
    .map_err(no_route)?;
    op.save(move |d, id| record::set_endpoint_route(d, id, Some(r))).await
}

/// Откат шагов 3–9. `down` не шлём: запись поднимает только шаг 9, а его оборванный `up`
/// решает задача туннеля по наблюдению (отчёт `updown == Some(true)`). Сбои — W: причина
/// отказа — исходная.
async fn rollback(op: &Op<'_>, own: &OwnedIface, k: &str, created_now: bool, global: bool) {
    if let Err(e) = drop_dns(op, Some(own)).await {
        crate::log::warn(format_args!("туннель {}: откат: {e}", op.id));
    }
    if let Err(e) = swap(op, k, true).await {
        crate::log::warn(format_args!("туннель {}: откат: {e}", op.id));
    }
    if created_now {
        discard(op, own.id(), k, global.then_some(own)).await;
    }
}

/// amneziawg → tun под барьером списков (B9). `tun` — запись NDMS есть и ждёт своё устройство.
async fn swap(op: &Op<'_>, k: &str, tun: bool) -> Result<(), Reason> {
    let _hold = op.w.ndms.hold_lists().await;
    if op.kind(k) == DevKind::Amneziawg {
        op.ip(&["link", "del", "dev", k]).await?;
        if tun {
            op.ip(&["tuntap", "add", "dev", k, "mode", "tun"]).await?;
        }
    }
    Ok(())
}

/// Серверы имён, поставленные нами (`dns_set`), — по признаку, а не по тому, слали ли
/// `down` (ревью N10). Записи нет — её серверы ушли вместе с ней. Неснятые остаются в наборе.
pub(super) async fn drop_dns(op: &Op<'_>, own: Option<&OwnedIface>) -> Result<(), Reason> {
    let set = tunnel(&op.w.store.get(), op.id)?.dns_set().to_vec();
    if set.is_empty() {
        return Ok(());
    }
    let mut left = Vec::new();
    let mut first = None;
    if let Some(o) = own {
        for a in set {
            if let Err(e) = op.write(&o.name_server(a, true), tolerate_none).await {
                left.push(a);
                first.get_or_insert(e);
            }
        }
    }
    op.save(move |d, id| record::set_dns(d, id, left)).await?;
    first.map_or(Ok(()), Err)
}

/// Шаги `stop` после проверки записи: снимается только поставленное.
async fn teardown(op: &mut Op<'_>, k: &str, own: Option<&OwnedIface>) -> Result<(), Reason> {
    // Не только свой подъём: так «Стоп» гасит и поднятую не нами (ревью N6).
    if let Some(o) = own
        && o.iface().conf == "running"
    {
        op.updown(&o.down(), false).await?;
    }
    // Записи нет — tun ей не нужен: живой занял бы номер (B3).
    swap(op, k, own.is_some()).await?;
    release(op, own).await
}

/// Своё вне записи NDMS: маршрут до endpoint и серверы имён (`owned`). Остаток держал бы
/// адрес endpoint чужим туннелям (`Conflict`) и после потери `link`.
async fn release(op: &Op<'_>, own: Option<&OwnedIface>) -> Result<(), Reason> {
    let snap = op.w.store.get();
    if let Some(r) = tunnel(&snap, op.id)?.endpoint_route() {
        let others: Vec<&EndpointRoute> =
            snap.tunnels.iter().filter(|(i, _)| *i != op.id).filter_map(|(_, t)| t.endpoint_route()).collect();
        route::unset(op, r, &others).await.map_err(|e| Reason::Kernel(e.to_string()))?;
        op.save(|d, id| record::set_endpoint_route(d, id, None)).await?;
    }
    drop_dns(op, own).await
}

/// Запись NDMS снесена не нами (B21): своё в ядре и `owned` убирается, затем `link`
/// снимается. В NDMS — ни одной команды. `ndms` — id снесённой записи: `link` к этому
/// моменту мог смениться (пересоздание) — тогда не трогается ничего.
pub async fn forget_link(w: &World, id: &TunnelId, ndms: &str) -> Report<()> {
    let mut op = Op::new(w, id);
    let r = forget_steps(&mut op, ndms).await;
    op.report(r)
}

async fn forget_steps(op: &mut Op<'_>, ndms: &str) -> Result<(), Reason> {
    let snap = op.w.store.get();
    let Some(l) = tunnel(&snap, op.id)?.link().filter(|l| l.ndms() == ndms) else { return Ok(()) };
    teardown(op, l.kernel(), None).await?;
    op.save(|d, id| record::set_link(d, id, None)).await
}

async fn stop_steps(op: &mut Op<'_>) -> Result<(), Reason> {
    let snap = op.w.store.get();
    let t = tunnel(&snap, op.id)?;
    let Some(l) = t.link() else { return release(op, None).await };
    let own = match confirm(op.w, l.ndms()).await? {
        Some(i) => Some(prove_link(op, i, l)?),
        None => None,
    };
    teardown(op, l.kernel(), own.as_ref()).await
}

async fn remove_steps(op: &mut Op<'_>) -> Result<(), Reason> {
    let w = op.w;
    let snap = w.store.get();
    let t = tunnel(&snap, op.id)?;
    let Some(l) = t.link() else {
        release(op, None).await?;
        return match t.creating() {
            Some(n) => remove_creating(op, n).await,
            None => Ok(()),
        };
    };
    let Some(iface) = confirm(w, l.ndms()).await? else {
        teardown(op, l.kernel(), None).await?;
        return op.save(|d, id| record::set_link(d, id, None)).await;
    };
    let own = prove_link(op, iface, l)?;
    // После последней проверки, способной отказать без команд (B10).
    let hold = w.ndms.saver().hold_for_removal().await;
    teardown(op, l.kernel(), Some(&own)).await?;
    if t.default_route() {
        op.write(&own.default_route(true), tolerate_file_exists).await?;
        if has_v6(t) {
            op.write(&own.default_route6(true), tolerate_file_exists).await?;
        }
    }
    // Снятие отсутствующего `ip global` тихое (стенд 5.02.C.2, задача 2) — без признака.
    op.write(&own.no_ip_global(), tolerate_none).await?;
    op.mark();
    w.ndms.remove(own.id(), &hold).await?;
    drop(hold);
    // `no interface` сносит устройство сам (стенд 20.12).
    del_leftover(op, l.kernel()).await?;
    op.save(|d, id| record::set_link(d, id, None)).await
}

/// Снос записи прерванного создания (Р22): своя (пустое описание или своя метка) —
/// сносится с удержанием; нет или чужая — `creating` просто забывается.
async fn remove_creating(op: &Op<'_>, n: &str) -> Result<(), Reason> {
    let w = op.w;
    if let Some(iface) = confirm(w, n).await?
        && let Ok(own) = own::prove(iface.clone(), op.id, Claim::Creating { name: n, held: held(op, &iface) })
    {
        let hold = w.ndms.saver().hold_for_removal().await;
        op.mark();
        w.ndms.remove(own.id(), &hold).await?;
    }
    op.save(|d, id| record::set_creating(d, id, None)).await
}

async fn del_leftover(op: &Op<'_>, k: &str) -> Result<(), Reason> {
    let cmd = Cmd { program: IP, args: vec!["link".into(), "del".into(), "dev".into(), k.to_owned()], stdin: None };
    match op.run(&cmd).await {
        Err(ExecError::Failed { stderr, .. }) if stderr.contains("Cannot find device") => Ok(()),
        r => r.map(drop).map_err(kernel),
    }
}

/// Имя своего устройства amneziawg; другому (`tun` прошивки) и пропавшему команд `awg` не шлём.
fn running_dev<'t>(op: &Op<'_>, t: &'t Tunnel) -> Result<&'t str, Reason> {
    let k = t.link().ok_or_else(|| Reason::Kernel("туннель не запущен".into()))?.kernel();
    if op.kind(k) != DevKind::Amneziawg {
        return Err(Reason::Kernel(format!("{k}: устройство не amneziawg")));
    }
    Ok(k)
}

async fn renew_port_steps(op: &Op<'_>) -> Result<(), Reason> {
    let snap = op.w.store.get();
    let k = running_dev(op, tunnel(&snap, op.id)?)?;
    let cmd = Cmd { program: AWG, args: ["set", k, "listen-port", "0"].map(str::to_owned).to_vec(), stdin: None };
    op.run(&cmd).await.map(drop).map_err(kernel)
}

async fn retarget_steps(
    op: &mut Op<'_>,
    endpoint: SocketAddr,
    wan: Option<WanDev<'_>>,
    parent: Option<&str>,
) -> Result<(), Reason> {
    if wan.is_none() && parent.is_none() {
        return Err(Reason::WanDown);
    }
    let snap = op.w.store.get();
    let t = tunnel(&snap, op.id)?;
    let k = running_dev(op, t)?;
    // Правка сервера не применена — работает прежний пир: `set` с ключом записи добавил бы второго.
    let key = &t.working_peer().unwrap_or(t.peer()).public_key;
    let cmd = Cmd {
        program: AWG,
        args: ["set", k, "peer", key, "endpoint", &endpoint.to_string()].map(str::to_owned).to_vec(),
        stdin: None,
    };
    op.run(&cmd).await.map_err(kernel)?;
    place_route(op, endpoint.ip(), wan, parent, k).await
}

/// `a.b.c.d/p` → адрес и маска.
pub(super) fn v4(prefix: &str) -> Option<(Ipv4Addr, Ipv4Addr)> {
    let (a, p) = prefix.split_once('/')?;
    let a: Ipv4Addr = a.parse().ok()?;
    let p: u32 = p.parse().ok()?;
    let mask = u32::MAX.checked_shl(32 - p).unwrap_or(0);
    Some((a, Ipv4Addr::from(mask)))
}

pub(super) fn has_v6(t: &Tunnel) -> bool {
    t.interface().addresses.iter().any(|a| a.split_once('/').is_some_and(|(a, _)| a.parse::<std::net::Ipv6Addr>().is_ok()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndms::hooks::SPOOL_FILE;
    use crate::ndms::save::{SAVE_AFTER_REMOVAL, SAVE_MAX_WAIT, SAVE_WINDOW};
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

    const KN1810: &str = include_str!("../ndms/testdata/show_interface_kn1810.json");
    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    const PRIV: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
    const LABEL: &str = "tun [awgm:t-aaaaaa]";
    const WAN: WanDev<'static> = WanDev { id: "GigabitEthernet1", dev: "eth3", src: None };

    /// Команды с моментом — для общей ленты с POST фейка (время настоящее).
    struct Tape {
        rec: Arc<Recorder>,
        log: Mutex<Vec<(Instant, String)>>,
    }

    impl Runner for Tape {
        fn run<'a>(&'a self, cmd: &'a Cmd) -> Pin<Box<dyn Future<Output = Result<Output, ExecError>> + Send + 'a>> {
            self.log.lock().unwrap().push((Instant::now(), cmd.line()));
            self.rec.run(cmd)
        }
    }

    struct Fx {
        f: FakeNdms,
        d: TmpDir,
        w: World,
        rec: Arc<Recorder>,
        tape: Arc<Tape>,
        id: TunnelId,
    }

    async fn fx(f: FakeNdms) -> Fx {
        let d = TmpDir::new("kernel");
        let (mut w, rec, _dns, _wg) = test_world(&f, &d).await;
        let tape = Arc::new(Tape { rec: rec.clone(), log: Mutex::default() });
        w.run = tape.clone();
        Fx { f, d, w, rec, tape, id: "t-aaaaaa".parse().unwrap() }
    }

    /// Запись `OpkgTun3` в NDMS (описание, `conf`) и туннель с `link` на неё; `dev` — вид
    /// устройства `opkgtun3` (`None` — нет).
    async fn linked(c: TunnelCreate, desc: &str, conf: &str, dev: Option<&str>) -> Fx {
        let f = FakeNdms::start(KN1810).await;
        let state = if conf == "running" { "up" } else { "down" };
        f.set_iface("OpkgTun3", json!({"description": desc, "state": state, "summary": {"layer": {"conf": conf}}}));
        let x = fx(f).await;
        x.seed(c, Some(("OpkgTun3", "opkgtun3"))).await;
        if let Some(k) = dev {
            x.dev("opkgtun3", k);
        }
        x
    }

    impl Fx {
        async fn seed(&self, c: TunnelCreate, link: Option<(&str, &str)>) {
            let l = link.map(|(n, k)| Link::from_system(Backend::Kernel, n.into(), k.into()));
            self.owned(move |d, id| {
                record::create(d, id.clone(), c, None, 1)?;
                record::set_enabled(d, id, true)?;
                record::set_link(d, id, l)
            })
            .await;
        }

        async fn owned(&self, f: impl FnOnce(&mut CoreData, &TunnelId) -> Result<(), RecordError> + Send + 'static) {
            let id = self.id.clone();
            self.w.store.update(move |d| f(d, &id)).await.unwrap();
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

        fn kind(&self, name: &str) -> DevKind {
            netdev::kind(&self.w.sysfs, name)
        }

        fn gw(&self) {
            self.rec.rule("route get", Run::Ok("192.0.2.1 via 10.1.1.1 dev eth3 src 10.1.1.2"));
        }

        /// POST записи — без сохранения и резолвера имён.
        fn posts(&self) -> Vec<Value> {
            self.f.posts().into_iter().filter(keep).collect()
        }

        fn lines(&self) -> Vec<String> {
            self.rec.lines()
        }

        /// POST и команды одной лентой по времени.
        fn ribbon(&self) -> Vec<String> {
            let mut all: Vec<(Instant, String)> = self
                .f
                .requests()
                .into_iter()
                .filter(|r| r.method == "POST" && keep(&r.body))
                .map(|r| (r.at, r.body.to_string()))
                .collect();
            all.extend(self.tape.log.lock().unwrap().iter().cloned());
            all.sort_by_key(|(at, _)| *at);
            all.into_iter().map(|(_, s)| s).collect()
        }

        async fn start(&self, mode: StartMode) -> Report<Started> {
            super::start(&self.w, &self.id, Some(WAN), None, None, mode).await
        }

        /// NDMS на POST создания: устройство tun и хук `ifcreated` с именем ядра.
        async fn ndms_creates(&self, id: &str, k: &str) {
            let body = create_b(id);
            until(|| self.f.posts().contains(&body)).await;
            self.dev(k, "tun");
            let line = format!("type=ifcreated&id={id}&system_name={k}&layer=&level=&address=&t=0.00\n");
            let spool = self.d.join("spool").join(SPOOL_FILE);
            std::fs::OpenOptions::new().append(true).open(spool).unwrap().write_all(line.as_bytes()).unwrap();
        }
    }

    fn keep(v: &Value) -> bool {
        *v != json!({"system":{"configuration":{"save":{}}}}) && !v.to_string().contains("system-name")
    }

    async fn until(mut cond: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !cond() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("условие не наступило");
    }

    fn ip(s: &str) -> String {
        format!("{IP} {s}")
    }

    fn awg(s: &str) -> String {
        format!("{AWG} {s}")
    }

    fn create_b(n: &str) -> Value {
        json!({"interface": {n: {}}})
    }
    fn describe_b(n: &str) -> Value {
        json!({"interface": {n: {"description": LABEL, "security-level": {"public": true}}}})
    }
    fn up_b(n: &str, on: bool) -> Value {
        json!({"interface": {n: {"up": on}}})
    }
    fn ns_b(n: &str, a: &str, no: bool) -> Value {
        let mut v = json!({"address": a, "interface": n});
        if no {
            v["no"] = json!(true);
        }
        json!({"ip": {"name-server": v}})
    }
    fn droute_b(n: &str, no: bool) -> Value {
        let mut v = json!({"default": true, "interface": n});
        if no {
            v["no"] = json!(true);
        }
        json!({"ip": {"route": v}})
    }
    fn remove_b(n: &str) -> Value {
        json!({"interface": {n: {"no": true}}})
    }
    fn batch_b(n: &str, dns: &[&str]) -> Value {
        let mut b = vec![
            json!({"interface": {n: {"ip": {"address": {"address": "10.0.0.2", "mask": "255.255.255.255"}}}}}),
            json!({"interface": {n: {"ip": {"mtu": 1420, "tcp": {"adjust-mss": {"pmtu": true}}}}}}),
            json!({"interface": {n: {"ip": {"global": {"auto": true}}}}}),
        ];
        b.extend(dns.iter().map(|a| ns_b(n, a, false)));
        Value::Array(b)
    }
    fn s(v: Value) -> String {
        v.to_string()
    }

    fn tun_with(f: impl FnOnce(&mut TunnelCreate)) -> TunnelCreate {
        let mut c = sample("tun");
        c.interface.private_key = PRIV.into();
        f(&mut c);
        c
    }

    fn route(ip: &str) -> EndpointRoute {
        EndpointRoute { ip: ip.parse().unwrap(), dev: "eth3".into(), wan: Some("GigabitEthernet1".into()), guard: false }
    }

    /// Холодный старт с созданием `OpkgTun0`.
    async fn cold(c: TunnelCreate) -> (Fx, Report<Started>) {
        let f = FakeNdms::start(KN1810).await;
        f.rule(&s(create_b("OpkgTun0")), Reply::Created("OpkgTun0"));
        let x = fx(f).await;
        x.gw();
        x.seed(c, None).await;
        let (r, ()) = tokio::join!(x.start(StartMode::Cold), x.ndms_creates("OpkgTun0", "opkgtun0"));
        (x, r)
    }

    // Решение владельца 21.12 (П4): первый старт kernel с созданием — у бэкенда один
    // список (выбор свободного `OpkgTun`, B8); после подтверждённого создания списка нет.
    // Мутация: подтверждение созданного свежим списком → два, красный.
    #[tokio::test]
    async fn tunnels_kernel_first_start_one_backend_list() {
        let (x, r) = cold(tun_with(|_| {})).await;
        assert!(matches!(r.result, Ok(Started::Up(Some(_)))), "{:?}", r.result);
        assert_eq!(x.f.gets("/rci/show/interface/"), 1);
    }

    // Мутация: шаг вне порядка B8 (устройство после настроек, `up` до `link set up`,
    // default route до маршрута до endpoint) → красный.
    #[tokio::test]
    async fn tunnels_b8_cold_start_order() {
        let (x, r) = cold(tun_with(|c| {
            c.default_route = true;
            c.interface.dns = vec!["1.1.1.1".parse().unwrap()];
        }))
        .await;
        assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
        assert_eq!(r.sent, Sent { any: true, updown: Some(true), lost: false });
        let n = "OpkgTun0";
        assert_eq!(
            x.ribbon(),
            vec![
                s(create_b(n)),
                s(describe_b(n)),
                ip("link del dev opkgtun0"),
                ip("link add dev opkgtun0 type amneziawg"),
                s(batch_b(n, &["1.1.1.1"])),
                ip("link set dev opkgtun0 mtu 1420"),
                awg("setconf opkgtun0 /dev/stdin"),
                ip("address replace 10.0.0.2/32 dev opkgtun0"),
                ip("link set up dev opkgtun0"),
                s(up_b(n, true)),
                ip("route get 192.0.2.1 oif eth3"),
                ip("route replace 192.0.2.1/32 via 10.1.1.1 dev eth3"),
                s(droute_b(n, false)),
            ]
        );
        let t = x.t();
        let l = t.link().unwrap();
        assert_eq!((l.ndms(), l.kernel(), t.creating()), ("OpkgTun0", "opkgtun0", None));
        assert_eq!(t.endpoint_route(), Some(&route("192.0.2.1")));
        assert_eq!(t.dns_set(), &["1.1.1.1".parse::<IpAddr>().unwrap()]);
    }

    #[tokio::test]
    async fn tunnels_b4_device_before_ndms_settings() {
        let (x, r) = cold(tun_with(|_| {})).await;
        assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
        let rb = x.ribbon();
        let at = |l: &str| rb.iter().position(|x| *x == l).unwrap_or_else(|| panic!("{l}: {rb:#?}"));
        assert!(at(&ip("link add dev opkgtun0 type amneziawg")) < at(&s(batch_b("OpkgTun0", &[]))));
    }

    // Мутация: модуль проверяется после записи → POST создания, красный.
    #[tokio::test]
    async fn tunnels_q3_no_module_sends_nothing_to_ndms() {
        let mut x = fx(FakeNdms::start(KN1810).await).await;
        x.seed(tun_with(|_| {}), None).await;
        x.w.kmod = Arc::new(Kmod::new(x.d.join("none"), x.d.join("none-sys"), Some("KN-1810".into())));
        let r = x.start(StartMode::Cold).await;
        assert!(matches!(r.result, Err(Reason::NoModule(_))), "{:?}", r.result);
        assert_eq!(r.sent, Sent::default());
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        assert!(x.lines().is_empty(), "{:?}", x.lines());
    }

    // Мутация: резолв на шаге 6 → создание и снос записи, красный.
    #[tokio::test]
    async fn tunnels_b12_dns_failure_sends_nothing() {
        let f = FakeNdms::start(KN1810).await;
        f.rule(&s(create_b("OpkgTun0")), Reply::Created("OpkgTun0"));
        let x = fx(f).await;
        x.seed(tun_with(|c| c.peer.endpoint = "vpn.invalid:51820".into()), None).await;
        for mode in [StartMode::Cold, StartMode::Adopt] {
            let r = x.start(mode).await;
            assert!(matches!(r.result, Err(Reason::Dns(_))), "{:?}", r.result);
            assert_eq!(r.sent, Sent::default());
        }
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        assert!(x.lines().is_empty(), "{:?}", x.lines());
        assert_eq!(x.t().creating(), None);
        assert!(x.w.ndms.ifaces().confirm("OpkgTun0").await.unwrap().is_none());
    }

    // Мутация: приём работающего идёт общим путём (down, батч, up) → красный.
    #[tokio::test]
    async fn tunnels_n3_adopt_of_running_sends_no_post() {
        let x = linked(tun_with(|_| {}), LABEL, "running", Some("amneziawg")).await;
        x.owned(|d, id| record::set_endpoint_route(d, id, Some(route("192.0.2.1")))).await;
        x.gw();
        let r = x.start(StartMode::Adopt).await;
        assert_eq!(r.result, Ok(Started::Up(Some("192.0.2.1:51820".parse().unwrap()))));
        assert_eq!(r.sent.updown, None);
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        // Маршрут ставится и при том же по записи (финальное ревью C1).
        assert_eq!(&x.lines()[..2], [awg("syncconf opkgtun3 /dev/stdin"), ip("address replace 10.0.0.2/32 dev opkgtun3")]);
        assert_eq!(&x.lines()[2..], [ip("route get 192.0.2.1 oif eth3"), ip("route replace 192.0.2.1/32 via 10.1.1.1 dev eth3")]);
        // Ревью T6: отказ резолва при приёме работающего — W, без команд, `Up`.
        let x = linked(tun_with(|c| c.peer.endpoint = "vpn.invalid:51820".into()), LABEL, "running", Some("amneziawg")).await;
        crate::log::take_lines();
        let r = x.start(StartMode::Adopt).await;
        assert_eq!(r.result, Ok(Started::Up(None)));
        assert_eq!(r.sent, Sent::default());
        assert!(x.posts().is_empty() && x.lines().is_empty());
        assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("DNS")));
    }

    // Мутация: `updown` по любому исходу записи / не по последней команде → красный.
    #[tokio::test]
    async fn tunnels_n2_report_says_what_was_sent() {
        // Маршрут не встал после `up:true`.
        let x = linked(tun_with(|_| {}), LABEL, "disabled", None).await;
        x.rec.rule("route get", Run::Fail);
        let r = x.start(StartMode::Cold).await;
        assert!(matches!(r.result, Err(Reason::Kernel(_))), "{:?}", r.result);
        assert_eq!(r.sent.updown, Some(true));
        // Отказ `address` после `down` шага 3.
        let x = linked(tun_with(|_| {}), LABEL, "running", Some("amneziawg")).await;
        x.f.rule("\"mask\"", Reply::Status("bad address"));
        let r = x.start(StartMode::Cold).await;
        assert!(matches!(r.result, Err(Reason::Rejected(_))), "{:?}", r.result);
        assert_eq!(r.sent.updown, Some(false));
        // Модуля нет.
        let mut x = linked(tun_with(|_| {}), LABEL, "disabled", None).await;
        x.w.kmod = Arc::new(Kmod::new(x.d.join("none"), x.d.join("none-sys"), None));
        assert_eq!(x.start(StartMode::Cold).await.sent, Sent::default());
        // `up:true` оборван — мог примениться.
        let x = linked(tun_with(|_| {}), LABEL, "disabled", None).await;
        x.f.rule("\"up\":true", Reply::Transport);
        let r = x.start(StartMode::Cold).await;
        assert!(matches!(r.result, Err(Reason::Ndms(_))), "{:?}", r.result);
        assert_eq!(r.sent.updown, Some(true));
        // `up:true` отклонён после `down` — прежнее значение.
        let x = linked(tun_with(|_| {}), LABEL, "running", Some("amneziawg")).await;
        x.f.rule("\"up\":true", Reply::Status("refused"));
        let r = x.start(StartMode::Cold).await;
        assert!(matches!(r.result, Err(Reason::Rejected(_))), "{:?}", r.result);
        assert_eq!(r.sent.updown, Some(false));
        // Удаление: обрыв на `no interface` после `down`.
        let x = linked(tun_with(|_| {}), LABEL, "running", Some("amneziawg")).await;
        x.f.rule(&s(remove_b("OpkgTun3")), Reply::Transport);
        let r = super::remove(&x.w, &x.id).await;
        assert!(matches!(r.result, Err(Reason::Ndms(_))), "{:?}", r.result);
        assert_eq!(r.sent, Sent { any: true, updown: Some(false), lost: false });
    }

    // Мутация: без списка — номер по старой карте / создание без проверки → красный.
    #[tokio::test]
    async fn storage_b8_no_list_no_opkgtun_number() {
        let x = fx(FakeNdms::start(KN1810).await).await;
        x.seed(tun_with(|_| {}), None).await;
        x.f.rule("", Reply::FailList);
        let r = x.start(StartMode::Cold).await;
        assert!(matches!(r.result, Err(Reason::Ndms(_))), "{:?}", r.result);
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        let t = x.t();
        assert_eq!((t.creating(), t.link()), (None, None));
    }

    // Мутация: без `prove` → команды в чужую запись, красный.
    #[tokio::test]
    async fn tunnels_b1_foreign_record_gets_no_command() {
        let x = linked(tun_with(|_| {}), "Home VPN", "running", None).await;
        let foreign = Err(Reason::Foreign("OpkgTun3".into()));
        assert_eq!(x.start(StartMode::Cold).await.result.map(drop), foreign.clone());
        assert_eq!(super::stop(&x.w, &x.id).await.result, foreign);
        assert_eq!(super::remove(&x.w, &x.id).await.result, foreign);
        assert!(x.posts().iter().all(|p| !p.to_string().contains("OpkgTun3")), "{:?}", x.posts());
        assert!(x.posts().is_empty() && x.lines().is_empty(), "{:?} {:?}", x.posts(), x.lines());
        assert!(x.t().link().is_some());
    }

    #[tokio::test]
    async fn tunnels_b1_live_amneziawg_proves_ownership_without_label() {
        let x = linked(tun_with(|_| {}), "Home VPN", "disabled", Some("amneziawg")).await;
        x.gw();
        let r = x.start(StartMode::Cold).await;
        assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
        assert!(x.posts().contains(&up_b("OpkgTun3", true)));
    }

    // Мутация: `creating` пишется после POST создания → красный.
    #[tokio::test]
    async fn tunnels_r22_creating_written_before_create_post() {
        let f = FakeNdms::start(KN1810).await;
        f.rule(&s(create_b("OpkgTun0")), Reply::Delay(Duration::from_millis(300), Box::new(Reply::Created("OpkgTun0"))));
        let x = fx(f).await;
        x.gw();
        x.seed(tun_with(|_| {}), None).await;
        let seen = async {
            until(|| x.f.posts().contains(&create_b("OpkgTun0"))).await;
            let core: Value = serde_json::from_slice(&std::fs::read(x.d.join("core.json")).unwrap()).unwrap();
            let creating = core["tunnels"]["t-aaaaaa"]["owned"]["creating"].clone();
            x.ndms_creates("OpkgTun0", "opkgtun0").await;
            creating
        };
        let (r, creating) = tokio::join!(x.start(StartMode::Cold), seen);
        assert_eq!(creating, json!("OpkgTun0"));
        assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
        assert_eq!(x.t().creating(), None);
    }

    // Мутация: `creating` без проверки описания / создание заново → красный.
    #[tokio::test]
    async fn tunnels_r22_crash_after_create_resumes_by_creating() {
        async fn resume(desc: &str) -> (Fx, Report<Started>) {
            let f = FakeNdms::start(KN1810).await;
            f.set_iface("OpkgTun3", json!({"description": desc}));
            f.rule("\"name\":\"OpkgTun3\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"opkgtun3"}}}"#));
            let d = TmpDir::new("kernel-r22");
            // Устройство NDMS создал сам; есть до первого списка — резолвер имя примет.
            std::fs::create_dir_all(d.join("sysfs/opkgtun3")).unwrap();
            std::fs::write(d.join("sysfs/opkgtun3/tun_flags"), "0x1001\n").unwrap();
            let (mut w, rec, _, _) = test_world(&f, &d).await;
            let tape = Arc::new(Tape { rec: rec.clone(), log: Mutex::default() });
            w.run = tape.clone();
            let x = Fx { f, d, w, rec, tape, id: "t-aaaaaa".parse().unwrap() };
            x.gw();
            x.seed(tun_with(|_| {}), None).await;
            x.owned(|d, id| record::set_creating(d, id, Some("OpkgTun3".into()))).await;
            let r = x.start(StartMode::Cold).await;
            (x, r)
        }
        let (x, r) = resume("").await;
        assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
        let posts = x.posts();
        assert!(!posts.contains(&create_b("OpkgTun3")), "{posts:?}");
        assert!(posts.contains(&describe_b("OpkgTun3")), "{posts:?}");
        let t = x.t();
        assert_eq!(t.link().map(|l| (l.ndms(), l.kernel())), Some(("OpkgTun3", "opkgtun3")));
        assert_eq!(t.creating(), None);

        let (x, r) = resume("Home VPN").await;
        assert_eq!(r.result, Err(Reason::Foreign("OpkgTun3".into())));
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        assert_eq!(x.t().creating(), None);
    }

    #[tokio::test]
    async fn tunnels_b3_stale_device_removed_before_record_created() {
        let f = FakeNdms::start(KN1810).await;
        f.rule(&s(create_b("OpkgTun3")), Reply::Created("OpkgTun3"));
        let x = fx(f).await;
        x.gw();
        x.seed(tun_with(|_| {}), Some(("OpkgTun3", "opkgtun3"))).await;
        x.dev("opkgtun3", "amneziawg");
        let (r, ()) = tokio::join!(x.start(StartMode::Cold), x.ndms_creates("OpkgTun3", "opkgtun3"));
        assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
        let rb = x.ribbon();
        let at = |l: &str| rb.iter().position(|x| *x == l).unwrap_or_else(|| panic!("{l}: {rb:#?}"));
        assert!(at(&ip("link del dev opkgtun3")) < at(&s(create_b("OpkgTun3"))));

        // Чужой tun с держателем: ни сноса, ни создания.
        let x = fx(FakeNdms::start(KN1810).await).await;
        x.seed(tun_with(|_| {}), Some(("OpkgTun3", "opkgtun3"))).await;
        x.dev("opkgtun3", "tun");
        std::fs::create_dir_all(x.w.proc.join("4242/fdinfo")).unwrap();
        std::fs::write(x.w.proc.join("4242/fdinfo/5"), "pos:\t0\niff:\topkgtun3\n").unwrap();
        let r = x.start(StartMode::Cold).await;
        assert_eq!(r.result, Err(Reason::Foreign("OpkgTun3".into())));
        assert!(x.lines().iter().all(|l| !l.contains("link del")), "{:?}", x.lines());
        assert!(x.posts().is_empty());
    }

    // Мутация: IPv6 в батче / `address add` → красный.
    #[tokio::test]
    async fn tunnels_b5_address_replace_and_no_ipv6_to_ndms() {
        let x = linked(tun_with(|c| c.interface.addresses.push("fd00::2/128".into())), LABEL, "disabled", None).await;
        x.gw();
        assert!(matches!(x.start(StartMode::Cold).await.result, Ok(Started::Up(Some(_)))));
        let lines = x.lines();
        for a in ["10.0.0.2/32", "fd00::2/128"] {
            assert!(lines.contains(&ip(&format!("address replace {a} dev opkgtun3"))), "{lines:?}");
        }
        assert!(lines.iter().all(|l| !l.contains("address add")), "{lines:?}");
        assert!(x.posts().iter().all(|p| !p.to_string().contains("\"ipv6\"")), "{:?}", x.posts());
    }

    // Мутация: Cold сохраняет живое amneziawg / Adopt пересоздаёт → красный.
    #[tokio::test]
    async fn tunnels_b6_cold_recreates_live_device_adopt_syncs() {
        let x = linked(tun_with(|_| {}), LABEL, "disabled", Some("amneziawg")).await;
        x.gw();
        assert!(matches!(x.start(StartMode::Cold).await.result, Ok(Started::Up(Some(_)))));
        let l = x.lines();
        for c in [ip("link del dev opkgtun3"), ip("link add dev opkgtun3 type amneziawg"), awg("setconf opkgtun3 /dev/stdin")] {
            assert!(l.contains(&c), "{c}: {l:?}");
        }
        let x = linked(tun_with(|_| {}), LABEL, "disabled", Some("amneziawg")).await;
        x.gw();
        assert!(matches!(x.start(StartMode::Adopt).await.result, Ok(Started::Up(Some(_)))));
        let l = x.lines();
        assert!(l.iter().all(|c| !c.contains("link del") && !c.contains("link add")), "{l:?}");
        assert!(l.contains(&awg("syncconf opkgtun3 /dev/stdin")), "{l:?}");
    }

    // Правка пришла после решения задачи о приёме: старт по этой записи — холодный, адрес прежнего
    // имени новому не достаётся; правка, пришедшая во время старта, ждёт дальше. Мутация: приём
    // ждущей правки / адрес без имени / ожидание снято не по снимку старта → красный.
    #[tokio::test]
    async fn tunnels_r14_edit_between_decision_and_start() {
        let x = linked(tun_with(|_| {}), LABEL, "running", Some("amneziawg")).await;
        x.gw();
        let edit = |ep: &str| {
            let ep = ep.to_owned();
            move |d: &mut CoreData, id: &TunnelId| {
                let p = d.tunnels.get(id).unwrap().peer().clone();
                let peer = record::PeerEdit {
                    public_key: p.public_key,
                    preshared_key: None,
                    endpoint: ep,
                    allowed_ips: p.allowed_ips,
                    persistent_keepalive: None,
                };
                record::edit(d, id, record::TunnelEdit { peer: Some(peer), ..Default::default() }, None)
            }
        };
        x.owned(edit("192.0.2.7:443")).await;
        let (old, ep) = ("192.0.2.1:51820", "192.0.2.1:51820".parse().unwrap());
        let r = super::start(&x.w, &x.id, Some(WAN), None, Some((old, ep)), StartMode::Adopt).await;
        assert_eq!(r.result, Ok(Started::Up(Some("192.0.2.7:443".parse().unwrap()))));
        assert!(x.lines().contains(&awg("setconf opkgtun3 /dev/stdin")), "{:?}", x.lines());
        assert!(!x.t().restart_pending());
        // Во время старта: снимок записи он берёт первым же шагом.
        let (r, ()) = tokio::join!(x.start(StartMode::Cold), x.owned(edit("192.0.2.9:443")));
        assert_eq!(r.result, Ok(Started::Up(Some("192.0.2.7:443".parse().unwrap()))));
        assert!(x.t().restart_pending());
        assert_eq!(x.t().working_peer().unwrap().endpoint, "192.0.2.7:443");
    }

    #[tokio::test]
    async fn tunnels_b8_setconf_via_stdin_no_key_in_argv() {
        let x = linked(tun_with(|_| {}), LABEL, "disabled", None).await;
        x.gw();
        assert!(matches!(x.start(StartMode::Cold).await.result, Ok(Started::Up(Some(_)))));
        let calls = x.rec.calls();
        let (_, args, stdin) = calls.iter().find(|(p, ..)| *p == AWG).unwrap();
        assert_eq!(args, &["setconf", "opkgtun3", "/dev/stdin"]);
        assert!(String::from_utf8_lossy(stdin.as_ref().unwrap()).contains(PRIV));
        assert!(x.lines().iter().all(|l| !l.contains(PRIV)), "{:?}", x.lines());
    }

    // Мутация: откат без сноса созданной записи / снос существовавшей → красный.
    #[tokio::test]
    async fn tunnels_b8_failure_rolls_back_and_removes_record_created_now() {
        let f = FakeNdms::start(KN1810).await;
        f.rule(&s(create_b("OpkgTun0")), Reply::Created("OpkgTun0"));
        let x = fx(f).await;
        x.rec.rule("setconf", Run::Fail);
        x.seed(tun_with(|_| {}), None).await;
        let (r, ()) = tokio::join!(x.start(StartMode::Cold), x.ndms_creates("OpkgTun0", "opkgtun0"));
        assert!(matches!(r.result, Err(Reason::Kernel(_))), "{:?}", r.result);
        let rb = x.ribbon();
        let at = |l: &str| rb.iter().position(|x| *x == l).unwrap_or_else(|| panic!("{l}: {rb:#?}"));
        let after = &rb[at(&awg("setconf opkgtun0 /dev/stdin"))..];
        assert!(after.contains(&ip("link del dev opkgtun0")), "{rb:#?}");
        assert!(after.contains(&s(remove_b("OpkgTun0"))), "{rb:#?}");
        assert!(x.t().link().is_none());
        assert_ne!(x.kind("opkgtun0"), DevKind::Amneziawg);

        let x = linked(tun_with(|_| {}), LABEL, "disabled", None).await;
        x.rec.rule("setconf", Run::Fail);
        assert!(matches!(x.start(StartMode::Cold).await.result, Err(Reason::Kernel(_))));
        assert!(!x.posts().contains(&remove_b("OpkgTun3")), "{:?}", x.posts());
        assert!(x.t().link().is_some());
        assert_ne!(x.kind("opkgtun3"), DevKind::Amneziawg);
    }

    #[tokio::test]
    async fn tunnels_b8_rollback_removes_only_accepted_name_servers() {
        let c = tun_with(|c| c.interface.dns = vec!["1.1.1.1".parse().unwrap(), "8.8.8.8".parse().unwrap()]);
        let x = linked(c, LABEL, "disabled", None).await;
        x.f.rule("8.8.8.8", Reply::Status("bad name server"));
        x.rec.rule("setconf", Run::Fail);
        assert!(matches!(x.start(StartMode::Cold).await.result, Err(Reason::Kernel(_))));
        let posts = x.posts();
        assert!(posts.contains(&ns_b("OpkgTun3", "1.1.1.1", true)), "{posts:?}");
        assert!(!posts.contains(&ns_b("OpkgTun3", "8.8.8.8", true)), "{posts:?}");
        assert!(x.t().dns_set().is_empty());
    }

    // Мутация: серверы имён снимаются только после своего `down` → красный.
    #[tokio::test]
    async fn tunnels_n10_stop_removes_dns_set_even_when_already_down() {
        let x = linked(tun_with(|_| {}), LABEL, "disabled", Some("tun")).await;
        x.owned(|d, id| record::set_dns(d, id, vec!["1.1.1.1".parse().unwrap()])).await;
        assert_eq!(super::stop(&x.w, &x.id).await.result, Ok(()));
        assert_eq!(x.posts(), vec![ns_b("OpkgTun3", "1.1.1.1", true)]);
        assert!(x.t().dns_set().is_empty());
        x.f.clear();
        let r = super::stop(&x.w, &x.id).await;
        assert_eq!((r.result, r.sent), (Ok(()), Sent::default()));
        assert!(x.posts().is_empty());
    }

    #[tokio::test]
    async fn tunnels_n6_stop_downs_record_raised_not_by_us() {
        let x = linked(tun_with(|_| {}), LABEL, "running", Some("tun")).await;
        let r = super::stop(&x.w, &x.id).await;
        assert_eq!(r.result, Ok(()));
        assert_eq!(r.sent.updown, Some(false));
        assert_eq!(x.posts(), vec![up_b("OpkgTun3", false)]);
        assert!(x.lines().is_empty(), "{:?}", x.lines());
    }

    #[tokio::test]
    async fn tunnels_rci_b6_settings_failure_removes_created() {
        let f = FakeNdms::start(KN1810).await;
        f.rule(&s(create_b("OpkgTun0")), Reply::Created("OpkgTun0"));
        f.rule("\"description\"", Reply::Status("bad description"));
        let x = fx(f).await;
        x.seed(tun_with(|_| {}), None).await;
        let (r, ()) = tokio::join!(x.start(StartMode::Cold), x.ndms_creates("OpkgTun0", "opkgtun0"));
        assert!(matches!(r.result, Err(Reason::Rejected(_))), "{:?}", r.result);
        assert!(x.posts().contains(&remove_b("OpkgTun0")), "{:?}", x.posts());
        let t = x.t();
        assert_eq!((t.link(), t.creating()), (None, None));
    }

    // Мутация: доказательство `enabled` до шага 3 → `up:true` уходит, красный.
    #[tokio::test]
    async fn tunnels_c2_intent_withdrawn_before_up_sends_no_up() {
        let x = linked(tun_with(|_| {}), LABEL, "disabled", None).await;
        // «Стоп» приходит, пока старт ждёт ответа на батч настроек (шаг 4).
        x.f.rule("\"mask\"", Reply::Delay(Duration::from_millis(200), Box::new(Reply::Ok)));
        let stop = async {
            until(|| x.f.posts().iter().any(|p| p.is_array())).await;
            x.owned(|d, id| record::set_enabled(d, id, false)).await;
        };
        let (r, ()) = tokio::join!(x.start(StartMode::Cold), stop);
        assert_eq!(r.result, Ok(Started::Withdrawn));
        assert!(x.lines().contains(&ip("link set up dev opkgtun3")), "{:?}", x.lines());
        assert!(!x.posts().contains(&up_b("OpkgTun3", true)), "{:?}", x.posts());
        assert_ne!(x.kind("opkgtun3"), DevKind::Amneziawg);
    }

    #[tokio::test]
    async fn tunnels_b8_no_endpoint_route_means_no_default_route() {
        let x = linked(tun_with(|c| c.default_route = true), LABEL, "disabled", None).await;
        x.rec.rule("route get", Run::Fail);
        let r = x.start(StartMode::Cold).await;
        assert!(matches!(&r.result, Err(Reason::Kernel(m)) if m.contains("нет маршрута до endpoint")), "{:?}", r.result);
        assert!(!x.posts().contains(&droute_b("OpkgTun3", false)), "{:?}", x.posts());
    }

    /// Поднятый туннель с маршрутом до endpoint, DNS и маршрутом по умолчанию.
    async fn raised() -> Fx {
        let c = tun_with(|c| {
            c.default_route = true;
            c.interface.dns = vec!["1.1.1.1".parse().unwrap()];
        });
        let x = linked(c, LABEL, "running", Some("amneziawg")).await;
        x.owned(|d, id| {
            record::set_endpoint_route(d, id, Some(route("192.0.2.1")))?;
            record::set_dns(d, id, vec!["1.1.1.1".parse().unwrap()])
        })
        .await;
        x
    }

    // Мутация: снос до подмены устройства / `no ip global` после `no interface` → красный.
    #[tokio::test]
    async fn tunnels_b9_remove_order() {
        let x = raised().await;
        let r = super::remove(&x.w, &x.id).await;
        assert_eq!(r.result, Ok(()));
        let n = "OpkgTun3";
        assert_eq!(
            x.ribbon(),
            vec![
                s(up_b(n, false)),
                ip("link del dev opkgtun3"),
                ip("tuntap add dev opkgtun3 mode tun"),
                ip("route del 192.0.2.1/32 dev eth3 proto boot"),
                s(ns_b(n, "1.1.1.1", true)),
                s(droute_b(n, true)),
                s(json!({"parse": "interface OpkgTun3 no ip global"})),
                s(remove_b(n)),
                ip("link del dev opkgtun3"),
            ]
        );
        let t = x.t();
        assert_eq!((t.link(), t.endpoint_route(), t.dns_set().is_empty()), (None, None, true));
    }

    #[tokio::test]
    async fn tunnels_b10_name_server_removed_before_no_interface() {
        let x = raised().await;
        assert_eq!(super::remove(&x.w, &x.id).await.result, Ok(()));
        let p = x.posts();
        let at = |v: Value| p.iter().position(|x| *x == v).unwrap_or_else(|| panic!("{v}: {p:?}"));
        assert!(at(ns_b("OpkgTun3", "1.1.1.1", true)) < at(remove_b("OpkgTun3")));
    }

    // Мутация: `down`, сервер имён и маршрут по умолчанию снимаются без признака → красный.
    #[tokio::test]
    async fn tunnels_i6_remove_stopped_sends_only_what_was_set() {
        let x = linked(tun_with(|_| {}), LABEL, "disabled", Some("tun")).await;
        let r = super::remove(&x.w, &x.id).await;
        assert_eq!(r.result, Ok(()));
        assert_eq!(r.sent.updown, None);
        assert_eq!(x.posts(), vec![json!({"parse": "interface OpkgTun3 no ip global"}), remove_b("OpkgTun3")]);
    }

    #[tokio::test]
    async fn tunnels_i6_second_stop_sends_nothing() {
        let x = raised().await;
        assert_eq!(super::stop(&x.w, &x.id).await.result, Ok(()));
        let (posts, lines) = (x.posts().len(), x.lines().len());
        let r = super::stop(&x.w, &x.id).await;
        assert_eq!((r.result, r.sent), (Ok(()), Sent::default()));
        assert_eq!((x.posts().len(), x.lines().len()), (posts, lines));
    }

    #[tokio::test]
    async fn tunnels_stop_keeps_record() {
        let x = raised().await;
        assert_eq!(super::stop(&x.w, &x.id).await.result, Ok(()));
        assert!(!x.posts().contains(&remove_b("OpkgTun3")), "{:?}", x.posts());
        assert!(x.t().link().is_some());
        assert_eq!(x.kind("opkgtun3"), DevKind::Tun);
    }

    fn saves(x: &Fx) -> Vec<Instant> {
        x.f.requests().into_iter().filter(|r| r.body == json!({"system":{"configuration":{"save":{}}}})).map(|r| r.at).collect()
    }

    // Мутация: удержание после шагов `stop` / без удержания → сохранение во время сноса, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b9_remove_holds_save_until_done() {
        let x = raised().await;
        let delay = SAVE_MAX_WAIT + Duration::from_secs(5);
        x.f.rule(&s(remove_b("OpkgTun3")), Reply::Delay(delay, Box::new(Reply::Ok)));
        // Шаги `stop` длиннее окна сохранения: заказ от `up:false` созрел бы посреди них.
        let slow = SAVE_WINDOW + Duration::from_secs(1);
        x.f.rule(&s(ns_b("OpkgTun3", "1.1.1.1", true)), Reply::Delay(slow, Box::new(Reply::Ok)));
        assert_eq!(super::remove(&x.w, &x.id).await.result, Ok(()));
        let sent = x.f.requests().into_iter().find(|r| r.body == remove_b("OpkgTun3")).unwrap().at;
        tokio::time::sleep(Duration::from_secs(60)).await;
        let s = saves(&x);
        assert!(!s.is_empty());
        assert!(s.iter().all(|at| *at >= sent + delay + SAVE_AFTER_REMOVAL), "{s:?} {sent:?}");
    }

    // Мутация: удержание до проверки записи → сохранение ждёт паузу сноса, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b9_foreign_refusal_takes_no_hold() {
        let x = linked(tun_with(|_| {}), "Home VPN", "running", None).await;
        let t0 = Instant::now();
        x.w.ndms.saver().request();
        assert_eq!(super::remove(&x.w, &x.id).await.result, Err(Reason::Foreign("OpkgTun3".into())));
        tokio::time::sleep(Duration::from_secs(60)).await;
        let s = saves(&x);
        assert_eq!(s.len(), 1, "{s:?}");
        assert!(s[0] - t0 <= SAVE_WINDOW, "{:?}", s[0] - t0);
    }

    #[tokio::test]
    async fn tunnels_b9_leftover_device_absent_is_ok() {
        let x = linked(tun_with(|_| {}), LABEL, "disabled", Some("tun")).await;
        x.rec.rule("link del", Run::FailWith("Cannot find device \"opkgtun3\""));
        assert_eq!(super::remove(&x.w, &x.id).await.result, Ok(()));
        assert!(x.t().link().is_none());
    }

    /// На первом `link del` запускает параллельный `confirm` (карта грязная) и уступает
    /// рантайм: без барьера список прошёл бы посреди подмены.
    struct ListDuringDel {
        tape: Arc<Tape>,
        ifaces: crate::ndms::ifaces::Ifaces,
        task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    }

    impl Runner for ListDuringDel {
        fn run<'a>(&'a self, cmd: &'a Cmd) -> Pin<Box<dyn Future<Output = Result<Output, ExecError>> + Send + 'a>> {
            Box::pin(async move {
                let r = self.tape.run(cmd).await;
                let first = cmd.line().contains("link del") && self.task.lock().unwrap().is_none();
                if first {
                    let i = self.ifaces.clone();
                    i.mark_dirty();
                    *self.task.lock().unwrap() = Some(tokio::spawn(async move {
                        i.confirm("OpkgTun3").await.unwrap();
                    }));
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                r
            })
        }
    }

    // Мутация: подмена без `hold_lists` → GET списка между `link del` и `tuntap add`, красный.
    #[tokio::test]
    async fn tunnels_b9_swap_under_list_hold() {
        let mut x = raised().await;
        let run = Arc::new(ListDuringDel { tape: x.tape.clone(), ifaces: x.w.ndms.ifaces().clone(), task: Mutex::default() });
        x.w.run = run.clone();
        let done = x.f.requests().len();
        assert_eq!(super::remove(&x.w, &x.id).await.result, Ok(()));
        let h = run.task.lock().unwrap().take().unwrap();
        h.await.unwrap();
        let log = x.tape.log.lock().unwrap().clone();
        let at = |l: &str| log.iter().find(|(_, c)| *c == ip(l)).unwrap().0;
        let (del, add) = (at("link del dev opkgtun3"), at("tuntap add dev opkgtun3 mode tun"));
        let gets: Vec<Instant> = x.f.requests()[done..].iter().filter(|r| r.method == "GET").map(|r| r.at).collect();
        assert!(gets.iter().all(|g| *g < del || *g > add), "{gets:?} {del:?} {add:?}");
        assert!(gets.iter().any(|g| *g > add), "{gets:?}");
    }

    #[tokio::test]
    async fn tunnels_retarget_sets_endpoint_and_moves_route() {
        let x = raised().await;
        x.rec.rule("route get", Run::Ok("203.0.113.9 via 10.1.1.1 dev eth3 src 10.1.1.2"));
        let ep: SocketAddr = "203.0.113.9:51820".parse().unwrap();
        let r = super::retarget(&x.w, &x.id, ep, Some(WAN), None).await;
        assert_eq!(r.result, Ok(()));
        assert_eq!(
            x.lines(),
            vec![
                awg(&format!("set opkgtun3 peer {KEY} endpoint 203.0.113.9:51820")),
                ip("route del 192.0.2.1/32 dev eth3 proto boot"),
                ip("route get 203.0.113.9 oif eth3"),
                ip("route replace 203.0.113.9/32 via 10.1.1.1 dev eth3"),
            ]
        );
        assert_eq!(x.t().endpoint_route(), Some(&route("203.0.113.9")));
        assert!(x.posts().is_empty());
    }

    // Мутация: пересоздание без перевода `link` в `creating` до POST → второй старт `Foreign`.
    #[tokio::test]
    async fn tunnels_r22_recreate_transport_resumes_by_creating() {
        let f = FakeNdms::start(KN1810).await;
        f.rule(&s(create_b("OpkgTun3")), Reply::Transport);
        f.rule("\"name\":\"OpkgTun3\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"opkgtun3"}}}"#));
        let x = fx(f).await;
        x.gw();
        x.seed(tun_with(|_| {}), Some(("OpkgTun3", "opkgtun3"))).await;
        let r = x.start(StartMode::Cold).await;
        assert!(matches!(r.result, Err(Reason::Ndms(_))), "{:?}", r.result);
        let t = x.t();
        assert_eq!((t.link(), t.creating()), (None, Some("OpkgTun3")));
        // POST дошёл: NDMS создал запись (без описания) и устройство.
        x.f.set_iface("OpkgTun3", json!({"description": ""}));
        x.dev("opkgtun3", "tun");
        x.f.clear();
        let r = x.start(StartMode::Cold).await;
        assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
        assert!(!x.posts().contains(&create_b("OpkgTun3")), "{:?}", x.posts());
        assert!(x.posts().contains(&describe_b("OpkgTun3")), "{:?}", x.posts());
        assert_eq!(x.t().link().map(|l| l.ndms().to_owned()), Some("OpkgTun3".into()));
    }

    // Мутация: `link` до метки → падение между ними, второй старт `Foreign`.
    #[tokio::test]
    async fn tunnels_r22_crash_before_describe_resumes_by_creating() {
        let f = FakeNdms::start(KN1810).await;
        f.rule(&s(create_b("OpkgTun0")), Reply::Created("OpkgTun0"));
        // Метка не дошла: ответ не приходит, запись без описания.
        f.rule("\"description\"", Reply::Delay(Duration::from_millis(500), Box::new(Reply::Status("lost"))));
        let x = fx(f).await;
        x.gw();
        x.seed(tun_with(|_| {}), None).await;
        let crashed = tokio::select! {
            r = x.start(StartMode::Cold) => Some(r.result),
            () = async {
                x.ndms_creates("OpkgTun0", "opkgtun0").await;
                until(|| x.f.posts().iter().any(|p| p.to_string().contains("\"description\""))).await;
            } => None,
        };
        assert!(crashed.is_none(), "{crashed:?}");
        x.f.clear_rules();
        x.f.clear();
        assert!(matches!(x.start(StartMode::Cold).await.result, Ok(Started::Up(Some(_)))));
        assert!(!x.posts().contains(&create_b("OpkgTun0")), "{:?}", x.posts());
        let t = x.t();
        assert_eq!((t.link().map(|l| l.ndms().to_owned()), t.creating()), (Some("OpkgTun0".into()), None));
    }

    // Мутация: снос без `creating` / снос чужой записи → красный.
    #[tokio::test]
    async fn tunnels_r22_remove_with_creating_only() {
        async fn with_creating(desc: Option<&str>) -> Fx {
            let f = FakeNdms::start(KN1810).await;
            if let Some(d) = desc {
                f.set_iface("OpkgTun3", json!({"description": d}));
            }
            let x = fx(f).await;
            x.seed(tun_with(|_| {}), None).await;
            x.owned(|d, id| record::set_creating(d, id, Some("OpkgTun3".into()))).await;
            x
        }
        // Записи нет — забыть.
        let x = with_creating(None).await;
        assert_eq!(super::remove(&x.w, &x.id).await.result, Ok(()));
        assert!(x.posts().is_empty());
        assert_eq!(x.t().creating(), None);
        // Своя (пустое описание) — снести.
        let x = with_creating(Some("")).await;
        assert_eq!(super::remove(&x.w, &x.id).await.result, Ok(()));
        assert_eq!(x.posts(), vec![remove_b("OpkgTun3")]);
        assert_eq!(x.t().creating(), None);
        // Чужая — ни одной команды, забыть.
        let x = with_creating(Some("Home VPN")).await;
        assert_eq!(super::remove(&x.w, &x.id).await.result, Ok(()));
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        assert_eq!(x.t().creating(), None);
        // Финальное ревью I5: без метки, но поднята и с адресом — настроена не нами; как
        // чужая. Мутация: проверка «пустая» только по описанию → снос, красный.
        let x = with_creating(Some("")).await;
        x.f.set_iface("OpkgTun3", json!({"address": "10.8.0.2", "conf-layer": "running", "state": "up"}));
        assert_eq!(super::remove(&x.w, &x.id).await.result, Ok(()));
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        assert_eq!(x.t().creating(), None);
    }

    // Мутация: номер выбран вне мутатора по снимку → оба `OpkgTun0`, красный. С замком
    // создания (В3) выбор номера и так идёт по одному: правило I4 (мутатор) — эшелон защиты,
    // мутация под замком тест не краснит.
    #[tokio::test]
    async fn tunnels_i4_two_starts_get_different_numbers() {
        let f = FakeNdms::start(KN1810).await;
        for n in ["OpkgTun0", "OpkgTun1"] {
            f.rule(&s(create_b(n)), Reply::Delay(Duration::from_millis(100), Box::new(Reply::Created(n))));
        }
        let x = fx(f).await;
        x.gw();
        x.seed(tun_with(|_| {}), None).await;
        let other: TunnelId = "t-bbbbbb".parse().unwrap();
        let o = other.clone();
        x.w.store
            .update(move |d| {
                record::create(d, o.clone(), sample("two"), None, 1)?;
                record::set_enabled(d, &o, true)
            })
            .await
            .unwrap();
        // Оба старта ждут один и тот же список: выбор номера идёт подряд, по одной карте.
        let hold = x.w.ndms.hold_lists().await;
        // Создания идут по одному (замок создания, В3): хук — на каждое по мере POST.
        let hooks = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            drop(hold);
            let created = || -> Vec<String> {
                x.f.posts()
                    .iter()
                    .filter_map(|p| p["interface"].as_object().filter(|o| o.values().all(|v| *v == json!({}))).and_then(|o| o.keys().next().cloned()))
                    .collect()
            };
            for i in 0..2 {
                until(|| created().len() > i).await;
                let n = created()[i].clone();
                x.ndms_creates(&n, &n.to_lowercase()).await;
            }
            created()
        };
        let (a, b, created) = tokio::join!(
            super::start(&x.w, &x.id, Some(WAN), None, None, StartMode::Cold),
            super::start(&x.w, &other, Some(WAN), None, None, StartMode::Cold),
            hooks
        );
        assert_eq!(created.len(), 2, "{created:?}");
        assert_ne!(created[0], created[1]);
        assert!(a.result.is_ok() && b.result.is_ok(), "{:?} {:?}", a.result, b.result);
    }

    #[test]
    fn tunnels_m1_shape_counts_as_maybe_applied() {
        use crate::ndms::transport::RciError;
        assert!(may_apply::<()>(&Err(WriteError::Shape { msg: "x".into() })));
        assert!(may_apply::<()>(&Err(WriteError::Transport(RciError::Lost { op: "post".into() }))));
        assert!(may_apply::<()>(&Ok(())));
        assert!(!may_apply::<()>(&Err(WriteError::Status { failures: vec![], response: json!({}) })));
    }

    // Мутация: `no ip global` в откате без признака шага 4 → красный.
    #[tokio::test]
    async fn tunnels_m2_rollback_before_batch_sends_no_ip_global_removal() {
        let f = FakeNdms::start(KN1810).await;
        f.rule(&s(create_b("OpkgTun0")), Reply::Created("OpkgTun0"));
        let x = fx(f).await;
        x.rec.rule("link add", Run::Fail);
        x.seed(tun_with(|_| {}), None).await;
        let (r, ()) = tokio::join!(x.start(StartMode::Cold), x.ndms_creates("OpkgTun0", "opkgtun0"));
        assert!(matches!(r.result, Err(Reason::Kernel(_))), "{:?}", r.result);
        let posts = x.posts();
        assert!(posts.contains(&remove_b("OpkgTun0")), "{posts:?}");
        assert!(posts.iter().all(|p| !p.to_string().contains("no ip global")), "{posts:?}");
    }

    // Мутация: проверка пути на шаге 10 вместо 1 → команды до отказа, красный.
    #[tokio::test]
    async fn tunnels_m3_no_wan_no_parent_refused_without_commands() {
        let x = linked(tun_with(|_| {}), LABEL, "disabled", None).await;
        let r = super::start(&x.w, &x.id, None, None, None, StartMode::Cold).await;
        assert_eq!((r.result, r.sent), (Err(Reason::WanDown), Sent::default()));
        let ep: SocketAddr = "203.0.113.9:51820".parse().unwrap();
        let r = super::retarget(&x.w, &x.id, ep, None, None).await;
        assert_eq!((r.result, r.sent), (Err(Reason::WanDown), Sent::default()));
        assert!(x.posts().is_empty() && x.lines().is_empty());
    }

    // --- P4a, задача 6: замок «создание в полёте» и номер без пула (В3).

    use crate::grant::granted;
    use crate::ndms::facade::GuestError;
    use awgm_proto::ndms::IfaceClass;

    /// `taken` модуля — по снимку хранилища в момент вызова (так его считает core.sock).
    fn taken_now(x: &Fx) -> impl Fn(&str) -> bool + Sync + use<> {
        let snap = x.w.store.get();
        move |id: &str| snap.tunnels.iter().any(|(_, t)| t.link().is_some_and(|l| l.ndms() == id) || t.creating() == Some(id))
    }

    async fn guest_opkgtun(x: &Fx) -> Result<Created, GuestError> {
        let taken = taken_now(x);
        x.w.ndms.create_guest(&granted(), &"hello".parse().unwrap(), IfaceClass::OpkgTun, &"srv-1".parse().unwrap(), "", &taken).await
    }

    /// Голые POST создания по порядку.
    fn created(x: &Fx) -> Vec<(String, Instant)> {
        x.f.requests()
            .into_iter()
            .filter_map(|r| {
                let o = r.body["interface"].as_object()?;
                o.values().all(|v| *v == json!({})).then(|| (o.keys().next().cloned().unwrap_or_default(), r.at))
            })
            .collect()
    }

    /// Хук на каждое из `n` созданий по мере POST.
    async fn hook_creates(x: &Fx, n: usize) {
        for i in 0..n {
            until(|| created(x).len() > i).await;
            let id = created(x)[i].0.clone();
            x.ndms_creates(&id, &id.to_lowercase()).await;
        }
    }

    // Review Focus 5. Мутация: замок в туннеле после мутатора выбора номера → модуль берёт
    // замок в окне список→мутатор туннеля, оба `OpkgTun0`, красный.
    #[tokio::test]
    async fn flight_tunnel_then_guest_get_different_ids() {
        const DELAY: Duration = Duration::from_millis(200);
        let f = FakeNdms::start(KN1810).await;
        f.rule(&s(create_b("OpkgTun0")), Reply::Delay(DELAY, Box::new(Reply::Created("OpkgTun0"))));
        f.rule(&s(create_b("OpkgTun1")), Reply::Created("OpkgTun1"));
        f.list_delay(DELAY);
        let x = fx(f).await;
        x.gw();
        x.seed(tun_with(|_| {}), None).await;
        let guest = async {
            // Список туннеля у фейка: туннель уже под замком.
            until(|| x.f.gets("/rci/show/interface") >= 1).await;
            guest_opkgtun(&x).await
        };
        let (r, g, ()) = tokio::join!(x.start(StartMode::Cold), guest, hook_creates(&x, 2));
        assert!(matches!(r.result, Ok(Started::Up(Some(_)))), "{:?}", r.result);
        assert_eq!(x.t().link().unwrap().ndms(), "OpkgTun0");
        assert_eq!(g.unwrap().id(), "OpkgTun1");
        let c = created(&x);
        assert_eq!(c.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["OpkgTun0", "OpkgTun1"]);
        assert!(c[1].1 >= c[0].1 + DELAY, "POST модуля до ответа на POST туннеля");
    }

    // Review Focus 5. Мутация: замок в `create_free` после `confirm_all` → список туннеля в
    // полёте модуля, оба `OpkgTun0`, красный.
    #[tokio::test]
    async fn flight_guest_then_tunnel_get_different_ids() {
        const DELAY: Duration = Duration::from_millis(200);
        let f = FakeNdms::start(KN1810).await;
        f.rule(&s(create_b("OpkgTun0")), Reply::Delay(DELAY, Box::new(Reply::Created("OpkgTun0"))));
        f.rule(&s(create_b("OpkgTun1")), Reply::Created("OpkgTun1"));
        f.list_delay(DELAY);
        let x = fx(f).await;
        x.gw();
        x.seed(tun_with(|_| {}), None).await;
        let tunnel = async {
            // Список модуля у фейка: модуль уже под замком.
            until(|| x.f.gets("/rci/show/interface") >= 1).await;
            x.start(StartMode::Cold).await
        };
        let (g, r, ()) = tokio::join!(guest_opkgtun(&x), tunnel, hook_creates(&x, 2));
        assert_eq!(g.unwrap().id(), "OpkgTun0");
        assert!(matches!(r.result, Ok(Started::Up(Some(_)))), "{:?}", r.result);
        assert_eq!(x.t().link().unwrap().ndms(), "OpkgTun1");
        let guest_post = created(&x)[0].1;
        let lists: Vec<Instant> = x.f.requests().into_iter().filter(|r| r.method == "GET").map(|r| r.at).collect();
        assert_eq!(lists.len(), 2, "список модуля и список туннеля");
        assert!(lists[1] >= guest_post + DELAY, "список туннеля до ответа на POST модуля");
    }

    // В3: номера модулей в `core.json` не пишутся. Мутация: `set_creating` номера модуля в
    // хранилище → байты изменились, красный.
    #[tokio::test]
    async fn flight_core_json_has_no_guest_numbers() {
        let f = FakeNdms::start(KN1810).await;
        f.rule(&s(create_b("OpkgTun0")), Reply::Created("OpkgTun0"));
        let x = fx(f).await;
        x.seed(tun_with(|_| {}), None).await;
        let before = std::fs::read(x.d.join("core.json")).unwrap();
        let (g, ()) = tokio::join!(guest_opkgtun(&x), hook_creates(&x, 1));
        assert_eq!(g.unwrap().id(), "OpkgTun0");
        assert_eq!(std::fs::read(x.d.join("core.json")).unwrap(), before);
    }

    // В3: `index N is too large` — причина «нет свободного номера», следующий не пробуется.
    // Мутация: перебор следующего номера → два POST создания, красный.
    #[tokio::test]
    async fn tunnels_index_too_large_is_no_free_number() {
        let f = FakeNdms::start(KN1810).await;
        f.rule(&s(create_b("OpkgTun0")), Reply::Status("index 0 is too large"));
        let x = fx(f).await;
        x.gw();
        x.seed(tun_with(|_| {}), None).await;
        let r = x.start(StartMode::Cold).await;
        assert_eq!(r.result, Err(Reason::Rejected("нет свободного номера".into())));
        assert_eq!(created(&x).len(), 1);
        assert_eq!(x.t().creating(), None);
    }

    // pingcheck B11. Мутация: без проверки вида устройства → `awg set` чужому или пропавшему, красный.
    #[tokio::test]
    async fn pingcheck_renew_port_only_for_own_device() {
        let x = linked(tun_with(|_| {}), LABEL, "running", Some("amneziawg")).await;
        let r = renew_port(&x.w, &x.id).await;
        assert_eq!((r.result, x.lines()), (Ok(()), vec![awg("set opkgtun3 listen-port 0")]));
        assert!(r.sent.any && r.sent.updown.is_none());
        for dev in [None, Some("tun")] {
            let x = linked(tun_with(|_| {}), LABEL, "running", dev).await;
            let r = renew_port(&x.w, &x.id).await;
            assert!(matches!(r.result, Err(Reason::Kernel(_))), "{dev:?}: {:?}", r.result);
            assert_eq!((r.sent, x.lines()), (Sent::default(), vec![]), "{dev:?}");
        }
    }
}
