//! Сети за клиентом на роутере (B39–B41): allow-ips пира и маршруты «сеть → интерфейс сервера» с меткой клиента.
//! «Было» читается с роутера, а не из записи: остаток прошлого неудачного отката убирает следующая правка.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;
use std::net::Ipv4Addr;

use awgm_proto::core::{Core, CoreError};
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::ndms::answer::{accepted, listed};
use awgm_proto::ndms::{AclSet, IfaceOut, WriteReq};
use awgm_proto::ndms::peer::{peer_allow_no, peer_nets, with_comment};
use awgm_proto::ndms::route::{GONE, route_add, route_no};
use awgm_proto::net::Net;
use serde_json::Value;

use crate::data::{Peer, Server};
use crate::{acl, forms};
use crate::occupied::{static_net, static_routes};
use crate::ops::at;
use crate::ops::discard::{reached, uncertain};
use crate::owned::OwnedIface;

/// Начало метки маршрута; дальше — первые 8 знаков ключа клиента.
const LABEL: &str = "awgm-peer:";

/// Шаг набора доступа.
pub const ACL: &str = "acl";

pub fn label(key: &str) -> String {
    LABEL.chars().chain(key.chars().take(8)).collect()
}

/// Маршрут поставил модуль: клиенту из записи или тому, кого в ней уже нет.
pub fn ours(comment: &str) -> bool {
    comment.starts_with(LABEL)
}

/// Отказ правки; `unsure` — роутер мог разойтись с записью (B5).
pub struct Broken {
    pub fail: Fail,
    pub unsure: bool,
}

impl Broken {
    /// Отказ до первой команды.
    pub fn clean(fail: impl Into<Fail>) -> Broken {
        Broken { fail: fail.into(), unsure: false }
    }
}

/// Клиент, чьё место на роутере правится. `peer` — каким он там стоит: имя из него несёт каждая команда (B18).
/// `list` — свежий список интерфейсов: из него подсети сегментов (B24).
pub struct Client<'a> {
    pub core: &'a Core,
    pub own: &'a OwnedIface,
    pub server: &'a Server,
    pub peer: &'a Peer,
    pub list: &'a [IfaceOut],
    /// Прошлая правка сервера прошла частично: набор доступа на роутере мог разойтись с записью.
    pub doubt: bool,
}

/// Маршруты через интерфейс с комментариями.
pub type Routes = BTreeMap<Net, String>;

/// Что стоит у клиента на роутере.
#[derive(Clone)]
pub struct Stood {
    /// IPv4-сети пира, кроме `0.0.0.0/0`: адрес клиента и сети за ним. Прочего модуль не ставит и не трогает.
    allow: BTreeSet<Net>,
    /// Все маршруты через интерфейс с комментариями; `None` — правка маршрутов не касается.
    routes: Option<Routes>,
    /// Набор доступа: сравнивает его со стоящим ядро, поэтому «было» — по записи. `None` — неизвестно или
    /// правка его не касается.
    acl: Option<AclSet>,
}

/// Одна запись на роутер.
enum Step {
    Cmds { name: &'static str, cmds: Vec<Value>, tolerate: &'static [&'static str] },
    Acl(AclSet),
}

impl Step {
    fn name(&self) -> &'static str {
        match self {
            Step::Cmds { name, .. } => name,
            Step::Acl(_) => ACL,
        }
    }

    async fn send(self, core: &Core, own: &OwnedIface) -> Result<(), CoreError> {
        match self {
            Step::Cmds { cmds, tolerate, .. } => {
                let tolerate = tolerate.iter().map(|t| (*t).to_owned()).collect();
                core.ndms_write(&WriteReq { cmds, tolerate }).await.map(drop)
            }
            Step::Acl(set) => core.set_acl(own.id(), &set).await.map(drop),
        }
    }
}

impl Client<'_> {
    /// Привести клиента к адресу `address` и сетям `nets` (`None` — сети не правятся). `Some` — роутер менялся:
    /// этим отменяет [`Client::back`]. Отказ шага откатывает сделанное (B40). Пира нет — отказ до первой записи:
    /// любая команда о нём его создала бы.
    pub async fn bring(&self, address: Ipv4Addr, nets: Option<&[Net]>) -> Result<Option<Stood>, Broken> {
        let mut before = self.stood(nets.is_some()).await.map_err(Broken::clean)?;
        let mut after = self.wanted(&before, address, nets);
        let recorded = self.access(None).ok().flatten();
        if nets.is_some() {
            after.acl = self.access(nets).map_err(Broken::clean)?;
            before.acl = recorded.clone().filter(|_| !self.doubt);
        }
        let steps = self.steps(&before, &after);
        // Набор возвращается, только если до него дошло.
        before.acl = None;
        let mut sent = false;
        for step in steps {
            let name = step.name();
            let done = step.send(self.core, self.own).await;
            let went = done.as_ref().err().is_none_or(reached);
            sent |= went;
            if went && name == ACL {
                before.acl.clone_from(&recorded);
            }
            if let Err(e) = done {
                // Ответа нет — команда может примениться и после отката.
                let broken = Broken { unsure: uncertain(&e), fail: at(name, e) };
                return Err(if sent { self.back(&before, broken).await } else { broken });
            }
        }
        Ok(sent.then_some(before))
    }

