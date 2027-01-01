//! «Применить заново» и «Восстановить» (B26): привести роутер к записи. Интерфейса нет — создать с ключом и
//! клиентами из записи, есть — дослать разницу по свежему чтению. Поставленное человеком не снимается (кроме сетей
//! нашего клиента), но называется; чего на роутер не поставить — тоже.

use awgm_proto::clock::unix_now;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::log;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::peer::{peer_connect, peer_no, peer_off, with_comment};
use awgm_proto::ndms::route::{GONE, route_no};
use awgm_proto::ndms::{CreateIface, Egress, IfaceClass, IfaceOut};
use awgm_proto::net::Net;
use awgm_proto::tunnel::TunnelLink;
use serde::Serialize;
use serde_json::{Value, json};

use crate::data::{Data, Nat, Owned, Peer, Server, Tried};
use crate::forms::{self, Stands};
use crate::occupied::{Editing, iface_name, occupied};
use crate::ops::create::{MAYBE_LEFT, asc_applied};
use crate::ops::discard::{discard, uncertain};
use crate::ops::peernets::{ACL, Routes, allow_ips, allowed, label, ours, peers_in, readdress, reroute, routes_via, settings_of};
use crate::ops::{St, Trail, at, without_secrets};
use crate::owned::{OwnedIface, entry, is_builtin, of_server};
use crate::subnet::free_of;
use crate::{acl, check, live, nat, peernets, policy};

/// Что вышло не так, как в записи; отказом это не считается.
#[derive(Default, Serialize)]
pub struct Applied {
    /// Из записи, но на роутер не поставлено; сеть клиента, которой нет в записи, — снята.
    dropped: Vec<Note>,
    /// Стоит на интерфейсе сервера сверх записи: поставил человек, не тронуто.
    left: Vec<Note>,
}

#[derive(Serialize)]
struct Note {
    what: &'static str,
    name: String,
    /// Чья сеть.
    #[serde(skip_serializing_if = "Option::is_none")]
    peer: Option<String>,
    message: String,
}

fn note(what: &'static str, name: &str, message: impl Into<String>) -> Note {
    Note { what, name: name.to_owned(), peer: None, message: message.into() }
}

pub async fn apply(st: St, id: OwnId) -> Result<Applied, Fail> {
    let (core, data) = (&st.core, st.store.get());
    data.server(&id)?;
    let list = core.ndms_interfaces(true).await?;
    let mut said = Applied::default();
    let stands = standing(&list, &data, &id)?;
    // Номер из записи мог занять чужой: своим он не считается.
    let mut now = Data::clone(&data);
    match &stands {
        Some((_, link)) => own_link(&mut now, &id, link.clone()),
        None => drop(now.owned.remove(&id)),
    }
    // Прошлое «Восстановить» остановилось, не сумев убрать созданное: доводится до конца.
    let made = stands.is_none() || st.marks().get(&id).is_some_and(|tried| tried.made);
    settle(&st, &list, &mut now, &id, made, &mut said).await?;
    let server = now.server(&id)?;

    // Пиры и интерфейс могут обнулить счётчики: увиденное запоминается до первой команды (B30).
    live::read(&st, &id, unix_now(), None).await;
    let (own, link, created) = match stands {
        Some((own, link)) => (own, link, false),
        None => create(&st, server).await?,
    };
    let mut trail = Trail::default();
    let mut job = Job { st: &st, own: &own, list: &list, server, made, said, trail: &mut trail };
    let done = async {
        begin(&st, &now, &id, &link, created).await?;
        let placed = now.owned.get(&id).map(|o| o.static_nat.clone()).unwrap_or_default();
        let static_nat = job.bring(placed).await?;
        let (id, server, adopted) = (id.clone(), server.clone(), now.is_adopted(&id));
        let recorded = st.record(move |data| {
            data.mismatched.remove(&id);
            data.owned.insert(id, Owned { link, static_nat, adopted });
            data.servers.iter_mut().filter(|s| s.id == server.id).for_each(|s| *s = server.clone());
        });
        recorded.await
    };
    if let Err(mut fail) = done.await {
        if !created {
            return Err(st.halted(&id, trail, fail).await);
        }
        if discard(core, &own).await.is_err() {
            fail.1.message += &format!(". Убрать созданное не удалось: {} мог остаться на роутере; «Восстановить» продолжит с ним", own.id());
            st.mark(&id, |tried| tried.made = true).await;
        } else {
            forget(&st, &id, data.owned.get(&id).cloned()).await;
        }
        return Err(fail);
    }
    let said = job.said;
    st.marks().remove(&id);
    log::info(format_args!("сервер «{}» ({id}) приведён к записи: {}", server.name, own.id()));
    for note in &said.dropped {
        log::warn(format_args!("сервер «{}»: {} {}: {}", server.name, note.what, note.name, note.message));
    }
    st.changed("applied").await;
    Ok(said)
}

