//! Создание сервера (B8–B12).

use std::fs::File;
use std::io::{self, Read};
use std::net::Ipv4Addr;

use awgm_proto::asc::{self, read};
use awgm_proto::core::{Core, CoreError};
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::log;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::{CreateIface, CreatedIface, IfaceClass};
use awgm_proto::tunnel::TunnelLink;
use serde::Deserialize;

use crate::data::{Data, Mode, Nat, Owned, Server};
use crate::occupied::{Editing, occupied};
use crate::ops::{St, at, discard, write};
use crate::owned::{OwnedIface, labeled, orphans};
use crate::{ascgen, check, forms, keys};

const MTU: u16 = 1376;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewServer {
    name: String,
    mode: Mode,
    address: Ipv4Addr,
    prefix: u8,
    port: u16,
    #[serde(default = "mtu")]
    mtu: u16,
    #[serde(default)]
    endpoint_host: Option<String>,
    #[serde(default)]
    dns: Vec<String>,
}

fn mtu() -> u16 {
    MTU
}

impl NewServer {
    /// Полная запись: id, ключи и маскировка — из `random`, адреса — в каноническом виде.
    fn record(self, data: &Data, random: &mut impl Read) -> Result<Server, Fail> {
        let endpoint_host = self.endpoint_host.filter(|h| !h.trim().is_empty()).map(|h| check::host(&h)).transpose()?;
        let dns = check::ips(&self.dns)?;
        let (private_key, public_key) = keys::pair(random).map_err(no_random)?;
        Ok(Server {
            id: new_id(data, random).map_err(no_random)?,
            name: self.name.trim().to_owned(),
            mode: self.mode,
            address: self.address,
            prefix: self.prefix,
            port: self.port,
            mtu: self.mtu,
            private_key,
            public_key,
            asc: ascgen::generate(self.mode, random).map_err(no_random)?,
            endpoint_host,
            dns,
            nat: Nat::Full,
            lan_segments: Vec::new(),
            policy: None,
            peers: Vec::new(),
        })
    }
}

fn no_random(e: io::Error) -> Fail {
    Fail::common(Code::Internal, format!("/dev/urandom: {e}"))
}

/// `s-` и 32 случайных бита: id, которого нет в записях (B2).
fn new_id(data: &Data, random: &mut impl Read) -> io::Result<OwnId> {
    loop {
        let mut bits = [0; 4];
        random.read_exact(&mut bits)?;
        let id: OwnId = format!("s-{:08x}", u32::from_le_bytes(bits)).parse().expect("буквы и цифры");
        if data.servers.iter().all(|s| s.id != id) {
            return Ok(id);
        }
    }
}

pub async fn create(st: St, new: NewServer) -> Result<OwnId, Fail> {
    let core = &st.core;
    let data = st.store.get();
    let mut ifaces = core.ndms_interfaces(true).await?;
    // Остаток прошлого создания занял бы ту же подсеть.
    for orphan in orphans(&ifaces, &data) {
        if discard(core, &orphan).await.is_ok() {
            ifaces.retain(|i| i.id != orphan.id());
        }
    }
    let (routes, statics) = (core.ndms_rci("show/ip/route").await, core.ndms_rci("ip/route").await);
    let busy = occupied(routes, statics, &ifaces, &data, Editing::Create)?;
    let mut random = File::open("/dev/urandom").map_err(no_random)?;
    let server = new.record(&data, &mut random)?;
    check::server(&server, &data.servers, &busy)?;

    let (id, name) = (server.id.clone(), server.name.clone());
    let made = CreateIface { class: IfaceClass::Wireguard, own_id: id.clone(), description: server.name.clone() };
    let made = match core.ndms_create_iface(&made).await {
        Ok(made) => made,
        Err(e) => return Err(not_made(core, &id, e).await),
    };
    let own = OwnedIface::created(&made);
    let done = async {
        configure(core, &own, &server).await?;
        record(&st, server, made).await
    };
    if let Err(mut e) = done.await {
        if discard(core, &own).await.is_err() {
            e.1.message += &left_behind(&own);
        }
        return Err(e);
    }
    log::info(format_args!("сервер «{name}» ({id}) создан: {}", own.id()));
    st.changed("created").await;
    Ok(id)
}

