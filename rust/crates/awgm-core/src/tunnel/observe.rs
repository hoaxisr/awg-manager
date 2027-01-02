//! Состояние туннеля — наблюдение в момент запроса (global-constraints: без кэшей): карта
//! NDMS (у nativewg — и слой `link`), устройство ядра, рукопожатие (kernel). Ни одной записи
//! в NDMS.

use std::collections::BTreeMap;
use std::net::SocketAddr;
#[cfg(test)]
use std::time::Duration;

use tokio::time::Instant;

use super::reason::Reason;
use super::record::{Backend, Tunnel, WanRef};
use super::window::CONF_SETTLE;
use super::world::World;
use crate::ndms::ifaces::Iface;
use crate::sys::clock::unix_now;
use crate::sys::netdev::{self, DevKind};
use awgm_net::wgnl::{self, Family};

/// kernel: рукопожатие моложе — `Running`, иначе `Starting`.
pub use awgm_net::wgnl::HANDSHAKE_FRESH;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Stopped,
    Starting,
    Running,
    /// Поднят не нами при намерении «выключен» (Р5).
    External,
    Error(Reason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observed {
    pub state: State,
    pub active_wan: Option<String>,
    pub endpoint: Option<SocketAddr>,
    /// Unix-секунды последнего рукопожатия.
    pub handshake: Option<u64>,
    /// Unix-секунды, с которых есть связь по счёту NDMS; только у поднятого нами.
    pub up_since: Option<u64>,
    pub rx: u64,
    pub tx: u64,
    /// Правка не применена (`stale` записи): видна и после того, как причину снял
    /// следующий удачный шаг.
    pub stale: bool,
    /// nativewg: MTU, который держит роутер, если он не тот, что в записи (B55).
    pub router_mtu: Option<u16>,
}

/// Память задачи, видимая наружу: последняя причина отказа и наблюдаемое шагом.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mem {
    pub reason: Option<Reason>,
    pub active_wan: Option<String>,
    pub endpoint: Option<SocketAddr>,
    /// Наша команда `up`/`down` ушла и не подтверждена — до конца своего окна. Карта до
    /// применения NDMS (~2 с, стенд 5.02.C.2) ещё `running`: это не подъём не нами.
    pub unconfirmed: Option<Instant>,
    /// Когда роутеру в последний раз ушёл MTU записи.
    pub mtu_sent: Option<Instant>,
    /// Задача не простаивает: событие в очереди или шаг идёт (ставит `TaskHandle`, не
    /// задача). Пока так — решает намерение: «Стоп» записан до того, как задача его
    /// разобрала (стенд: GET сразу после 204 показывал `external`).
    pub busy: bool,
    /// Встречный подъём ждёт пробы (`CONF_SETTLE`): `starting`, не `external` (решение
    /// владельца 21.12 (б)).
    pub raising: bool,
}

/// Административное состояние (ревью C1): без слоя `link` и без рукопожатия. kernel —
/// ещё и устройство amneziawg: запись NDMS, поднятая над `tun`, трафик не ведёт.
pub fn admin_up(t: &Tunnel, iface: Option<&Iface>, dev: &DevKind) -> bool {
    let Some(i) = iface else { return false };
    i.conf == "running" && (t.backend() == Backend::NativeWg || *dev == DevKind::Amneziawg)
}

/// Карта — `snapshot(Duration::MAX)`: её ведут хуки, отдельного списка на запрос нет.
#[cfg(test)]
pub async fn observe(w: &World, t: &Tunnel, mem: &Mem) -> Observed {
    let map = w.ndms.ifaces().snapshot(Duration::MAX).await.ok();
    observe_on(w, t, mem, map.as_deref()).await
}

/// Наблюдение по уже снятой карте (`None` — NDMS не ответил): один снимок на запрос
/// списка туннелей, а не на туннель — иначе при зависшем ndm GET ждал бы N × 30 с
/// (финальное ревью I3).
pub async fn observe_on(w: &World, t: &Tunnel, mem: &Mem, map: Option<&BTreeMap<String, Iface>>) -> Observed {
    let (handshake, bytes) = counters(w, t).await;
    let (rx, tx) = bytes.unwrap_or_default();
    let mut up_since = None;
    let state = match (map, &mem.reason) {
        // Р19: вычисляется на каждый запрос, в `mem` не попадает.
        (None, _) => State::Error(Reason::NdmsSilent),
        (Some(_), Some(r)) => State::Error(r.clone()),
        (Some(map), None) => {
            let iface = t.link().and_then(|l| map.get(l.ndms()));
            let dev = t.link().map_or(DevKind::Absent, |l| netdev::kind(&w.sysfs, l.kernel()));
            let running = iface.is_some_and(|i| i.conf == "running");
            let unconfirmed = mem.unconfirmed.is_some_and(|u| Instant::now() < u);
            if t.enabled() && admin_up(t, iface, &dev) && parent_lies(w, t, map) {
                State::Error(Reason::ParentDown)
            } else if t.enabled() && admin_up(t, iface, &dev) {
                up_since = iface.and_then(|i| i.link_since).map(|s| unix_now().saturating_sub(s.elapsed().as_secs()));
                let running = match t.backend() {
                    // В12: слой `link` ведёт хук NDMS (`link running` — после рукопожатия,
                    // `pending` — без него ~186 с); переход сопровождается `tunnel.changed`.
                    Backend::NativeWg => iface.is_some_and(|i| i.link_up),
                    // `link` у OpkgTun `running` сразу на `up` — не годится; рукопожатие
                    // читается в момент запроса. Событие о переходе нет до R005.
                    Backend::Kernel => handshake.is_some_and(fresh),
                };
                if running { State::Running } else { State::Starting }
            } else if (t.enabled() && (mem.busy || unconfirmed)) || (running && mem.raising) {
                // «Старт» записан, шаг ещё идёт (финальное ревью, minor) или `up` ушёл, а хук
                // `conf` не дошёл (стенд 22.12: ~1 с): не `Stopped`.
                State::Starting
            } else if !t.enabled() && running && !mem.busy && !unconfirmed {
                // Устройство не спрашивается (ревью N6): после нашего «Стоп» у kernel оно
                // `tun`, и поднятая не нами запись иначе не была бы видна.
                State::External
            } else {
                State::Stopped
            }
        }
    };
    // Ждущая правка видна и у выключенного: следующее включение начнётся с неё.
    let stale = t.stale() || t.working_peer().is_some();
    // У пира через реле — адрес реле: о сервере говорит только маршрут (B38).
    let (active_wan, endpoint) = match t.relay_port() {
        Some(_) => (t.endpoint_route().and_then(|r| r.wan.clone()), t.relayed_server()),
        None => (active_wan(t, mem), mem.endpoint),
    };
    // Правка в пути или не применена: в роутере и должно быть прежнее.
    let router_mtu = map.filter(|_| !stale && !mem.busy).and_then(|m| other_mtu(t, mem, m));
    Observed { state, active_wan, endpoint, handshake, up_since, rx, tx, stale, router_mtu }
}

