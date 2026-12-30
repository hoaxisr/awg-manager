//! Файл данных (BEHAVIOR.md, «Данные»): параметры движка по туннелям и то, какой файл движка в ходу.
//! Сервера и порта здесь нет — их хранит ядро. У `Params` нет `Debug`: в нём ключ (B65).

use std::collections::BTreeMap;
use std::path::PathBuf;

use awgm_proto::tunnel::TunnelId;
use serde::{Deserialize, Serialize};

/// Версия схемы файла; совпадает с `schema` манифеста.
pub const SCHEMA: u32 = 1;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Data {
    /// Сверяет `awgm_store::load`; правке недоступна.
    schema: u32,
    pub tunnels: BTreeMap<TunnelId, Params>,
    pub owned: Owned,
}

impl Default for Data {
    fn default() -> Data {
        Data { schema: SCHEMA, tunnels: BTreeMap::new(), owned: Owned::default() }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Owned {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<OwnedEngine>,
}

/// Файл движка, на котором работают процессы (B7).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnedEngine {
    pub version: String,
    pub sha256: String,
    pub path: PathBuf,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Params {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub masking: Option<Masking>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_timeout: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_timeout: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_dummy: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub obfuscate_bytes: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_pt: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_ssrc: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_clock: Option<u16>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Masking {
    Stun,
    Media,
    Auto,
    None,
}

impl Masking {
    pub const ALL: [Masking; 4] = [Masking::Stun, Masking::Media, Masking::Auto, Masking::None];

    /// Как пишет движок — и в файле данных, и в его конфиге.
    pub fn as_str(self) -> &'static str {
        match self {
            Masking::Stun => "STUN",
            Masking::Media => "MEDIA",
            Masking::Auto => "AUTO",
            Masking::None => "NONE",
        }
    }
}