/// Ядро не ответило номером интерфейса. С нашей меткой он мог остаться — снимаем; без метки снять нельзя,
/// скажем человеку.
async fn not_made(core: &Core, id: &OwnId, refusal: CoreError) -> Fail {
    let maybe = !matches!(&refusal, CoreError::Api { status, .. } if !matches!(status, 500 | 504));
    let left = labeled(&core.ndms_interfaces(true).await.unwrap_or_default(), id);
    let mut fail = at("interface", refusal);
    for own in &left {
        if discard(core, own).await.is_err() {
            fail.1.message += &left_behind(own);
        }
    }
    if maybe && left.is_empty() {
        fail.1.message += ". Интерфейс мог остаться: проверьте список WireGuard в веб-интерфейсе Keenetic";
    }
    fail
}

/// Приписка к отказу: откат не удался, и сервер без записи остался работать.
fn left_behind(own: &OwnedIface) -> String {
    format!(
        ". Убрать созданное не удалось: {} мог остаться на роутере включённым. Модуль снимет его при следующем создании сервера \
         или запуске; можно удалить его и в веб-интерфейсе Keenetic",
        own.id()
    )
}

async fn configure(core: &Core, own: &OwnedIface, s: &Server) -> Result<(), Fail> {
    write(core, "settings", forms::settings(own, s)).await.map_err(|e| without_secrets(e, s))?;
    write(core, "nat", vec![forms::nat(own)]).await?;
    write(core, "up", vec![forms::up(own, true)]).await?;
    asc_applied(core, own, s).await
}

/// Сверка маскировки (B12): прошивка принимает непонятое ею молча, и сервер без обфускации выглядел бы
/// настоящим.
async fn asc_applied(core: &Core, own: &OwnedIface, s: &Server) -> Result<(), Fail> {
    let hint = if matches!(s.mode, Mode::V31) { ". Выберите режим 2.0: прошивка могла не знать параметров 3.1" } else { "" };
    let not = |why: &str| at("asc", Fail::module(502, "awgserver.asc_not_applied", format!("роутер не применил параметры AmneziaWG: {why}")));
    let settings = core.ndms_rci(&format!("show/rc/interface/{}", own.id())).await.map_err(|e| not(&e.to_string()))?;
    let stands = read::asc(settings.pointer("/wireguard/asc")).map_err(|e| not(&format!("{e}{hint}")))?;
    let sent = read::asc(asc::body(&s.asc).as_ref()).map_err(|e| not(&e))?;
    if stands == sent { Ok(()) } else { Err(not(&format!("в настройках стоят другие{hint}"))) }
}

async fn record(st: &St, server: Server, made: CreatedIface) -> Result<(), Fail> {
    let owned = Owned { link: TunnelLink { ndms: made.id, kernel: made.kernel }, static_nat: Vec::new() };
    st.record(move |data| {
        data.owned.insert(server.id.clone(), owned);
        data.servers.push(server);
    })
    .await
}

/// NDMS в отказе цитирует значение, а в настройках есть ключи (B7).
fn without_secrets(fail: Fail, s: &Server) -> Fail {
    let clean = |text: String| {
        let secrets = [&s.private_key, &s.asc.header_protection_key].into_iter().filter(|k| !k.is_empty());
        secrets.fold(text, |text, key| text.replace(key.as_str(), "<ключ>"))
    };
    let Fail(status, mut body) = fail;
    body.message = clean(body.message);
    // В base64 и в замене нет знаков, которые JSON экранирует: разбор возвращает то же дерево.
    body.details = body.details.map(|d| clean(d.to_string()).parse().expect("JSON остался JSON"));
    Fail(status, body)
}

#[cfg(test)]
mod tests;
