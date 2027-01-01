//! Создание сервера (B8–B12).

use std::fs::File;
use std::io::Read;
use std::net::Ipv4Addr;

use awgm_proto::asc::read;
use awgm_proto::core::{Core, CoreError};
use awgm_proto::fail::Fail;
use awgm_proto::log;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::{CreateIface, CreatedIface, IfaceClass};
use awgm_proto::tunnel::TunnelLink;
use serde::Deserialize;

use crate::data::{Awg, Data, Mode, Nat, Owned, Server};
use crate::forms::Stands;
use crate::occupied::{self, Editing};
use crate::ops::discard::{discard, uncertain};
use crate::ops::peernets::settings_of;
use crate::ops::{St, at, no_random, without_secrets, write};
use crate::owned::{OwnedIface, of_server, orphans};
use crate::{ascgen, check, forms, keys};

const MTU: u16 = 1376;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewServer {
    name: String,
    mode: Awg,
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
        let endpoint_host = check::stored_host(self.endpoint_host)?;
        let dns = check::ips(&self.dns)?;
        let (private_key, public_key) = keys::pair(random).map_err(no_random)?;
        Ok(Server {
            id: new_id(data, random)?,
            name: self.name.trim().to_owned(),
            mode: Mode::Awg(self.mode),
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
            clients_access: false,
            policy: None,
            peers: Vec::new(),
        })
    }
}

pub fn new_id(data: &Data, random: &mut impl Read) -> Result<OwnId, Fail> {
    let taken = |id: &str| data.servers.iter().any(|s| s.id.to_string() == id);
    Ok(keys::id("s", random, taken).map_err(no_random)?.parse().expect("буквы и цифры"))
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
    let busy = occupied::read(core, &ifaces, &data, Editing::Create).await?;
    let mut random = File::open("/dev/urandom").map_err(no_random)?;
    let server = new.record(&data, &mut random)?;
    check::server(&server, &data.servers, &busy)?;
    check::port(&server, &data.servers, &core.ndms_wireguard().await?, None)?;

    let (id, name) = (server.id.clone(), server.name.clone());
    let made = CreateIface { class: IfaceClass::Wireguard, own_id: id.clone(), description: server.name.clone() };
    let made = match core.ndms_create_iface(&made).await {
        Ok(made) => made,
        Err(e) => return Err(not_made(core, &id, e).await),
    };
    let own = OwnedIface::created(&made);
    let done = async {
        configure(core, &own, &server).await?;
        record(&st, server, made, false).await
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

/// Приписка к созданию без ответа: интерфейса без метки модуль не найдёт.
pub const MAYBE_LEFT: &str = ". Интерфейс мог остаться: проверьте список WireGuard в веб-интерфейсе Keenetic";

/// Ядро не ответило номером интерфейса. С нашей меткой он мог остаться — снимаем; без метки снять нельзя,
/// скажем человеку.
async fn not_made(core: &Core, id: &OwnId, refusal: CoreError) -> Fail {
    let maybe = uncertain(&refusal);
    let left = of_server(&core.ndms_interfaces(true).await.unwrap_or_default(), id);
    let mut fail = at("interface", refusal);
    for own in &left {
        if discard(core, own).await.is_err() {
            fail.1.message += &left_behind(own);
        }
    }
    if maybe && left.is_empty() {
        fail.1.message += MAYBE_LEFT;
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
    let secrets = [s.private_key.as_str(), &s.asc.header_protection_key];
    write(core, "settings", forms::settings(own, &Stands::default(), s)).await.map_err(|e| without_secrets(e, &secrets))?;
    write(core, "nat", vec![forms::nat(own)]).await?;
    write(core, "up", vec![forms::up(own, true)]).await?;
    let hint = if matches!(s.mode, Mode::Awg(Awg::V31)) { ". Выберите режим 2.0: прошивка могла не знать параметров 3.1" } else { "" };
    asc_applied(core, own, s, hint).await.map_err(|e| e.at_field("mode"))
}

/// Сверка маскировки (B12): прошивка принимает непонятое ею молча, и сервер без обфускации выглядел бы
/// настоящим. Серверу без маскировки сверять нечего. `hint` — совет к отказу.
pub async fn asc_applied(core: &Core, own: &OwnedIface, s: &Server, hint: &str) -> Result<(), Fail> {
    if matches!(s.mode, Mode::Wireguard) {
        return Ok(());
    }
    let not = |why: &str| at("asc", Fail::module(502, "awgserver.asc_not_applied", format!("роутер не применил параметры AmneziaWG: {why}")));
    let settings = settings_of(core, own).await.map_err(|e| not(&e.1.message))?;
    let stands = read::asc(settings.pointer("/wireguard/asc")).map_err(|e| not(&format!("{e}{hint}")))?;
    if Some(stands) == Stands::of(s).asc { Ok(()) } else { Err(not(&format!("в настройках стоят другие{hint}"))) }
}

pub async fn record(st: &St, server: Server, made: CreatedIface, adopted: bool) -> Result<(), Fail> {
    let owned = Owned { link: TunnelLink { ndms: made.id, kernel: made.kernel }, static_nat: Vec::new(), adopted };
    st.record(move |data| {
        data.owned.insert(server.id.clone(), owned);
        data.servers.push(server);
    })
    .await
}

#[cfg(test)]
mod tests;
