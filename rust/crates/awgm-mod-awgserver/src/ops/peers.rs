//! Клиенты сервера (B17–B19). Порядок: проверка → роутер → запись (B5). Команда о пире, кроме добавления, —
//! только когда пир на роутере есть: по отсутствующему ключу NDMS создал бы нового (B19).

use std::fs::File;
use std::net::Ipv4Addr;

use awgm_proto::asc::{I_MAX, check_awg, i_bytes};
use awgm_proto::body::present;
use awgm_proto::core::Core;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::log;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::WriteReq;
use awgm_proto::ndms::peer::{peer_allow_no, peer_connect, peer_nets, peer_no, peer_off, with_comment};
use awgm_proto::tunnel::AwgParams;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::data::{Data, Peer, Server, Signature};
use crate::ops::discard::reached;
use crate::ops::{St, at, no_random, on_router, without_secrets};
use crate::owned::{OwnedIface, prove};
use crate::subnet::{cidr, free_address, is_host, server_net};
use crate::{check, forms, keys, live};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewPeer {
    name: String,
    /// Не прислан — первый свободный в подсети сервера.
    #[serde(default)]
    address: Option<Ipv4Addr>,
    #[serde(default)]
    dns: Vec<String>,
    #[serde(default)]
    allowed_ips: Vec<String>,
    #[serde(default)]
    signature: Option<Signature>,
}

/// Правка: меняется только присланное.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Patch {
    name: Option<String>,
    address: Option<Ipv4Addr>,
    dns: Option<Vec<String>>,
    allowed_ips: Option<Vec<String>>,
    /// `null` — без сигнатуры.
    #[serde(default, deserialize_with = "present")]
    signature: Option<Option<Signature>>,
    enabled: Option<bool>,
}

fn bad(message: impl Into<String>) -> Fail {
    Fail::common(Code::InvalidBody, message)
}

fn name(text: &str) -> Result<String, Fail> {
    let name = text.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(bad("имя клиента: непустое, без управляющих символов"));
    }
    Ok(name.to_owned())
}

/// `AllowedIPs` клиента уходят в `.conf` дословно: только сети, в каноническом виде.
fn allowed(list: &[String]) -> Result<Vec<String>, Fail> {
    let one = |text: &str| cidr(text).map(|n| n.to_string()).ok_or_else(|| bad(format!("AllowedIPs — сети вида 0.0.0.0/0: {text:?}")));
    list.iter().map(|t| t.trim()).filter(|t| !t.is_empty()).map(one).collect()
}

/// I1–I5 тоже уходят в `.conf` дословно: без переводов строк, с верными тегами и не длиннее предела (B22).
fn signature(s: Signature) -> Result<Signature, Fail> {
    if [&s.i1, &s.i2, &s.i3, &s.i4, &s.i5].iter().any(|i| i.chars().any(char::is_control)) {
        return Err(bad("сигнатура: управляющие символы запрещены"));
    }
    let awg = AwgParams { i1: s.i1.clone(), i2: s.i2.clone(), i3: s.i3.clone(), i4: s.i4.clone(), i5: s.i5.clone(), ..AwgParams::default() };
    check_awg(&awg).map_err(bad)?;
    if i_bytes(&awg) > I_MAX {
        return Err(bad(format!("сигнатура: I1–I5 вместе длиннее {I_MAX} байт")));
    }
    Ok(s)
}

/// Адрес клиента: свободный хост подсети сервера; `own` — сам правимый клиент.
fn address(server: &Server, own: Option<&str>, address: Ipv4Addr) -> Result<Ipv4Addr, Fail> {
    let net = server_net(server.address, server.prefix);
    if !is_host(net, address) || address == server.address {
        return Err(bad(format!("{address} — не адрес клиента в {net}")));
    }
    match server.peers.iter().find(|p| p.address == address && Some(p.id.as_str()) != own) {
        Some(other) => Err(Fail::common(Code::Conflict, format!("адрес {address} занят клиентом «{}»", other.name))),
        None => Ok(address),
    }
}