    /// Вернуть стоявшее: что снимать, решает новое чтение, а не догадка о том, что успело примениться.
    pub async fn back(&self, before: &Stood, mut broken: Broken) -> Broken {
        let returned = async {
            let now = self.stood(before.routes.is_some()).await?;
            for step in self.steps(&now, before).into_iter().rev() {
                let name = step.name();
                step.send(self.core, self.own).await.map_err(|e| at(name, e))?;
            }
            Ok::<_, Fail>(())
        };
        if let Err(e) = returned.await {
            broken.fail.1.message += &format!(". Вернуть прежнее на роутере не удалось: {}", e.1.message);
            broken.unsure = true;
        }
        broken
    }

    async fn stood(&self, routes: bool) -> Result<Stood, Fail> {
        let peer = peer_on(self.core, self.own, &self.peer.public_key).await?;
        let peer = peer.ok_or_else(|| Fail::module(409, "awgserver.peer_not_on_router", "клиента на роутере нет: удалите его и добавьте заново"))?;
        let allow = allow_ips(&peer)?;
        let routes = if routes { Some(routes_via(self.core, self.own).await?) } else { None };
        Ok(Stood { allow, routes, acl: None })
    }

    /// Набор доступа сервера (B24, B46), у клиента которого за спиной `nets`; `None` в `nets` — как в записи. Ни
    /// сегментов, ни доступа к клиентам — набора нет.
    fn access(&self, nets: Option<&[Net]>) -> Result<Option<AclSet>, Fail> {
        if !acl::asked(self.server) {
            return Ok(None);
        }
        let mut server = self.server.clone();
        if let Some(nets) = nets {
            server.peers.retain(|p| p.id != self.peer.id);
            server.peers.push(Peer { remote_subnets: nets.iter().map(Net::to_string).collect(), ..self.peer.clone() });
        }
        acl::permits(&server, self.list).map(Some)
    }

    fn wanted(&self, before: &Stood, address: Ipv4Addr, nets: Option<&[Net]>) -> Stood {
        let mut after = before.clone();
        let host = |a: Ipv4Addr| Net::host(a.into());
        if let Some(nets) = nets {
            after.allow = allowed(address, nets);
        } else if address != self.peer.address {
            after.allow.remove(&host(self.peer.address));
            after.allow.insert(host(address));
        }
        if let (Some(routes), Some(nets)) = (&mut after.routes, nets) {
            // Маршрут с меткой, которой нет ни у одного клиента записи, больше снять некому.
            let others: Vec<_> = self.server.peers.iter().filter(|p| p.id != self.peer.id).map(|p| label(&p.public_key)).collect();
            routes.retain(|_, comment| !ours(comment) || others.contains(comment));
            routes.extend(nets.iter().map(|n| (*n, label(&self.peer.public_key))));
        }
        after
    }

    /// Разница в порядке B39: allow-ips → маршруты → набор доступа; в каждом сначала новое. Чужой маршрут (без метки модуля) не
    /// снимается и не переписывается: повтор заменил бы его комментарий.
    fn steps(&self, from: &Stood, to: &Stood) -> Vec<Step> {
        let allow = readdress(self.own, self.peer, &from.allow, &to.allow);
        let (set, unset) = match (&from.routes, &to.routes) {
            (Some(from), Some(to)) => reroute(self.own, from, to),
            _ => Default::default(),
        };
        let mut all = vec![
            Step::Cmds { name: "allow-ips", cmds: allow, tolerate: &[] },
            Step::Cmds { name: "routes", cmds: set, tolerate: &[] },
            routes_no(self.own, &unset),
        ];
        all.retain(|s| !matches!(s, Step::Cmds { cmds, .. } if cmds.is_empty()));
        all.extend(to.acl.clone().filter(|set| from.acl.as_ref() != Some(set)).map(Step::Acl));
        all
    }
}

/// Что стоит у пира в `allow-ips`, кроме IPv6 и `0.0.0.0/0` ([`Stood::allow`]).
pub fn allow_ips(peer: &Value) -> Result<BTreeSet<Net>, Fail> {
    let mut allow = nets_on(peer)?;
    allow.retain(|n| n.address.is_ipv4() && n.prefix > 0);
    Ok(allow)
}

/// Всё, что стоит у пира в `allow-ips`.
pub fn nets_on(peer: &Value) -> Result<BTreeSet<Net>, Fail> {
    let mut allow = BTreeSet::new();
    let nets = if peer["allow-ips"].is_null() { &[] } else { listed(&peer["allow-ips"]).map_err(unread)? };
    for net in nets {
        let (address, mask) = (net["address"].as_str().unwrap_or_default(), net["mask"].as_str().unwrap_or_default());
        // Маска — точками, у IPv6 — длиной префикса.
        let net = Net::with_mask(address, mask).or_else(|| Net::parse(&format!("{address}/{mask}")));
        allow.insert(net.ok_or_else(unreadable)?);
    }
    Ok(allow)
}

