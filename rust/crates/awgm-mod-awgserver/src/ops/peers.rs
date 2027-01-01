//! Клиенты сервера (B17–B19, сети за ними — [`crate::ops::peernets`]). Порядок: проверка → роутер → запись (B5).
//! Команда о пире, кроме добавления, — только когда пир на роутере есть: по отсутствующему ключу NDMS создал бы
//! нового (B19).

use std::fs::File;
use std::net::Ipv4Addr;

use awgm_proto::asc::{I_MAX, check_awg, i_bytes};
use awgm_proto::body::present;
use awgm_proto::clock::unix_now;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::log;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::{IfaceOut, WriteReq};
use awgm_proto::ndms::peer::{peer_connect, peer_no, peer_off, with_comment};
use awgm_proto::net::Net;
use awgm_proto::tunnel::AwgParams;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::data::{Data, Mode, Peer, Server, Signature, no_masking, same};
use crate::occupied::{self, Editing};
use crate::ops::discard::reached;
use crate::ops::peernets::{ACL, Broken, Client, Stood, label, peer_on, unroute};
use crate::ops::{St, at, no_random, proved, without_secrets};
use crate::owned::{OwnedIface, prove};
use crate::presets::allowed;
use crate::subnet::{free_address, free_of, is_host, server_net};
use crate::{acl, check, forms, keys, live, peernets};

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
    remote_subnets: Vec<String>,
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
    /// Пустой список снимает все.
    remote_subnets: Option<Vec<String>>,
    /// `null` — без сигнатуры.
    #[serde(default, deserialize_with = "present")]
    signature: Option<Option<Signature>>,
    enabled: Option<bool>,
}

fn bad(field: &str, message: impl Into<String>) -> Fail {
    Fail::common(Code::InvalidBody, message).at_field(field)
}

fn name(text: &str) -> Result<String, Fail> {
    let name = text.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(bad("name", "имя клиента: непустое, без управляющих символов"));
    }
    Ok(name.to_owned())
}

/// I1–I5 уходят в `.conf` дословно: без переводов строк, с верными тегами и не длиннее предела (B22). Серверу без
/// маскировки сигнатура не нужна.
fn signature(server: &Server, s: Signature) -> Result<Signature, Fail> {
    if matches!(server.mode, Mode::Wireguard) {
        return Err(no_masking().at_field("signature"));
    }
    if [&s.i1, &s.i2, &s.i3, &s.i4, &s.i5].iter().any(|i| i.chars().any(char::is_control)) {
        return Err(bad("signature", "сигнатура: управляющие символы запрещены"));
    }
    let awg = AwgParams { i1: s.i1.clone(), i2: s.i2.clone(), i3: s.i3.clone(), i4: s.i4.clone(), i5: s.i5.clone(), ..AwgParams::default() };
    check_awg(&awg).map_err(|e| bad("signature", e))?;
    if i_bytes(&awg) > I_MAX {
        return Err(bad("signature", format!("сигнатура: I1–I5 вместе длиннее {I_MAX} байт")));
    }
    Ok(s)
}

/// Адрес клиента: свободный хост подсети сервера; `own` — сам правимый клиент.
fn address(server: &Server, own: Option<&str>, address: Ipv4Addr) -> Result<Ipv4Addr, Fail> {
    let net = server_net(server.address, server.prefix);
    if !is_host(net, address) || address == server.address {
        return Err(bad("address", format!("{address} — не адрес клиента в {net}")));
    }
    match server.peers.iter().find(|p| p.address == address && Some(p.id.as_str()) != own) {
        Some(other) => Err(Fail::common(Code::Conflict, format!("адрес {address} занят клиентом «{}»", other.name)).at_field("address")),
        None => Ok(address),
    }
}

/// Свой интерфейс, свежий список, в котором он найден, и сети, никем не занятые (B38).
async fn place(st: &St, data: &Data, id: &OwnId, peer: Option<&str>, nets: &[Net]) -> Result<(OwnedIface, Vec<IfaceOut>), Fail> {
    let list = st.core.ndms_interfaces(true).await?;
    let own = proved(&list, data, id)?;
    if !nets.is_empty() {
        let busy = occupied::read(&st.core, &list, data, Editing::Peer(id, peer)).await?;
        nets.iter().try_for_each(|n| free_of(*n, &busy)).map_err(|e| e.at_field("remoteSubnets"))?;
    }
    Ok((own, list))
}

