//! Туннель ядра на проводе: ответ `GET /api/tunnels` и `core.sock GET /tunnels` (MODULES.md §1)
//! и типы записи `core.json`, общие с ядром. Секретных полей (`privateKey`, `presharedKey`) у
//! типов ответа нет: вернуть их нельзя — держит компилятор.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::check::TunnelCheck;
use crate::guest_tunnel::GuestTunnelId;
use crate::name::{ModuleName, string_serde};

const ID_PREFIX: &str = "t-";
const ID_ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
const ID_LEN: usize = 6;

/// ID туннеля: `t-` и 6 символов base32 (30 бит).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TunnelId(String);

impl TunnelId {
    /// ID из младших 30 бит `v` (6 символов по 5 бит, старший — первым); старшие 2 бита
    /// отбрасываются. Розыгрыш и проверку занятости ведёт ядро.
    pub fn from_u30(mut v: u32) -> TunnelId {
        let mut s = String::with_capacity(ID_PREFIX.len() + ID_LEN);
        s.push_str(ID_PREFIX);
        let mut c = [0u8; ID_LEN];
        for b in c.iter_mut().rev() {
            *b = ID_ALPHABET[(v & 31) as usize];
            v >>= 5;
        }
        s.extend(c.iter().map(|&b| char::from(b)));
        TunnelId(s)
    }
}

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

string_serde!(TunnelId);

/// Туннель ядра либо модуля: там, где ведутся оба. С «:» — модуля.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AnyTunnelId {
    Own(TunnelId),
    Guest(GuestTunnelId),
}

impl From<TunnelId> for AnyTunnelId {
    fn from(id: TunnelId) -> AnyTunnelId {
        AnyTunnelId::Own(id)
    }
}

impl From<GuestTunnelId> for AnyTunnelId {
    fn from(id: GuestTunnelId) -> AnyTunnelId {
        AnyTunnelId::Guest(id)
    }
}

impl fmt::Display for AnyTunnelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AnyTunnelId::Own(id) => id.fmt(f),
            AnyTunnelId::Guest(id) => id.fmt(f),
        }
    }
}

impl FromStr for AnyTunnelId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        if s.contains(':') { s.parse().map(AnyTunnelId::Guest) } else { s.parse().map(AnyTunnelId::Own).map_err(|e: TunnelIdError| e.to_string()) }
    }
}

string_serde!(AnyTunnelId);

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
    /// Открытый ключ, вычисленный ядром из `privateKey`; `None` — ключ в `core.json` негоден.
    /// Не в `interface`: его возвращают в `PUT` как есть.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
    /// Задан ли `presharedKey` пира; самого ключа в ответе нет.
    /// Не в `peer`: по той же причине, что `publicKey`.
    #[serde(default)]
    pub has_preshared_key: bool,
    pub interface: TunnelInterface,
    pub peer: TunnelPeer,
    /// Порт локального реле: пир ходит на `127.0.0.1:<порт>`, `peer.endpoint` — сервер за реле.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_port: Option<u16>,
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
    /// С какого времени интерфейс на связи, секунды Unix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up_since: Option<u64>,
    pub rx: u64,
    pub tx: u64,
    /// Правка не применена.
    pub stale: bool,
    /// MTU в роутере, если его сменили в Keenetic и он не тот, что в `interface`; только `nativewg`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub router_mtu: Option<u16>,
    /// Проверка туннеля (§2, `tunnel.check`).
    pub check: TunnelCheck,
    /// Модуль-создатель (право `tunnels.write`); нет ключа — туннель создан пользователем.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<ModuleName>,
    /// Модуль, принявший туннель пользователя (`POST /tunnels/{id}/adopt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted_by: Option<ModuleName>,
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

