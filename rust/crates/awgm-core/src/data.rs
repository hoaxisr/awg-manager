use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::num::NonZeroU16;
use std::ops::RangeInclusive;

use awgm_proto::name::ModuleName;
use awgm_proto::tunnel::TunnelId;
use serde::de::Error;
use serde::{Deserialize, Deserializer, Serialize};

use crate::module::ports::{PortClaim, PortKey};
use crate::module::publications::Published;
use crate::ndms::adopt;
use crate::tunnel::guest;
use crate::tunnel::probe::DEFAULT_URL;
use crate::tunnel::record::Records;

mod backup;
pub use backup::CoreBackup;

/// Версия схемы `core.json`. Смена формата без миграции = отказ загрузки (storage B6).
pub const CORE_SCHEMA: u32 = 1;

/// Содержимое `core.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoreData {
    // Приватное и без сеттера: мутатор `update` не может сменить схему — держит компилятор.
    schema: u32,
    /// Настройки по умолчанию не пишутся: файл без них остаётся прежним.
    #[serde(default, skip_serializing_if = "Settings::is_default")]
    pub settings: Settings,
    /// Где слушает панель. По умолчанию не пишется.
    #[serde(default, skip_serializing_if = "Listen::is_default")]
    pub listen: Listen,
    #[serde(default)]
    pub tunnels: Records,
    /// Туннели модулей (`tunnel/guest`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", rename = "guestTunnels")]
    pub guest_tunnels: guest::record::Records,
    /// Группа взаимоисключения → модуль с правом (`module/exclusive.rs`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub exclusive: BTreeMap<String, ModuleName>,
    /// Принятые модулями интерфейсы (`ndms/adopt.rs`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub adopted: adopt::Records,
    /// Порт на WAN → заявка модуля (`module/ports.rs`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ports: BTreeMap<PortKey, PortClaim>,
    /// Публикации KeenDNS: заявки модулей и свои записи (`module/publications.rs`).
    #[serde(default, skip_serializing_if = "Published::is_empty")]
    pub publications: Published,
    /// Модули, у которых восстановление внешних файлов оборвалось посреди (`module/unrestored.rs`).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub restoring: BTreeSet<ModuleName>,
}

impl Default for CoreData {
    fn default() -> Self {
        Self { schema: CORE_SCHEMA, settings: Settings::default(), listen: Listen::default(), tunnels: Records::default(), guest_tunnels: BTreeMap::new(), exclusive: BTreeMap::new(), adopted: BTreeMap::new(), ports: BTreeMap::new(), publications: Published::default(), restoring: BTreeSet::new() }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    pub auth: AuthSettings,
    #[serde(skip_serializing_if = "ChecksSettings::is_default")]
    pub checks: ChecksSettings,
    #[serde(skip_serializing_if = "UpdatesSettings::is_default")]
    pub updates: UpdatesSettings,
}

impl Settings {
    fn is_default(&self) -> bool {
        *self == Settings::default()
    }
}

/// Проверка связи туннелей.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ChecksSettings {
    /// Общий адрес: для туннелей без своего (pingcheck B7).
    pub url: String,
}

impl Default for ChecksSettings {
    fn default() -> Self {
        Self { url: DEFAULT_URL.to_owned() }
    }
}

impl ChecksSettings {
    fn is_default(&self) -> bool {
        self.url == DEFAULT_URL
    }
}

/// Обновления. Канала здесь нет: он — адрес в `awgm.conf` (`update/feed`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct UpdatesSettings {
    /// Туннель, через который качать (`update/via`); его могли с тех пор удалить. `None` — напрямую.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<TunnelId>,
}

impl UpdatesSettings {
    fn is_default(&self) -> bool {
        self.via.is_none()
    }
}

/// Пределы срока сессии (B6). Правка проверяет их сама: значение вне пределов `core.json` потом не
/// прочитает.
pub const SESSION_TTL_HOURS: RangeInclusive<u16> = 1..=720;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default, rename_all = "camelCase")]
pub struct AuthSettings {
    #[serde(deserialize_with = "ttl_hours")]
    pub session_ttl_hours: u16,
    /// sha256 ключа API, hex; нет — ключ не выпущен.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key_hash: Option<String>,
}

impl Default for AuthSettings {
    fn default() -> Self {
        Self { session_ttl_hours: 24, api_key_hash: None }
    }
}

/// Вручную: хэш ключа не печатается.
impl fmt::Debug for AuthSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthSettings").field("session_ttl_hours", &self.session_ttl_hours).field("api_key", &self.api_key_hash.is_some()).finish()
    }
}

/// serde пути поля не даёт, а файл правят и руками: путь — в тексте отказа.
pub(crate) fn ttl_hours<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    let at = |e: &dyn fmt::Display| D::Error::custom(format_args!("settings.auth.sessionTtlHours: {e}"));
    let v = u16::deserialize(d).map_err(|e| at(&e))?;
    if SESSION_TTL_HOURS.contains(&v) { Ok(v) } else { Err(at(&format_args!("{v} вне {}…{}", SESSION_TTL_HOURS.start(), SESSION_TTL_HOURS.end()))) }
}