pub async fn add(st: St, id: OwnId, new: NewPeer) -> Result<String, Fail> {
    let data = st.store.get();
    let server = data.server(&id)?;
    let address = match new.address {
        Some(a) => self::address(server, None, a)?,
        None => free_address(server).ok_or_else(|| Fail::module(409, "awgserver.no_free_address", "свободных адресов в подсети сервера нет").at_field("address"))?,
    };
    let (name, dns, allowed_ips) = (name(&new.name)?, check::ips(&new.dns)?, allowed(&new.allowed_ips)?);
    let nets = peernets::parse(&new.remote_subnets)?;
    let signature = new.signature.map(|s| signature(server, s)).transpose()?;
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
        remote_subnets: nets.iter().map(Net::to_string).collect(),
        signature,
    };
    let (own, list) = place(&st, &data, &id, None, &nets).await?;
    if let Err(e) = st.core.ndms_write(&WriteReq { cmds: vec![forms::add_peer(&own, &peer)], tolerate: Vec::new() }).await {
        let went = reached(&e);
        let fail = without_secrets(at("peer", e), &[&psk]);
        // NDMS применяет payload поэлементно: ключ мог встать. Ключ свежий, чужого снятие не заденет.
        return Err(if went { undo(&st, &id, &own, &peer.public_key, fail).await } else { fail });
    }
    let client = Client { core: &st.core, own: &own, server, peer: &peer, list: &list, doubt: st.is_mismatched(&id) };
    let done = async {
        let before = if nets.is_empty() { None } else { client.bring(address, Some(&nets)).await? };
        let (server, peer) = (id.clone(), peer.clone());
        let recorded = st.record(move |data| {
            if let Some(s) = data.servers.iter_mut().find(|s| s.id == server) {
                s.peers.push(peer);
            }
        });
        returning(&client, before.as_ref(), recorded.await.map_err(Broken::clean)).await
    };
    if let Err(broken) = done.await {
        let fail = st.broken(&id, broken).await;
        return Err(undo(&st, &id, &own, &peer.public_key, fail).await);
    }
    log::info(format_args!("клиент «{}» ({}) добавлен", peer.name, peer.id));
    st.changed("peer-added").await;
    Ok(peer.id)
}

/// Снять только что добавленного; не снялся — сервер не совпадает с записью, а клиента снимет «Применить заново».
async fn undo(st: &St, id: &OwnId, own: &OwnedIface, key: &str, mut fail: Fail) -> Fail {
    let cmds = vec![forms::peer(own, peer_no(key))];
    if st.core.ndms_write(&WriteReq { cmds, tolerate: vec!["no input".into()] }).await.is_err() {
        fail.1.message += ". Снять добавленного клиента не удалось: он мог остаться на роутере";
        st.mark(id, |tried| tried.peers.extend([key.to_owned()])).await;
    }
    fail
}

/// Отказ следующего шага возвращает и сети клиента, если их меняли (B40).
async fn returning(client: &Client<'_>, before: Option<&Stood>, done: Result<(), Broken>) -> Result<(), Broken> {
    match (done, before) {
        (Err(broken), Some(before)) => Err(client.back(before, broken).await),
        (done, _) => done,
    }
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
        new.signature = s.map(|s| signature(server, s)).transpose()?;
    }
    new.enabled = patch.enabled.unwrap_or(old.enabled);
    let nets = patch.remote_subnets.as_deref().map(peernets::parse).transpose()?;
    // Снимать нечего — роутер не спрашивается; но после неудачного отката на нём мог остаться лишний маршрут.
    let nets = nets.filter(|n| !n.is_empty() || !old.remote_subnets.is_empty() || st.is_mismatched(&id));
    if let Some(nets) = &nets {
        new.remote_subnets = nets.iter().map(Net::to_string).collect();
    }

    let command = command(old, &new, patch.enabled);
    let place = match nets.is_some() || command.is_some() || old.address != new.address {
        true => Some(place(&st, &data, &id, Some(&pid), nets.as_deref().unwrap_or_default()).await?),
        false => None,
    };
    let changed = !same(old, &new);
    let done = async {
        let doubt = st.is_mismatched(&id);
        let client = place.as_ref().map(|(own, list)| Client { core: &st.core, own, server, peer: old, list, doubt });
        let before = match &client {
            Some(client) => client.bring(new.address, nets.as_deref()).await?,
            None => None,
        };
        let told = command.is_some();
        let rest = async {
            if let (Some((own, _)), Some(command)) = (&place, command) {
                // Выключение и включение пира обнуляют его счётчик (B30).
                if patch.enabled.is_some() {
                    live::read(&st, &id, unix_now(), None).await;
                }
                let sent = st.core.ndms_write(&WriteReq { cmds: vec![forms::peer(own, command)], tolerate: Vec::new() }).await;
                sent.map_err(|e| Broken { unsure: reached(&e), fail: at("peer", e) })?;
            }
            if changed {
                let (server, peer) = (id.clone(), new.clone());
                st.record(move |data| replace(data, &server, peer)).await.map_err(|fail| Broken { fail, unsure: told })?;
            }
            Ok(())
        };
        match &client {
            Some(client) => returning(client, before.as_ref(), rest.await).await,
            None => rest.await,
        }
    };
    if let Err(broken) = done.await {
        return Err(st.broken(&id, broken).await);
    }
    if changed {
        log::info(format_args!("клиент «{}» ({pid}) изменён", new.name));
    }
    if changed || patch.enabled.is_some() {
        st.changed("peer-changed").await;
    }
    Ok(())
}