/// Интерфейс сервера на роутере: из записи, иначе любой его (запись с другого роутера, L7).
fn standing(list: &[IfaceOut], data: &Data, id: &OwnId) -> Result<Option<(OwnedIface, TunnelLink)>, Fail> {
    let all = of_server(list, id);
    let named = entry(list, data, id).map(|i| i.id.as_str());
    let own = all.iter().position(|own| named.is_none_or(|n| own.id() == n));
    let Some(own) = own.and_then(|at| all.into_iter().nth(at)) else { return Ok(None) };
    let recorded = data.owned.get(id).map(|o| &o.link).filter(|l| l.ndms == own.id()).cloned();
    let seen = || {
        let kernel = list.iter().find(|i| i.id == own.id())?.kernel.clone()?;
        Some(TunnelLink { ndms: own.id().to_owned(), kernel })
    };
    let link = recorded.or_else(seen).ok_or_else(|| Fail::common(Code::Unavailable, format!("имя устройства {} ещё не известно: повторите", own.id())))?;
    Ok(Some((own, link)))
}

/// Раньше команд: чей это интерфейс и что он не доведён — иначе после обрыва своё не отличить от чужого.
async fn begin(st: &St, now: &Data, id: &OwnId, link: &TunnelLink, created: bool) -> Result<(), Fail> {
    let owned = now.owned.get(id).cloned().unwrap_or_else(|| Owned { link: link.clone(), static_nat: Vec::new(), adopted: false });
    let tried = Tried { made: true, ..Tried::default() };
    if created {
        st.marks().insert(id.clone(), tried.clone());
    }
    let id = id.clone();
    st.record(move |data| {
        if created {
            data.mismatched.insert(id.clone(), tried);
        }
        data.owned.insert(id, owned);
    })
    .await
}

/// Созданного больше нет: в записи — то, что было до него.
async fn forget(st: &St, id: &OwnId, before: Option<Owned>) {
    st.marks().remove(id);
    let gone = id.clone();
    let recorded = st.record(move |data| {
        data.mismatched.remove(&gone);
        match before {
            Some(owned) => drop(data.owned.insert(gone, owned)),
            None => drop(data.owned.remove(&gone)),
        }
    });
    if let Err(fail) = recorded.await {
        log::warn(format_args!("сервер {id}: созданное снято, а запись о нём осталась: {}", fail.1.message));
    }
}

fn own_link(data: &mut Data, id: &OwnId, link: TunnelLink) {
    match data.owned.get_mut(id) {
        Some(owned) => owned.link = link,
        None => drop(data.owned.insert(id.clone(), Owned { link, static_nat: Vec::new(), adopted: false })),
    }
}

/// Сети, занятые к этому времени: подсеть создаваемого сервера — отказ, сеть клиента уходит из записи (B42).
async fn settle(st: &St, list: &[IfaceOut], now: &mut Data, id: &OwnId, made: bool, said: &mut Applied) -> Result<(), Fail> {
    if made && now.server(id)?.private_key.is_empty() {
        return Err(Fail::module(409, "awgserver.no_private_key", "ключа сервера в записи нет: восстановить его нельзя"));
    }
    let nets: Vec<_> = now.server(id)?.peers.iter().filter(|p| !p.remote_subnets.is_empty()).cloned().collect();
    if !made && nets.is_empty() {
        return Ok(());
    }
    let (routes, statics) = (st.core.ndms_rci("show/ip/route").await?, st.core.ndms_rci("ip/route").await?);
    let busy = |now: &Data, editing: Editing<'_>| occupied(Ok(routes.clone()), Ok(statics.clone()), list, now, editing);
    if made {
        check::server(now.server(id)?, &now.servers, &busy(now, Editing::Server(id))?)?;
    }
    for peer in nets {
        let taken = busy(now, Editing::Peer(id, Some(&peer.id)))?;
        let mut kept = peer.remote_subnets.clone();
        kept.retain(|text| match peernets::parse(std::slice::from_ref(text)).and_then(|nets| nets.iter().try_for_each(|n| free_of(*n, &taken))) {
            Ok(()) => true,
            Err(e) => {
                said.dropped.push(Note { peer: Some(peer.name.clone()), ..note("subnet", text, e.1.message) });
                false
            }
        });
        let peers = now.servers.iter_mut().filter(|s| s.id == *id).flat_map(|s| s.peers.iter_mut());
        peers.filter(|p| p.id == peer.id).for_each(|p| p.remote_subnets.clone_from(&kept));
    }
    Ok(())
}

