//! Файл данных (BEHAVIOR.md B1): полное намерение о серверах и то, что заведено на роутере.
//! Неизвестное поле на любой глубине — отказ старта. У типов нет `Debug`: в них ключи (B7).

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;

use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::name::OwnId;
use awgm_proto::tunnel::{AwgParams, TunnelLink};
use serde::{Deserialize, Serialize};

/// Версия схемы файла; совпадает с `schema` манифеста.
pub const SCHEMA: u32 = 1;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Data {
    /// Сверяет `awgm_store::load`; правке недоступна.
    schema: u32,
    pub servers: Vec<Server>,
    /// По id сервера: что модуль завёл на роутере (L7: владение этим не доказывается).
    pub owned: BTreeMap<OwnId, Owned>,
    /// Серверы, у которых правка прошла частично (B25), и что она успела поставить.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mismatched: BTreeMap<OwnId, Tried>,
}

impl Data {
    /// Запись по id; `Err` — отказ 404.
    pub fn server(&self, id: &OwnId) -> Result<&Server, Fail> {
        self.servers.iter().find(|s| s.id == *id).ok_or_else(|| Fail::common(Code::NotFound, format!("сервера {id} нет")))
    }

    pub fn is_adopted(&self, id: &OwnId) -> bool {
        self.owned.get(id).is_some_and(|o| o.adopted)
    }

    /// Сервера и всего, что о нём помнилось, больше нет.
    pub fn forget(&mut self, id: &OwnId) {
        self.servers.retain(|s| s.id != *id);
        self.owned.remove(id);
        self.mismatched.remove(id);
    }
}

/// Записи совпадают целиком; у типов с ключами нет `PartialEq` и `Debug`.
pub fn same<T: Serialize>(a: &T, b: &T) -> bool {
    serde_json::to_value(a).ok() == serde_json::to_value(b).ok()
}

impl Default for Data {
    fn default() -> Data {
        Data { schema: SCHEMA, servers: Vec::new(), owned: BTreeMap::new(), mismatched: BTreeMap::new() }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Server {
    /// `s-…`; он же `ownId` метки интерфейса (B2).
    pub id: OwnId,
    pub name: String,
    pub mode: Mode,
    pub address: Ipv4Addr,
    pub prefix: u8,
    pub port: u16,
    pub mtu: u16,
    pub private_key: String,
    pub public_key: String,
    pub asc: AwgParams,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_host: Option<String>,
    pub dns: Vec<String>,
    pub nat: Nat,
    pub lan_segments: Vec<String>,
    /// Из домашних сетей — к клиентам и сетям за ними, и клиентам друг к другу (B46).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clients_access: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    pub peers: Vec<Peer>,
}

impl Server {
    /// Клиент по id; `Err` — отказ 404.
    pub fn peer(&self, id: &str) -> Result<&Peer, Fail> {
        self.peers.iter().find(|p| p.id == id).ok_or_else(|| Fail::common(Code::NotFound, format!("клиента {id} нет")))
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Обычный WireGuard: только у принятых (B33).
    Wireguard,
    #[serde(untagged)]
    Awg(Awg),
}

/// Режим с маскировкой: других модуль не заводит (B11).
#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum Awg {
    #[serde(rename = "2.0")]
    V2,
    #[serde(rename = "3.1")]
    V31,
}

/// Отказ ручек маскировки серверу без неё.
pub fn no_masking() -> Fail {
    Fail::module(409, "awgserver.no_masking", "сервер без маскировки: это обычный WireGuard")
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Nat {
    Full,
    InternetOnly,
    None,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub public_key: String,
    /// Нет у принятых пиров (B28).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preshared_key: Option<String>,
    pub address: Ipv4Addr,
    pub enabled: bool,
    pub dns: Vec<String>,
    pub allowed_ips: Vec<String>,
    /// Сети за клиентом (B38).
    pub remote_subnets: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<Signature>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signature {
    pub profile: String,
    pub i1: String,
    pub i2: String,
    pub i3: String,
    pub i4: String,
    pub i5: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Owned {
    pub link: TunnelLink,
    /// Выходы, на которые static NAT поставил или вот-вот поставит модуль (B23): записаны раньше команды, уходят
    /// после подтверждённого снятия.
    pub static_nat: Vec<String>,
    /// Принят из Keenetic (B33): метки на интерфейсе нет, заводил его человек.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub adopted: bool,
}

/// Что модуль ставил на роутер правкой, которая до записи не дошла: своё от поставленного человеком отличает
/// только это.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tried {
    /// Интерфейс заведён «Восстановить» и до конца не доведён: привязки его номера — не человека.
    pub made: bool,
    pub nat: bool,
    pub policy: bool,
    /// Публичные ключи клиентов, которых не удалось снять.
    pub peers: BTreeSet<String>,
}