pub async fn add(st: St, id: OwnId, new: NewPeer) -> Result<String, Fail> {
    let data = st.store.get();
    let server = data.server(&id)?;
    let address = match new.address {
        Some(a) => self::address(server, None, a)?,
        None => free_address(server).ok_or_else(|| Fail::module(409, "awgserver.no_free_address", "свободных адресов в подсети сервера нет"))?,
    };
    let (name, dns, allowed_ips) = (name(&new.name)?, check::ips(&new.dns)?, allowed(&new.allowed_ips)?);
    let signature = new.signature.map(signature).transpose()?;
    let mut random = File::open("/dev/urandom").map_err(no_random)?;
    let (private, public) = keys::pair(&mut random).map_err(no_random)?;
    let psk = keys::secret(&mut random).map_err(no_random)?;
    let taken = |id: &str| server.peers.iter().any(|p| p.id == id);
    let peer = Peer {
        id: keys::id("p", &mut random, taken).map_err(no_random)?,
        name,
        public_key: public,
        private_key: Some(private),
        preshared_key: Some(psk.clone()),
        address,
        enabled: true,
        dns,
        allowed_ips,
        remote_subnets: Vec::new(),
        signature,
    };
    let own = on_router(&st, &data, &id).await?;
    if let Err(e) = st.core.ndms_write(&WriteReq { cmds: vec![forms::add_peer(&own, &peer)], tolerate: Vec::new() }).await {
        let went = reached(&e);
        let fail = without_secrets(at("peer", e), &[&psk]);
        // NDMS применяет payload поэлементно: ключ мог встать. Ключ свежий, чужого снятие не заденет.
        return Err(if went { undo(&st, &id, &own, &peer.public_key, fail).await } else { fail });
    }
    let (key, peer_id, what) = (peer.public_key.clone(), peer.id.clone(), format!("клиент «{}» ({}) добавлен", peer.name, peer.id));
    let server = id.clone();
    let recorded = st.record(move |data| {
        if let Some(s) = data.servers.iter_mut().find(|s| s.id == server) {
            s.peers.push(peer);
        }
    });
    if let Err(e) = recorded.await {
        return Err(undo(&st, &id, &own, &key, e).await);
    }
    log::info(format_args!("{what}"));
    st.changed("peer-added").await;
    Ok(peer_id)
}

/// Снять только что добавленного; не снялся — сервер не совпадает с записью.
async fn undo(st: &St, id: &OwnId, own: &OwnedIface, key: &str, mut fail: Fail) -> Fail {
    let cmds = vec![forms::peer(own, peer_no(key))];
    if st.core.ndms_write(&WriteReq { cmds, tolerate: vec!["no input".into()] }).await.is_err() {
        fail.1.message += ". Снять добавленного клиента не удалось: он мог остаться на роутере";
        st.mismatch(id).await;
    }
    fail
}

/// Есть ли пир в настройках интерфейса. Незнакомая форма — отказ, а не «пира нет».
async fn on_iface(core: &Core, own: &OwnedIface, key: &str) -> Result<bool, Fail> {
    let settings = core.ndms_rci(&format!("show/rc/interface/{}", own.id())).await.map_err(|e| at("read", e))?;
    let unknown = || at("read", Fail::common(Code::Unavailable, "настройки интерфейса роутера не разобраны"));
    let settings = settings.as_object().ok_or_else(unknown)?;
    let Some(peers) = settings.get("wireguard").and_then(|w| w.get("peer")).filter(|p| !p.is_null()) else { return Ok(false) };
    let keys: Option<Vec<&str>> = peers.as_array().and_then(|list| list.iter().map(|p| p["key"].as_str()).collect());
    Ok(keys.ok_or_else(unknown)?.contains(&key))
}