/// MTU записи nativewg в роутере по карте (B55). Список, снятый до нашей записи MTU или сразу за ней, показал бы
/// прежний — он не в счёт.
pub(super) fn router_mtu(t: &Tunnel, mem: &Mem, map: &BTreeMap<String, Iface>) -> Option<u16> {
    let i = map.get(t.link().filter(|_| t.backend() == Backend::NativeWg)?.ndms())?;
    i.mtu.filter(|_| mem.mtu_sent.is_none_or(|sent| i.fetched_at >= sent + CONF_SETTLE))
}

/// [`router_mtu`], если он не тот, что в записи.
pub(super) fn other_mtu(t: &Tunnel, mem: &Mem, map: &BTreeMap<String, Iface>) -> Option<u16> {
    router_mtu(t, mem, map).filter(|m| *m != t.interface().mtu)
}

/// Туннель через лежащего родителя (B18). У nativewg памяти задачи об этом нет: пира из устройства сняла прошивка
/// и вернёт сама, вместе с родителем. У kernel причину ставит задача — здесь то же, пока она до хука не дошла.
fn parent_lies(w: &World, t: &Tunnel, map: &BTreeMap<String, Iface>) -> bool {
    let WanRef::Tunnel(p) = t.wan() else { return false };
    let snap = w.store.get();
    let parent = snap.tunnels.get(p).and_then(|p| map.get(p.link()?.ndms()));
    parent.is_none_or(|i| i.conf != "running")
}

pub(super) fn fresh(hs: u64) -> bool {
    unix_now().saturating_sub(hs) < HANDSHAKE_FRESH.as_secs()
}

/// Рукопожатие (последнее по пирам) и счётчики: kernel — устройства, nativewg — сумма по
/// пирам; `None` — не прочитались. Ошибка netlink — рукопожатия нет, состояние от неё не зависит.
pub(super) async fn counters(w: &World, t: &Tunnel) -> (Option<u64>, Option<(u64, u64)>) {
    let Some(l) = t.link() else { return (None, None) };
    let family = match t.backend() {
        Backend::Kernel => Family::Amneziawg,
        Backend::NativeWg => Family::Wireguard,
    };
    let peers = by_peers(w, family, l.kernel()).await;
    let bytes = match t.backend() {
        Backend::Kernel => wgnl::iface_bytes(&w.sysfs, l.kernel()),
        Backend::NativeWg => peers.map(|(_, bytes)| bytes),
    };
    (peers.and_then(|(handshake, _)| handshake), bytes)
}

/// Устройство `dev` по его пирам: последнее рукопожатие и сумма (rx, tx); `None` — не прочиталось.
pub(super) async fn by_peers(w: &World, family: Family, dev: &str) -> Option<(Option<u64>, (u64, u64))> {
    let (wg, dev) = (w.wg.clone(), dev.to_owned());
    let peers = tokio::task::spawn_blocking(move || wg.peers(family, &dev)).await.ok()?.ok()?;
    let handshake = peers.iter().filter_map(|p| p.last_handshake).max();
    Some((handshake, peers.iter().fold((0, 0), |(rx, tx), p| (rx + p.rx, tx + p.tx))))
}

/// Память пуста (рестарт ядра) — kernel: WAN маршрута до endpoint; nativewg: явная привязка.
/// У nativewg с `Auto` привязку прочтёт старт задачи (B54), до него — `None`.
fn active_wan(t: &Tunnel, mem: &Mem) -> Option<String> {
    mem.active_wan.clone().or_else(|| match t.backend() {
        Backend::Kernel => t.endpoint_route().and_then(|r| r.wan.clone()),
        Backend::NativeWg => match t.on_router().as_ref().unwrap_or(t).wan() {
            WanRef::Iface(i) => Some(i.clone()),
            WanRef::Auto | WanRef::Tunnel(_) => None,
        },
    })
}