/// Что сказать роутеру, кроме адреса и сетей; имя несёт каждая команда (B18). `connect` — по присланному
/// `enabled`, даже если запись уже такая: так человек приводит роутер к ней.
fn command(old: &Peer, new: &Peer, enabled: Option<bool>) -> Option<Value> {
    let (key, name) = (old.public_key.as_str(), Some(new.name.as_str()));
    match enabled {
        Some(true) => Some(peer_connect(key, None, name)),
        Some(false) => Some(peer_off(key, name)),
        None => (old.name != new.name).then(|| with_comment(json!({"key": key}), name)),
    }
}

fn replace(data: &mut Data, server: &OwnId, peer: Peer) {
    let peers = data.servers.iter_mut().filter(|s| s.id == *server).flat_map(|s| s.peers.iter_mut());
    for p in peers.filter(|p| p.id == peer.id) {
        *p = peer.clone();
    }
}

/// Набор доступа без сетей удаляемого клиента (B24, B46); `false` — он не изменился.
async fn recount(st: &St, own: &OwnedIface, list: &[IfaceOut], server: &Server, gone: &str) -> Result<bool, Broken> {
    let mut left = server.clone();
    left.peers.retain(|p| p.id != gone);
    let set = acl::permits(&left, list).map_err(Broken::clean)?;
    let same = acl::permits(server, list).is_ok_and(|stands| stands == set);
    if !acl::asked(server) || (same && !st.is_mismatched(&server.id)) {
        return Ok(false);
    }
    let sent = st.core.set_acl(own.id(), &set).await;
    sent.map(|_| true).map_err(|e| Broken { unsure: reached(&e), fail: at(ACL, e) })
}

/// Пира на роутере уже нет (или нет самого интерфейса) — успех: снимается только запись (B19). Набор доступа и маршруты — раньше
/// пира, найденные по метке: без него их уже никто не снял бы (B41).
pub async fn delete(st: St, id: OwnId, pid: String) -> Result<(), Fail> {
    let data = st.store.get();
    let server = data.server(&id)?;
    let peer = server.peer(&pid)?;
    let key = &peer.public_key;
    let list = st.core.ndms_interfaces(true).await?;
    let done = async {
        let mut touched = false;
        if let Some(own) = prove(&list, &data, &id) {
            let present = peer_on(&st.core, &own, key).await.map_err(Broken::clean)?.is_some();
            touched = recount(&st, &own, &list, server, &pid).await?;
            touched |= unroute(&st.core, &own, |comment| comment == label(key)).await.map_err(|b| Broken { unsure: b.unsure || touched, ..b })?;
            if present {
                let req = WriteReq { cmds: vec![forms::peer(&own, peer_no(key))], tolerate: vec!["no input".into()] };
                st.core.ndms_write(&req).await.map_err(|e| Broken { unsure: touched || reached(&e), fail: at("peer", e) })?;
                touched = true;
            }
        }
        let (server, gone) = (id.clone(), pid.clone());
        let recorded = st.record(move |data| {
            for s in data.servers.iter_mut().filter(|s| s.id == server) {
                s.peers.retain(|p| p.id != gone);
            }
        });
        recorded.await.map_err(|fail| Broken { fail, unsure: touched })
    };
    if let Err(broken) = done.await {
        return Err(st.broken(&id, broken).await);
    }
    let name = &peer.name;
    log::info(format_args!("клиент «{name}» ({pid}) удалён"));
    st.changed("peer-deleted").await;
    Ok(())
}

#[cfg(test)]
mod tests;