pub async fn edit(st: St, id: OwnId, pid: String, patch: Patch) -> Result<(), Fail> {
    let data = st.store.get();
    let server = data.server(&id)?;
    let old = server.peer(&pid)?;
    let mut new = old.clone();
    if let Some(n) = &patch.name {
        new.name = name(n)?;
    }
    if let Some(a) = patch.address {
        new.address = address(server, Some(&pid), a)?;
    }
    if let Some(dns) = &patch.dns {
        new.dns = check::ips(dns)?;
    }
    if let Some(list) = &patch.allowed_ips {
        new.allowed_ips = allowed(list)?;
    }
    if let Some(s) = patch.signature {
        new.signature = s.map(signature).transpose()?;
    }
    new.enabled = patch.enabled.unwrap_or(old.enabled);

    let cmds = commands(old, &new, patch.enabled);
    if !cmds.is_empty() {
        let own = on_router(&st, &data, &id).await?;
        if !on_iface(&st.core, &own, &old.public_key).await? {
            return Err(Fail::module(409, "awgserver.peer_not_on_router", "клиента на роутере нет: удалите его и добавьте заново"));
        }
        let cmds = cmds.into_iter().map(|p| forms::peer(&own, p)).collect();
        // Выключение и включение пира обнуляют его счётчик (B30).
        if patch.enabled.is_some() {
            live::read(&st, &id, live::unix_now(), None).await;
        }
        if let Err(e) = st.core.ndms_write(&WriteReq { cmds, tolerate: Vec::new() }).await {
            if reached(&e) {
                st.mismatch(&id).await;
            }
            return Err(at("peer", e));
        }
    }
    let changed = serde_json::to_value(old).ok() != serde_json::to_value(&new).ok();
    if changed {
        let (server, peer) = (id.clone(), new.clone());
        let done = st.record(move |data| replace(data, &server, peer)).await;
        if let Err(e) = done {
            st.mismatch(&id).await;
            return Err(e);
        }
        log::info(format_args!("клиент «{}» ({pid}) изменён", new.name));
    }
    if changed || patch.enabled.is_some() {
        st.changed("peer-changed").await;
    }
    Ok(())
}

/// Что сказать роутеру; имя несёт каждая команда (B18). `connect` — по присланному `enabled`, даже если запись
/// уже такая: так человек приводит роутер к ней.
fn commands(old: &Peer, new: &Peer, enabled: Option<bool>) -> Vec<Value> {
    let (key, name) = (old.public_key.as_str(), Some(new.name.as_str()));
    let mut all = Vec::new();
    if old.address != new.address {
        all.push(with_comment(peer_nets(key, &[forms::host(new.address)], None), name));
        all.push(with_comment(peer_allow_no(key, &forms::host(old.address)), name));
    }
    match enabled {
        Some(true) => all.push(peer_connect(key, None, name)),
        Some(false) => all.push(peer_off(key, name)),
        None => {}
    }
    if all.is_empty() && old.name != new.name {
        all.push(with_comment(json!({"key": key}), name));
    }
    all
}

fn replace(data: &mut Data, server: &OwnId, peer: Peer) {
    let peers = data.servers.iter_mut().filter(|s| s.id == *server).flat_map(|s| s.peers.iter_mut());
    for p in peers.filter(|p| p.id == peer.id) {
        *p = peer.clone();
    }
}

/// Пира на роутере уже нет (или нет самого интерфейса) — успех: снимается только запись (B19).
pub async fn delete(st: St, id: OwnId, pid: String) -> Result<(), Fail> {
    let data = st.store.get();
    let peer = data.server(&id)?.peer(&pid)?;
    let list = st.core.ndms_interfaces(true).await?;
    if let Some(own) = prove(&list, &data, &id)
        && on_iface(&st.core, &own, &peer.public_key).await?
    {
        let cmds = vec![forms::peer(&own, peer_no(&peer.public_key))];
        if let Err(e) = st.core.ndms_write(&WriteReq { cmds, tolerate: vec!["no input".into()] }).await {
            if reached(&e) {
                st.mismatch(&id).await;
            }
            return Err(at("peer", e));
        }
    }
    let (server, gone) = (id.clone(), pid.clone());
    let name = peer.name.clone();
    st.record(move |data| {
        for s in data.servers.iter_mut().filter(|s| s.id == server) {
            s.peers.retain(|p| p.id != gone);
        }
    })
    .await?;
    log::info(format_args!("клиент «{name}» ({pid}) удалён"));
    st.changed("peer-deleted").await;
    Ok(())
}

#[cfg(test)]
mod tests;