/// Порт панели и интерфейсы — по id NDMS; `127.0.0.1` слушается и без них.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default, rename_all = "camelCase")]
pub struct Listen {
    #[serde(deserialize_with = "listen_port")]
    pub port: NonZeroU16,
    #[serde(deserialize_with = "listen_interfaces")]
    pub interfaces: Vec<String>,
}

impl Default for Listen {
    fn default() -> Self {
        Self { port: const { NonZeroU16::new(2222).unwrap() }, interfaces: vec!["Bridge0".to_owned()] }
    }
}

impl Listen {
    fn is_default(&self) -> bool {
        *self == Listen::default()
    }
}

fn listen_port<'de, D: Deserializer<'de>>(d: D) -> Result<NonZeroU16, D::Error> {
    NonZeroU16::deserialize(d).map_err(|e| D::Error::custom(format_args!("listen.port: {e}")))
}

fn listen_interfaces<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let at = |e: &dyn fmt::Display| D::Error::custom(format_args!("listen.interfaces: {e}"));
    let v = Vec::deserialize(d).map_err(|e| at(&e))?;
    if v.is_empty() { Err(at(&"список пуст")) } else { Ok(v) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_devkit::TmpDir;
    use awgm_store::{StoreError, StoreHandle};
    use serde_json::{Value, json};

    #[test]
    fn core_data_default_carries_schema() {
        let v = serde_json::to_value(CoreData::default()).unwrap();
        assert_eq!(v["schema"], CORE_SCHEMA);
    }

    async fn load(settings: Option<Value>) -> Result<StoreHandle<CoreData>, StoreError> {
        let d = TmpDir::new("settings");
        let mut v = json!({"schema": CORE_SCHEMA, "tunnels": {}});
        if let Some(s) = settings {
            v["settings"] = s;
        }
        std::fs::write(d.join("core.json"), v.to_string()).unwrap();
        awgm_store::load(d.join("core.json"), CORE_SCHEMA, |m| crate::log::warn(m))
    }

    #[tokio::test]
    async fn settings_default_and_roundtrip() {
        let d = load(None).await.unwrap().get();
        assert_eq!((d.settings.auth.session_ttl_hours, &d.settings.auth.api_key_hash), (24, &None));
        // Ничего не задано — в файл не пишется ничего.
        assert!(serde_json::to_value(&*d).unwrap().get("settings").is_none());

        for settings in [json!({"auth": {"sessionTtlHours": 1, "apiKeyHash": "ab"}}), json!({"auth": {"sessionTtlHours": 720}}), json!({"auth": {"sessionTtlHours": 24, "apiKeyHash": "ab"}}), json!({"auth": {"sessionTtlHours": 24}, "checks": {"url": "http://a/"}}), json!({"auth": {"sessionTtlHours": 24}, "updates": {"via": "t-aaaaaa"}})] {
            let d = load(Some(settings.clone())).await.unwrap().get();
            assert_eq!(serde_json::to_value(&*d).unwrap()["settings"], settings);
        }
        // Неполные секции — остальное по умолчанию.
        for settings in [json!({}), json!({"auth": {}})] {
            assert_eq!(load(Some(settings)).await.unwrap().get().settings, Settings::default());
        }

        for (settings, want) in [
            (json!({"auth": {"sessionTtlHours": 0}}), "settings.auth.sessionTtlHours: 0 вне 1…720"),
            (json!({"auth": {"sessionTtlHours": 721}}), "settings.auth.sessionTtlHours: 721 вне 1…720"),
            (json!({"auth": {"sessionTtlHours": 70000}}), "settings.auth.sessionTtlHours: "),
            (json!({"auth": {"sessionTtlHours": "24"}}), "settings.auth.sessionTtlHours: "),
            (json!({"auth": {"bogusField": 1}}), "bogusField"),
            (json!({"bogusField": 1}), "bogusField"),
        ] {
            let r = load(Some(settings)).await;
            assert!(matches!(&r, Err(StoreError::Parse { msg, .. }) if msg.contains(want)), "{:?}", r.err());
        }
    }

    // Мутация: принять → красный.
    #[test]
    fn listen_file_rejects_empty_interfaces() {
        for (listen, want) in [
            (json!({"port": 2222, "interfaces": []}), "listen.interfaces: "),
            (json!({"interfaces": "Bridge0"}), "listen.interfaces: "),
            (json!({"port": 0}), "listen.port: "),
            (json!({"port": 65536}), "listen.port: "),
            (json!({"address": "x"}), "address"),
        ] {
            let e = serde_json::from_value::<CoreData>(json!({"schema": CORE_SCHEMA, "listen": listen})).unwrap_err().to_string();
            assert!(e.contains(want), "{e}");
        }
        let v = json!({"port": 2223, "interfaces": ["Bridge0", "Bridge1"]});
        let d: CoreData = serde_json::from_value(json!({"schema": CORE_SCHEMA, "listen": v})).unwrap();
        assert_eq!(serde_json::to_value(&d).unwrap()["listen"], v);
    }

    // Мутация: производный `Debug` → хэш в выводе, красный.
    #[test]
    fn settings_debug_hides_key_hash() {
        let mut d = CoreData::default();
        d.settings.auth.api_key_hash = Some("cafebabe".into());
        let text = format!("{d:?}");
        assert!(text.contains("api_key: true") && !text.contains("cafebabe"), "{text}");
    }
}
