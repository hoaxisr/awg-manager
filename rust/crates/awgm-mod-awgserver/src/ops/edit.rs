//! Правка сервера (B14–B16): раздел присылается целиком, на роутер уходит разница, запись — после неё (B5).

use std::net::Ipv4Addr;

use awgm_proto::asc::{has_awg3, masked};
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::log;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::{AclSet, IfaceOut};
use awgm_proto::tunnel::AwgParams;
use serde::Deserialize;
use serde_json::json;

use crate::{acl, check, policy};
use crate::data::{Awg, Data, Mode, Nat, Server, same};
use crate::forms::{self, Stands};
use crate::nat;
use crate::occupied::{self, Editing};
use crate::ops::create::asc_applied;
use crate::ops::peernets::ACL;
use crate::ops::{St, Trail, at, proved, without_secrets};
use crate::owned::is_builtin;
use crate::subnet::{free_of, is_host, server_net};

/// Все правимые поля; необязательного нет — значит, оно снято.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    name: String,
    address: Ipv4Addr,
    prefix: u8,
    port: u16,
    mtu: u16,
    asc: AwgParams,
    #[serde(default)]
    endpoint_host: Option<String>,
    dns: Vec<String>,
    nat: Nat,
    lan_segments: Vec<String>,
    #[serde(default)]
    clients_access: bool,
    #[serde(default)]
    policy: Option<String>,
    /// Человек предупреждён, что выданные файлы перестанут работать (B15).
    #[serde(default)]
    reissue: bool,
}

impl Settings {
    fn record(self, old: &Server) -> Result<Server, Fail> {
        let mut new = old.clone();
        new.name = self.name.trim().to_owned();
        (new.address, new.prefix, new.port, new.mtu) = (self.address, self.prefix, self.port, self.mtu);
        new.asc = self.asc;
        // Карточка ключа не отдаёт (B7): не прислан — прежний.
        if new.asc.header_protection_key.is_empty() {
            new.asc.header_protection_key.clone_from(&old.asc.header_protection_key);
        }
        new.endpoint_host = check::stored_host(self.endpoint_host)?;
        new.dns = check::ips(&self.dns)?;
        new.nat = self.nat;
        new.lan_segments = self.lan_segments;
        new.clients_access = self.clients_access;
        new.policy = self.policy.filter(|p| !p.is_empty());
        Ok(new)
    }
}

pub async fn edit(st: St, id: OwnId, wanted: Settings) -> Result<(), Fail> {
    let data = st.store.get();
    let old = data.server(&id)?;
    let reissue = wanted.reissue;
    let new = wanted.record(old)?;
    if same(old, &new) {
        return Ok(());
    }
    // Занятость сетей роутера — ниже: её без чтения не узнать.
    check::server(&new, &data.servers, &[])?;
    fits(old, &new)?;
    warned(old, &new, reissue)?;

    let mut trail = Trail::default();
    let done = async {
        let static_nat = tell(&st, &data, old, &new, &mut trail).await?;
        let new = new.clone();
        st.record(move |data| {
            if let Some(owned) = data.owned.get_mut(&new.id) {
                owned.static_nat = static_nat;
            }
            data.servers.iter_mut().filter(|s| s.id == new.id).for_each(|s| *s = new.clone());
        })
        .await
    };
    if let Err(fail) = done.await {
        return Err(st.halted(&id, trail, fail).await);
    }
    log::info(format_args!("сервер «{}» ({id}) изменён", new.name));
    st.changed("edited").await;
    Ok(())
}

