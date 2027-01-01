//! Сервер из Keenetic под управлением (B33): принять, взять правки роутера в запись, вернуть. Роутеру из них пишет
//! только возврат: уходят строки доступа, которые ставил модуль.

use std::fs::File;

use awgm_net::wgnl::Keys;
use awgm_proto::core::Core;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::keys::{base64, key_bytes, public_key};
use awgm_proto::log;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::{AclSet, BUILTIN_SERVER};
use awgm_proto::tunnel::AwgParams;

use crate::data::{Data, Mode, Nat, Peer, Server};
use crate::ops::create::{new_id, record};
use crate::ops::discard::{unanswered, uncertain};
use crate::ops::peernets::{ACL, settings_of};
use crate::ops::{St, Trail, at, no_random, proved};
use crate::owned::{OwnedIface, prove, server_of, strays};
use crate::seen::{self, unfit};
use crate::{acl, check, keys};

/// Пустой набор: модулю на интерфейсе ничего не нужно.
const NO_ACCESS: AclSet = AclSet { permit: Vec::new(), permit_out: Vec::new() };

pub async fn adopt(st: St, ndms: String) -> Result<OwnId, Fail> {
    let (core, data) = (&st.core, st.store.get());
    let list = core.ndms_interfaces(true).await?;
    for id in strays(&list, &data) {
        disown(core, id).await;
    }
    let iface = list.iter().find(|i| i.id == ndms).ok_or_else(|| Fail::common(Code::NotFound, format!("{ndms} на роутере нет")))?;
    // До ядра: отказ ниже забывает принятое, а живого сервера он касаться не должен.
    if server_of(iface).is_some_and(|id| data.server(&id).is_ok()) {
        return Err(Fail::common(Code::Conflict, format!("{ndms} уже под управлением панели")));
    }
    let id = new_id(&data, &mut File::open("/dev/urandom").map_err(no_random)?)?;
    let made = match core.ndms_adopt_iface(&ndms, &id).await {
        Ok(made) => made,
        Err(e) => {
            if uncertain(&e) {
                unadopt(core, &ndms).await;
            }
            return Err(at("adopt", e));
        }
    };
    let name = if iface.description.trim().is_empty() { &ndms } else { iface.description.trim() };
    let blank = blank(&id, name);
    let done = async {
        let server = collect(&st, &data, &OwnedIface::created(&made), &made.kernel, &iface.description, blank).await?;
        record(&st, server, made, true).await
    };
    if let Err(fail) = done.await {
        unadopt(core, &ndms).await;
        return Err(fail);
    }
    log::info(format_args!("сервер «{name}» ({id}) принят из Keenetic: {ndms}"));
    st.changed("adopted").await;
    Ok(id)
}

/// Запись — по роутеру: правка в Keenetic остаётся.
pub async fn take(st: St, id: OwnId) -> Result<(), Fail> {
    let data = st.store.get();
    let old = adopted(&data, &id)?.clone();
    let list = st.core.ndms_interfaces(true).await?;
    let own = proved(&list, &data, &id)?;
    let description = list.iter().find(|i| i.id == own.id()).map(|i| i.description.as_str()).unwrap_or_default();
    let dev = data.owned.get(&id).map(|o| o.link.kernel.clone()).unwrap_or_default();
    let new = collect(&st, &data, &own, &dev, description, old).await?;
    let name = new.name.clone();
    st.record(move |data| {
        data.mismatched.remove(&new.id);
        data.servers.iter_mut().filter(|s| s.id == new.id).for_each(|s| *s = new.clone());
    })
    .await?;
    st.marks().remove(&id);
    log::info(format_args!("сервер «{name}» ({id}): запись взята из Keenetic"));
    st.changed("taken").await;
    Ok(())
}

/// Вернуть Keenetic: сервер уходит из панели, на роутере остаётся как есть, без строк доступа модуля.
pub async fn release(st: St, id: OwnId) -> Result<(), Fail> {
    let data = st.store.get();
    let server = adopted(&data, &id)?;
    let list = st.core.ndms_interfaces(true).await?;
    // Раньше записи: забытый доступ остался бы открытым, а панель показала бы его выключенным. Строки могла оставить и
    // не дошедшая до записи правка.
    if let Some(own) = prove(&list, &data, &id).filter(|_| acl::asked(server) || st.is_mismatched(&id)) {
        let mut trail = Trail::default();
        if let Err(fail) = trail.note(ACL, st.core.set_acl(own.id(), &NO_ACCESS).await) {
            return Err(st.halted(&id, trail, fail).await);
        }
    }
    // Запись — раньше ядра: после обрыва принятое без записи забудет запуск, а запись без принятого показала бы
    // сервер в обоих списках.
    st.forget(&id).await?;
    if let Some(ndms) = data.owned.get(&id).map(|o| &o.link.ndms) {
        // Номер из записи с другого роутера бывает занят другим сервером модуля.
        let others = list.iter().any(|i| i.id == *ndms && server_of(i).is_some_and(|o| o != id));
        if !others {
            unadopt(&st.core, ndms).await;
        }
    }
    log::info(format_args!("сервер «{}» ({id}) возвращён Keenetic", server.name));
    st.changed("released").await;
    Ok(())
}