/// Отказ ядра здесь не уборка ([`crate::ops::create`]): 409 — живой сервер, которого не было в старом списке.
async fn create(st: &St, s: &Server) -> Result<(OwnedIface, TunnelLink, bool), Fail> {
    let new = CreateIface { class: IfaceClass::Wireguard, own_id: s.id.clone(), description: s.name.clone() };
    let made = st.core.ndms_create_iface(&new).await.map_err(|e| {
        let maybe = uncertain(&e);
        let mut fail = at("interface", e);
        if maybe {
            fail.1.message += MAYBE_LEFT;
        }
        fail
    })?;
    Ok((OwnedIface::created(&made), TunnelLink { ndms: made.id, kernel: made.kernel }, true))
}

struct Job<'a> {
    st: &'a St,
    own: &'a OwnedIface,
    list: &'a [IfaceOut],
    server: &'a Server,
    /// Интерфейс создан сейчас или прошлым «Восстановить», до конца не доведённым.
    made: bool,
    said: Applied,
    trail: &'a mut Trail,
}

impl Job<'_> {
    /// Чтения — до первой команды; ответ — выходы static NAT после неё.
    async fn bring(&mut self, mut placed: Vec<String>) -> Result<Vec<String>, Fail> {
        let (core, own, s) = (&self.st.core, self.own, self.server);
        let settings = settings_of(core, own).await?;
        let mut tried = self.st.marks().get(&s.id).cloned().unwrap_or_default();
        let peers = self.peers(peers_in(&settings)?, &tried)?;
        let from = routes_via(core, own).await?;
        let (set, unset) = reroute(own, &from, &self.routes(&from)?);
        let access = acl::permits(s, self.list)?;
        let bound = core.ndms_egress(own.id()).await.map_err(|e| at("egress", e))?;
        if self.made {
            // У созданного привязки остались от прежнего интерфейса с тем же номером.
            (tried.nat, tried.policy) = (true, true);
            let old = bound.r#static.iter().filter(|to| !placed.contains(to)).cloned().collect::<Vec<_>>();
            placed.extend(old);
        }
        let shift = nat::shift(own, s.nat, self.list, &self.known_nat(&bound, &tried, &placed), &placed);
        let policy = self.policy(bound.policy.as_deref(), &tried).await?;
        for gone in acl::missing(s, self.list) {
            self.said.dropped.push(note("segment", gone, "домашнего сегмента на роутере нет"));
        }

        let trail = &mut *self.trail;
        let stands = Stands::read(&settings);
        let secrets: Vec<_> = [&s.private_key, &s.asc.header_protection_key].into_iter().chain(s.peers.iter().filter_map(|p| p.preshared_key.as_ref())).map(String::as_str).collect();
        let hidden = |fail| without_secrets(fail, &secrets);
        trail.write(core, "settings", forms::settings(own, &stands, s)).await.map_err(hidden)?;
        if stands.asc != Stands::of(s).asc {
            asc_applied(core, own, s, "").await?;
        }
        // Имя встроенного живёт только в панели (B33).
        if !is_builtin(self.list, own) && self.list.iter().any(|i| i.id == own.id() && iface_name(i) != s.name) {
            trail.note("name", core.ndms_describe_iface(own.id(), &s.name).await)?;
        }
        trail.write(core, "peer", peers).await.map_err(hidden)?;
        trail.write(core, "routes", set).await?;
        trail.send(core, "routes", unset.iter().map(|n| route_no(own.id(), *n)).collect(), GONE).await?;
        let exits = trail.nat(self.st, &s.id, &shift).await?;
        trail.policy(core, policy).await?;
        // После NAT и политики: список, общий с чужим интерфейсом, ядро не правит (403), а им это не помеха.
        trail.note(ACL, core.set_acl(own.id(), &access).await)?;
        // Состояние существующего хранит роутер (B25).
        if self.made {
            trail.write(core, "up", vec![forms::up(own, true)]).await?;
        }
        Ok(exits)
    }

    /// Пиры: недостающие — целиком, у стоящих — разница. PSK стоящему уходит всегда: роутер его не показывает.
    fn peers(&mut self, stand: &[Value], tried: &Tried) -> Result<Vec<Value>, Fail> {
        let extra = stand.iter().filter(|t| self.server.peers.iter().all(|p| t["key"] != p.public_key.as_str()));
        // Клиент, которого модуль добавил и не сумел снять, — раньше прочих: его адрес мог достаться другому.
        let (phantoms, foreign): (Vec<_>, Vec<_>) = extra.partition(|t| t["key"].as_str().is_some_and(|key| tried.peers.contains(key)));
        let mut all: Vec<_> = phantoms.iter().filter_map(|t| t["key"].as_str()).map(|key| forms::peer(self.own, peer_no(key))).collect();
        for p in &self.server.peers {
            let (key, name) = (p.public_key.as_str(), Some(p.name.as_str()));
            let wanted = allowed(p.address, &nets(p)?);
            let there = stand.iter().find(|t| t["key"] == key);
            let from = match there {
                Some(there) => {
                    let from = allow_ips(there)?;
                    self.unknown(p, from.difference(&wanted));
                    from
                }
                None => {
                    all.push(forms::add_peer(self.own, p));
                    allowed(p.address, &[])
                }
            };
            all.extend(readdress(self.own, p, &from, &wanted));
            let off = there.map_or(!p.enabled, |t| t["connect"]["no"] == true);
            let mut told = match p.enabled {
                true if off => Some(peer_connect(key, None, name)),
                false if !off => Some(peer_off(key, name)),
                _ => there.filter(|t| t["comment"] != p.name.as_str()).map(|_| with_comment(json!({"key": key}), name)),
            };
            // Нет в записи (B28) — чужой PSK не трогаем.
            if let Some(psk) = p.preshared_key.as_ref().filter(|_| there.is_some()) {
                told.get_or_insert_with(|| with_comment(json!({"key": key}), name))["preshared-key"] = json!(psk);
            }
            all.extend(told.map(|p| forms::peer(self.own, p)));
        }
        for extra in foreign {
            let name = extra["comment"].as_str().filter(|c| !c.is_empty()).or(extra["key"].as_str()).unwrap_or_default();
            self.said.left.push(note("peer", name, "клиента нет в записи"));
        }
        Ok(all)
    }

    /// Сети стоящего клиента, которых в записи нет: снимаются, но не молча. Занятая ([`settle`]) уже названа.
    fn unknown<'n>(&mut self, p: &Peer, extra: impl Iterator<Item = &'n Net>) {
        for net in extra.map(Net::to_string) {
            if self.said.dropped.iter().all(|n| n.name != net || n.peer.as_ref() != Some(&p.name)) {
                self.said.dropped.push(Note { peer: Some(p.name.clone()), ..note("allow-ips", &net, "сети нет в записи клиента: снята с него на роутере") });
            }
        }
    }

    /// Маршруты, какими им быть: чужие — как стоят, с меткой модуля — только из записи.
    fn routes(&self, from: &Routes) -> Result<Routes, Fail> {
        let mut to = from.clone();
        to.retain(|_, comment| !ours(comment));
        for p in &self.server.peers {
            to.extend(nets(p)?.into_iter().map(|n| (n, label(&p.public_key))));
        }
        Ok(to)
    }

    /// Привязки, какими их видит расчёт NAT: `ip nat` сверх записи, которого модуль не ставил, — человека; лишние
    /// `ip static` не из `placed` — тоже.
    fn known_nat(&mut self, bound: &Egress, tried: &Tried, placed: &[String]) -> Egress {
        let extra = bound.nat && self.server.nat != Nat::Full && !tried.nat;
        if extra {
            self.said.left.push(note("nat", "ip nat", "клиенты выходят через любой интерфейс: в записи другой режим NAT"));
        }
        let wanted = nat::wanted(self.server.nat, self.list);
        for to in bound.r#static.iter().filter(|to| !placed.contains(to) && !wanted.contains(&to.as_str())) {
            self.said.left.push(note("static", to, "клиенты выходят через этот интерфейс: в записи его нет"));
        }
        if let Err(e) = nat::reachable(self.server.nat, self.list) {
            self.said.dropped.push(note("nat", "internet-only", e.1.message));
        }
        Egress { nat: bound.nat && !extra, ..bound.clone() }
    }

    async fn policy(&mut self, stands: Option<&str>, tried: &Tried) -> Result<Option<Value>, Fail> {
        let wanted = self.server.policy.as_deref();
        match (wanted, stands) {
            (Some(id), _) if wanted != stands && !policy::exists(&self.st.core, id).await? => {
                self.said.dropped.push(note("policy", id, "политики на роутере нет"));
                Ok(None)
            }
            (None, Some(id)) if !tried.policy => {
                self.said.left.push(note("policy", id, "политики нет в записи"));
                Ok(None)
            }
            _ => Ok(policy::shift(self.own, wanted, stands)),
        }
    }
}

fn nets(p: &Peer) -> Result<Vec<Net>, Fail> {
    peernets::parse(&p.remote_subnets)
}

#[cfg(test)]
mod tests;