/// Разница — роутеру; ответ — выходы static NAT после неё. Чтения и проверки по ним — до первой команды; то, что
/// рвёт связь с клиентами, — последним.
async fn tell(st: &St, data: &Data, old: &Server, new: &Server, trail: &mut Trail) -> Result<Vec<String>, Fail> {
    let (core, id) = (&st.core, &new.id);
    let mut exits = data.owned.get(id).map(|o| o.static_nat.clone()).unwrap_or_default();
    // Роутера не касаются: адрес для клиентов и DNS действуют на следующие выдачи (B15).
    if same(&Server { endpoint_host: new.endpoint_host.clone(), dns: new.dns.clone(), ..old.clone() }, new) {
        return Ok(exits);
    }
    let list = core.ndms_interfaces(true).await?;
    let own = proved(&list, data, id)?;
    if new.port != old.port {
        check::port(new, &data.servers, &core.ndms_wireguard().await?, Some(own.id()))?;
    }
    let net = server_net(new.address, new.prefix);
    if net != server_net(old.address, old.prefix) {
        free_of(net, &occupied::read(core, &list, data, Editing::Server(id)).await?).map_err(|e| e.at_field("address"))?;
    }
    let access = access(old, new, &list)?;
    let mut shift = None;
    let mut policy = None;
    if old.nat != new.nat || old.policy != new.policy {
        let bound = core.ndms_egress(own.id()).await.map_err(|e| at("egress", e))?;
        if old.nat != new.nat {
            nat::reachable(new.nat, &list)?;
            // Режим принятого сменил человек в панели: стоящее — этого режима, а не чужое (B33).
            if data.is_adopted(id) {
                let found: Vec<_> = bound.r#static.iter().filter(|to| !exits.contains(to)).cloned().collect();
                exits.extend(found);
            }
            shift = Some(nat::shift(&own, new.nat, &list, &bound, &exits));
        }
        if old.policy != new.policy {
            if let Some(id) = &new.policy {
                policy::known(core, id).await?;
            }
            policy = policy::shift(&own, new.policy.as_deref(), bound.policy.as_deref());
        }
    }

    if let Some(set) = access {
        trail.note(ACL, core.set_acl(own.id(), &set).await)?;
    }
    if let Some(shift) = shift {
        exits = trail.nat(st, id, &shift).await?;
    }
    trail.policy(core, policy).await?;
    // Имя встроенного живёт только в панели (B33).
    if old.name != new.name && !is_builtin(&list, &own) {
        trail.note("name", core.ndms_describe_iface(own.id(), &new.name).await)?;
    }
    let was = Stands::of(old);
    let sent = trail.write(core, "settings", forms::settings(&own, &was, new)).await;
    sent.map_err(|e| without_secrets(e, &[&new.asc.header_protection_key]))?;
    if was.asc != Stands::of(new).asc {
        asc_applied(core, &own, new, "").await?;
    }
    Ok(exits)
}

/// Новый набор доступа (B24, B46); `None` — правка его не меняет.
fn access(old: &Server, new: &Server, list: &[IfaceOut]) -> Result<Option<AclSet>, Fail> {
    let missing = acl::missing(new, list);
    if let Some(unknown) = missing.iter().find(|id| old.lan_segments.iter().all(|o| o != *id)) {
        return Err(Fail::common(Code::InvalidBody, format!("домашнего сегмента {unknown} на роутере нет")).at_field("lanSegments"));
    }
    // Выбранный раньше сегмент пропал: остальным он не мешает.
    for gone in missing {
        log::warn(format_args!("сервер «{}»: сегмента {gone} на роутере нет, доступа в него не будет", new.name));
    }
    let set = acl::permits(new, list)?;
    let changed = old.lan_segments != new.lan_segments || acl::permits(old, list).is_ok_and(|stands| stands != set);
    Ok(changed.then_some(set))
}

/// Режим не правится, а адреса клиентов остаются в подсети (B15, B16).
fn fits(old: &Server, new: &Server) -> Result<(), Fail> {
    let (awg, v31) = match new.mode {
        Mode::Wireguard => (false, false),
        Mode::Awg(awg) => (true, matches!(awg, Awg::V31)),
    };
    if masked(&new.asc) != awg || has_awg3(&new.asc) != v31 {
        return Err(Fail::common(Code::InvalidBody, "параметры маскировки не того режима, что у сервера: режим не меняется").at_field("asc"));
    }
    if (old.address, old.prefix) == (new.address, new.prefix) {
        return Ok(());
    }
    let net = server_net(new.address, new.prefix);
    let outside: Vec<_> =
        new.peers.iter().filter(|p| !is_host(net, p.address) || p.address == new.address).map(|p| format!("«{}» ({})", p.name, p.address)).collect();
    if outside.is_empty() {
        return Ok(());
    }
    let message = format!("адреса клиентов не подходят к {net} с сервером на {}: {}", new.address, outside.join(", "));
    Err(Fail::module(409, "awgserver.peers_outside_subnet", message).at_field("address"))
}

/// Правка, после которой выданные файлы не работают, — только с согласия человека (B15).
fn warned(old: &Server, new: &Server, reissue: bool) -> Result<(), Fail> {
    let (was, now) = (Stands::of(old), Stands::of(new));
    let breaks = [("port", was.port != now.port), ("address", was.address != now.address), ("asc", was.asc != now.asc)];
    let fields: Vec<_> = breaks.into_iter().filter(|(_, changed)| *changed).map(|(field, _)| field).collect();
    if reissue || fields.is_empty() || new.peers.is_empty() {
        return Ok(());
    }
    let message = "выданные клиентам файлы перестанут работать: их придётся выдать заново";
    Err(Fail::module(409, "awgserver.reissue_needed", message).with_details(json!({"fields": fields, "peers": new.peers.len()})))
}

#[cfg(test)]
mod tests;