/// Принятое без записи (B33): снять строки доступа модуля — их оставляет сброс настроек — и забыть. `false` — роутер
/// молчал, повтор по следующему событию.
pub async fn disown(core: &Core, ndms: &str) -> bool {
    if let Err(e) = core.set_acl(ndms, &NO_ACCESS).await {
        log::warn(format_args!("{ndms}: строки доступа не сняты, принятие не отменено: {e}"));
        return !unanswered(&e);
    }
    unadopt(core, ndms).await;
    true
}

/// Ядро больше не числит интерфейс за модулем. Не вышло — забудет следующий запуск.
pub async fn unadopt(core: &Core, ndms: &str) {
    if let Err(e) = core.ndms_forget_iface(ndms).await {
        log::warn(format_args!("{ndms}: принятие не отменено: {e}"));
    }
}

fn adopted<'a>(data: &'a Data, id: &OwnId) -> Result<&'a Server, Fail> {
    let server = data.server(id)?;
    if data.is_adopted(id) {
        return Ok(server);
    }
    Err(Fail::module(409, "awgserver.not_adopted", "сервер завела панель, а не Keenetic"))
}

/// Запись, которую целиком заполнит [`collect`].
fn blank(id: &OwnId, name: &str) -> Server {
    Server {
        id: id.clone(),
        name: name.to_owned(),
        mode: Mode::Wireguard,
        address: [0, 0, 0, 0].into(),
        prefix: 0,
        port: 0,
        mtu: 0,
        private_key: String::new(),
        public_key: String::new(),
        asc: AwgParams::default(),
        endpoint_host: None,
        dns: Vec::new(),
        nat: Nat::None,
        lan_segments: Vec::new(),
        clients_access: false,
        policy: None,
        peers: Vec::new(),
    }
}

/// Запись по роутеру; `old` — чего он не знает: адрес для клиентов, DNS, доступ, ключи клиентов. Имя встроенного живёт
/// только в панели. Закрытый ключ и PSK настройки роутера не отдают — они читаются у самого интерфейса; выключенный
/// клиент там не виден, и его PSK остаётся из записи.
async fn collect(st: &St, data: &Data, own: &OwnedIface, dev: &str, description: &str, old: Server) -> Result<Server, Fail> {
    let now = seen::read(&settings_of(&st.core, own).await?)?;
    let bound = st.core.ndms_egress(own.id()).await.map_err(|e| at("egress", e))?;
    let secrets = st.live.keys(dev).await;
    let unread = |whose: &str| unfit(format!("{whose} не прочитан: включите его в Keenetic и повторите"));

    let (private_key, public_key) = match secrets.as_ref().and_then(|k| k.private) {
        Some(key) => (base64(&key), base64(&public_key(key))),
        None if old.private_key.is_empty() => return Err(unread("ключ сервера")),
        None => (old.private_key, old.public_key),
    };
    let mut random = File::open("/dev/urandom").map_err(no_random)?;
    let mut peers: Vec<Peer> = Vec::new();
    for p in now.peers {
        let known = old.peers.iter().find(|o| o.public_key == p.key);
        let preshared_key = match secrets.as_ref().and_then(|k| psk(k, &p.key)) {
            Some(psk) => psk.map(|key| base64(&key)),
            None => known.ok_or_else(|| unread(&format!("PSK клиента «{}»", p.name)))?.preshared_key.clone(),
        };
        let taken = |id: &str| peers.iter().chain(&old.peers).any(|o| o.id == id);
        let id = match known {
            Some(known) => known.id.clone(),
            None => keys::id("p", &mut random, taken).map_err(no_random)?,
        };
        peers.push(Peer {
            id,
            name: p.name,
            public_key: p.key,
            private_key: known.and_then(|k| k.private_key.clone()),
            preshared_key,
            address: p.address,
            enabled: p.enabled,
            dns: known.map(|k| k.dns.clone()).unwrap_or_default(),
            allowed_ips: known.map(|k| k.allowed_ips.clone()).unwrap_or_default(),
            remote_subnets: p.subnets,
            signature: known.and_then(|k| k.signature.clone()),
        });
    }
    let renamed = Some(description.trim()).filter(|d| !d.is_empty() && *d != BUILTIN_SERVER);
    let server = Server {
        name: renamed.map_or(old.name, str::to_owned),
        mode: now.mode,
        address: now.address,
        prefix: now.prefix,
        port: now.port,
        mtu: now.mtu,
        private_key,
        public_key,
        asc: now.asc,
        nat: match bound {
            _ if bound.nat => Nat::Full,
            _ if bound.r#static.is_empty() => Nat::None,
            _ => Nat::InternetOnly,
        },
        policy: bound.policy,
        peers,
        ..old
    };
    check::server(&server, &data.servers, &[]).map_err(|e| unfit(e.1.message))?;
    Ok(server)
}

/// `None` — клиента у интерфейса нет; `Some(None)` — PSK не задан.
fn psk(all: &Keys, key: &str) -> Option<Option<[u8; 32]>> {
    let key = key_bytes(key)?;
    all.peers.iter().find(|p| p.public_key == key).map(|p| p.preshared)
}

#[cfg(test)]
mod tests;
