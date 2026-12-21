//! Туннель ядра на проводе: ответ `GET /api/tunnels` и `core.sock GET /tunnels` (MODULES.md §1)
//! и типы записи `core.json`, общие с ядром. Секретных полей (`privateKey`, `presharedKey`) у
//! типов ответа нет: вернуть их нельзя — держит компилятор.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub const ID_PREFIX: &str = "t-";
pub const ID_ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
pub const ID_LEN: usize = 6;

/// ID туннеля: `t-` и 6 символов base32 (30 бит).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TunnelId(String);

/// Строка — не ID туннеля.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelIdError(String);

impl fmt::Display for TunnelIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "id туннеля {:?}", self.0)
    }
}

impl std::error::Error for TunnelIdError {}

impl FromStr for TunnelId {
    type Err = TunnelIdError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.strip_prefix(ID_PREFIX) {
            Some(r) if r.len() == ID_LEN && r.bytes().all(|c| ID_ALPHABET.contains(&c)) => Ok(TunnelId(s.to_owned())),
            _ => Err(TunnelIdError(s.to_owned())),
        }
    }
}

impl fmt::Display for TunnelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for TunnelId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for TunnelId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?.parse().map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    Kernel,
    NativeWg,
}

/// Через что идёт туннель. `Iface` — id NDMS (Q12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WanRef {
    Auto,
    Iface(String),
    Tunnel(TunnelId),
}

/// Параметры AmneziaWG; имена JSON — как `storage.AWGObfuscation` Go 2.x.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AwgParams {
    pub qlen: u32,
    pub jc: u32,
    pub jmin: u32,
    pub jmax: u32,
    pub s1: u32,
    pub s2: u32,
    pub s3: u32,
    pub s4: u32,
    pub h1: String,
    pub h2: String,
    pub h3: String,
    pub h4: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub i1: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub i2: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub i3: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub i4: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub i5: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub header_protection_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content_padding_addition: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rekey_after_time: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rekey_timeout: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reject_after_time: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub keepalive_timeout: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub max_handshake_attempts: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub random_trailers: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disable_cookies: bool,
}

/// Туннель в ответе API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Tunnel {
    pub id: TunnelId,
    pub name: String,
    pub enabled: bool,
    pub backend: Backend,
    pub default_route: bool,
    pub wan: WanRef,
    pub interface: TunnelInterface,
    pub peer: TunnelPeer,
    /// `null`, пока объекта в системе нет.
    pub link: Option<TunnelLink>,
    pub state: TunnelState,
    /// Причина состояния `error`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_wan: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<SocketAddr>,
    /// Последнее рукопожатие, секунды Unix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handshake: Option<u64>,
    pub rx: u64,
    pub tx: u64,
    /// Правка не применена.
    pub stale: bool,
}

/// Интерфейс без `privateKey`; поля — как у тела правки.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TunnelInterface {
    pub addresses: Vec<String>,
    pub mtu: u16,
    pub dns: Vec<IpAddr>,
    pub awg: AwgParams,
}

/// Пир без `presharedKey`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TunnelPeer {
    pub public_key: String,
    pub endpoint: String,
    pub allowed_ips: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persistent_keepalive: Option<String>,
}

/// Объект в системе: запись NDMS и устройство ядра.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TunnelLink {
    pub ndms: String,
    pub kernel: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TunnelState {
    Stopped,
    Starting,
    Running,
    External,
    Error,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const EXAMPLE: &str = include_str!("../testdata/tunnel.json");

    // Пример MODULES.md §1, развёрнутый до полного объекта. Мутация: переименовать поле.
    #[test]
    fn tunnel_json_matches_contract_example() {
        let v: Value = serde_json::from_str(EXAMPLE).unwrap();
        let t: Tunnel = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(serde_json::to_value(&t).unwrap(), v);
    }
}