/// `reason` при `error`, когда NDMS не отдал ядру список интерфейсов. Отказ не туннеля: ядро
/// вычисляет его на каждый запрос, и следующий ответ бывает уже настоящим.
pub const NDMS_SILENT: &str = "NDMS не отвечает";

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
    use crate::check::{CheckSettings, CheckState};
    use serde_json::Value;

    const EXAMPLE: &str = include_str!("../testdata/tunnel.json");

    // Пример MODULES.md §1, развёрнутый до полного объекта. Мутация: переименовать поле.
    #[test]
    fn tunnel_json_matches_contract_example() {
        let v: Value = serde_json::from_str(EXAMPLE).unwrap();
        let t: Tunnel = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(serde_json::to_value(&t).unwrap(), v);
    }

    // Все необязательные поля пусты: ключи опущены, `link` — `null`; строка целиком держит и
    // порядок ключей. Мутация: снять `skip_serializing_if` у `reason` (или добавить у `link`).
    #[test]
    fn tunnel_json_optionals_none() {
        let t = Tunnel {
            id: TunnelId::from_u30(0),
            name: "n".into(),
            enabled: false,
            backend: Backend::NativeWg,
            default_route: true,
            wan: WanRef::Auto,
            public_key: None,
            has_preshared_key: false,
            interface: TunnelInterface { addresses: vec![], mtu: 1420, dns: vec![], awg: AwgParams::default() },
            peer: TunnelPeer { public_key: "k".into(), endpoint: "e:1".into(), allowed_ips: vec![], persistent_keepalive: None },
            relay_port: None,
            link: None,
            state: TunnelState::Stopped,
            reason: None,
            active_wan: None,
            endpoint: None,
            handshake: None,
            up_since: None,
            rx: 1,
            tx: 2,
            stale: true,
            router_mtu: None,
            check: TunnelCheck { settings: CheckSettings::default(), state: CheckState::Paused, fails: 0, slow: false, failing_since: None, target: "t".into(), last: None, holds: vec![] },
            created_by: None,
            adopted_by: None,
        };
        let want = concat!(
            r#"{"id":"t-aaaaaa","name":"n","enabled":false,"backend":"nativewg","defaultRoute":true,"wan":"auto","#,
            r#""hasPresharedKey":false,"interface":{"addresses":[],"mtu":1420,"dns":[],"awg":{"qlen":0,"jc":0,"jmin":0,"jmax":0,"#,
            r#""s1":0,"s2":0,"s3":0,"s4":0,"h1":"","h2":"","h3":"","h4":""}},"#,
            r#""peer":{"publicKey":"k","endpoint":"e:1","allowedIps":[]},"link":null,"state":"stopped","#,
            r#""rx":1,"tx":2,"stale":true,"check":{"settings":{"enabled":true,"method":"http","target":"","intervalSec":45,"#,
            r#""failThreshold":3,"excludeColos":[]},"state":"paused","fails":0,"target":"t"}}"#
        );
        assert_eq!(serde_json::to_string(&t).unwrap(), want);
        assert_eq!(serde_json::from_str::<Tunnel>(want).unwrap(), t);
        let other = Tunnel { router_mtu: Some(1300), ..t.clone() };
        let want_other = want.replace(r#""stale":true,"#, r#""stale":true,"routerMtu":1300,"#);
        assert_eq!(serde_json::to_string(&other).unwrap(), want_other);
        // Создатель-модуль (задача 8а) — последним ключом; без него форма прежняя.
        let t = Tunnel { created_by: Some("hello".parse().unwrap()), ..t };
        let want = format!("{}{}", want.strip_suffix('}').unwrap(), r#","createdBy":"hello"}"#);
        assert_eq!(serde_json::to_string(&t).unwrap(), want);
        assert_eq!(serde_json::from_str::<Tunnel>(&want).unwrap(), t);
        let t = Tunnel { adopted_by: Some("freevpn".parse().unwrap()), ..t };
        let want = format!("{}{}", want.strip_suffix('}').unwrap(), r#","adoptedBy":"freevpn"}"#);
        assert_eq!(serde_json::to_string(&t).unwrap(), want);
        assert_eq!(serde_json::from_str::<Tunnel>(&want).unwrap(), t);
        // Порт реле (tunnels B40) — ключ `relayPort`; без него ключа нет.
        let t = Tunnel { relay_port: Some(13255), ..t };
        let want = want.replace(r#""link":null"#, r#""relayPort":13255,"link":null"#);
        assert_eq!(serde_json::to_string(&t).unwrap(), want);
        assert_eq!(serde_json::from_str::<Tunnel>(&want).unwrap(), t);
    }

    // Мутация: сдвиг не на 5 бит в `from_u30` → id вне формата или не тот, красный.
    #[test]
    fn tunnel_id_from_u30_is_valid() {
        for (v, s) in [(0, "t-aaaaaa"), (4, "t-aaaaae"), (1 << 5, "t-aaaaba"), (u32::MAX, "t-777777"), (1 << 30, "t-aaaaaa")] {
            let id = TunnelId::from_u30(v);
            assert_eq!(id.to_string(), s);
            assert_eq!(s.parse::<TunnelId>().unwrap(), id);
        }
    }
}