/// `allow-ips` клиента (B42): его адрес и сети за ним.
pub fn allowed(address: Ipv4Addr, nets: &[Net]) -> BTreeSet<Net> {
    nets.iter().copied().chain([Net::host(address.into())]).collect()
}

/// Разница `allow-ips`: сначала новое.
pub fn readdress(own: &OwnedIface, peer: &Peer, from: &BTreeSet<Net>, to: &BTreeSet<Net>) -> Vec<Value> {
    let key = &peer.public_key;
    let new: Vec<_> = to.difference(from).map(|n| forms::pair(*n)).collect();
    let new = (!new.is_empty()).then(|| peer_nets(key, &new, None));
    let gone = from.difference(to).map(|n| peer_allow_no(key, &forms::pair(*n)));
    new.into_iter().chain(gone).map(|p| forms::peer(own, with_comment(p, Some(&peer.name)))).collect()
}

/// Разница маршрутов: что поставить и что снять. Чужих нет ни там, ни там.
pub fn reroute(own: &OwnedIface, from: &Routes, to: &Routes) -> (Vec<Value>, Vec<Net>) {
    let free = |net: &Net, comment: &String| from.get(net).is_none_or(|stands| stands != comment && ours(stands));
    let set = to.iter().filter(|(n, c)| ours(c) && free(n, c)).map(|(n, c)| route_add(own.id(), *n, c, false));
    let unset = from.iter().filter(|(n, c)| ours(c) && !to.contains_key(n)).map(|(n, _)| *n);
    (set.collect(), unset.collect())
}

fn unreadable() -> Fail {
    unread("незнакомая форма")
}

fn unread(why: impl Display) -> Fail {
    at("read", Fail::common(Code::Unavailable, format!("настройки интерфейса роутера не прочитаны: {why}")))
}

/// Настройки своего интерфейса. Отказ внутри ответа — не прочитаны, а не «ничего не настроено».
pub async fn settings_of(core: &Core, own: &OwnedIface) -> Result<Value, Fail> {
    let settings = core.ndms_rci(&format!("show/rc/interface/{}", own.id())).await.map_err(|e| at("read", e))?;
    accepted(&settings).map_err(unread)?;
    Ok(settings)
}

/// Пиры в настройках интерфейса. Незнакомая форма — отказ, а не «пиров нет».
pub fn peers_in(settings: &Value) -> Result<&[Value], Fail> {
    let settings = settings.as_object().ok_or_else(unreadable)?;
    let Some(peers) = settings.get("wireguard").and_then(|w| w.get("peer")).filter(|p| !p.is_null()) else { return Ok(&[]) };
    let peers = peers.as_array().filter(|list| list.iter().all(|p| p["key"].is_string()));
    peers.map(Vec::as_slice).ok_or_else(unreadable)
}

pub async fn peer_on(core: &Core, own: &OwnedIface, key: &str) -> Result<Option<Value>, Fail> {
    let settings = settings_of(core, own).await?;
    Ok(peers_in(&settings)?.iter().find(|p| p["key"] == key).cloned())
}

/// Статические маршруты через интерфейс.
pub async fn routes_via(core: &Core, own: &OwnedIface) -> Result<Routes, Fail> {
    let routes = core.ndms_rci("ip/route").await.map_err(|e| at("read", e))?;
    let mut all = BTreeMap::new();
    for route in static_routes(&routes).map_err(|e| at("read", e))?.filter(|r| r["interface"] == own.id()) {
        let net = static_net(route).map_err(|e| at("read", e))?;
        all.insert(net, route["comment"].as_str().unwrap_or_default().to_owned());
    }
    Ok(all)
}

fn routes_no(own: &OwnedIface, nets: &[Net]) -> Step {
    Step::Cmds { name: "routes", cmds: nets.iter().map(|n| route_no(own.id(), *n)).collect(), tolerate: GONE }
}

/// Снять маршруты через интерфейс, чьи метки назвал `whose` (B41): ищутся на роутере, а не по записи. `false` —
/// снимать было нечего.
pub async fn unroute(core: &Core, own: &OwnedIface, whose: impl Fn(&str) -> bool) -> Result<bool, Broken> {
    let routes = routes_via(core, own).await.map_err(Broken::clean)?;
    let nets: Vec<_> = routes.iter().filter(|(_, comment)| whose(comment)).map(|(net, _)| *net).collect();
    if nets.is_empty() {
        return Ok(false);
    }
    let sent = routes_no(own, &nets).send(core, own).await;
    sent.map(|()| true).map_err(|e| Broken { unsure: reached(&e), fail: at("routes", e) })
}

#[cfg(test)]
mod tests;
