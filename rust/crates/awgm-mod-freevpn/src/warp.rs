//! Изолированный провайдер Cloudflare WARP: учётные записи, импорт,
//! лицензии WARP+, защита релея и IP, нормализация адресов и конфигов,
//! CPS-сигнатуры, сборка `.conf`, цели и защищённые профили, apply/export.

#[path = "warp_http.rs"]
pub mod http;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519StaticSecret};
use zeroize::Zeroize;

use crate::error::FreeVpnError;
use crate::store::{ModuleData, PendingOpKind, PendingTunnelOp};
use crate::transport::FetchRoute;

/// Публичный ключ серверов Cloudflare WARP (один на все эндпоинты и аккаунты).
pub const WARP_PEER_PUBLIC_KEY: &str = "bmXOC+F1FxEMF9dyiK2H5/1SUtzH0JuVo51h2wPfgyo=";

/// Адрес туннеля WARP по умолчанию.
pub const DEFAULT_TUNNEL_IPV4: &str = "172.16.0.2";

/// Базовый MTU туннеля WARP.
pub const DEFAULT_MTU: u16 = 1280;

/// Максимальный размер импортируемого текста аккаунта (64 KiB).
pub const MAX_IMPORT_BYTES: usize = 64 * 1024;

/// Предел сырых байтов CPS-пакета `I1..I5`.
pub const MAX_CPS_RAW_BYTES: usize = 1500;

/// Предел одного тега `<r>/<rc>/<rd>` в `CPSToRaw`.
pub const MAX_CPS_RAND_TAG_BYTES: usize = 2048;

/// Потолок суммарной длины строк `I1..I5` (защита буфера netlink `awg setconf`, как `signature.MaxSignatureChars`).
const MAX_SIGNATURE_CHARS: usize = 3500;

/// Основной и запасной URL API Cloudflare WARP (`v0a4005`).
pub const API_BASE_PRIMARY: &str = "https://api.devices.cloudflare.com/v0a4005";
pub const API_BASE_ALT: &str = "https://api.cloudflareclient.com/v0a4005";

/// Безопасные параметры AWG 3.0 для Cloudflare WARP.
pub const DEFAULT_CONTENT_PADDING: &str = "10-100";
pub const WARP_REKEY_AFTER_TIME: &str = "100-120";
pub const WARP_REKEY_TIMEOUT: &str = "3-7";
pub const WARP_REJECT_AFTER_TIME: &str = "150-180";
pub const WARP_KEEPALIVE_TIMEOUT: &str = "5-15";
pub const WARP_MAX_HANDSHAKE_ATTEMPTS: &str = "15-20";
pub const WARP_JITTER_KEEPALIVE: &str = "25-35";

/// Пределы адаптивного поиска маски.
pub const ADAPTIVE_SEARCH_DEFAULT_SEC: u32 = 30;
pub const ADAPTIVE_SEARCH_MIN_SEC: u32 = 12;
pub const ADAPTIVE_SEARCH_MAX_SEC: u32 = 120;

/// Потолок списка портов в фильтрах.
pub const MAX_FILTER_PORTS: usize = 256;

/// Известные профили генератора сигнатур.
pub const SIGNATURE_PROFILES: &[&str] = &["quic_initial", "stun", "dns", "dtls", "sip"];

/// Домены пресета `ru_whitelist`.
pub const RU_WHITELIST_DOMAINS: &[&str] = &[
    "gosuslugi.ru",
    "esia.gosuslugi.ru",
    "vk.com",
    "yandex.ru",
    "ya.ru",
    "sberbank.ru",
    "online.sberbank.ru",
    "tbank.ru",
    "vtb.ru",
    "alfabank.ru",
    "gazprombank.ru",
    "ozon.ru",
    "wildberries.ru",
    "mail.ru",
    "dzen.ru",
    "rutube.ru",
    "kinopoisk.ru",
    "avito.ru",
    "2gis.ru",
    "mos.ru",
    "nalog.ru",
    "rbc.ru",
    "ria.ru",
    "lenta.ru",
    "kp.ru",
    "hh.ru",
    "habr.com",
    "pikabu.ru",
    "ok.ru",
    "rustore.ru",
    "ivi.ru",
    "okko.tv",
    "mts.ru",
    "megafon.ru",
    "beeline.ru",
    "rostelecom.ru",
];

/// Домены пресета `cdn`.
pub const CDN_HOST_DOMAINS: &[&str] = &[
    "cloudflare.com",
    "cloudfront.net",
    "fastly.net",
    "global.fastly.net",
    "akamaiedge.net",
    "akamaihd.net",
    "cdn.jsdelivr.net",
    "unpkg.com",
    "msedge.net",
    "azureedge.net",
    "apple.com",
    "icloud.com",
    "cdn-apple.com",
    "mzstatic.com",
    "github.com",
    "raw.githubusercontent.com",
    "google.com",
    "googleapis.com",
    "bunny.net",
    "b-cdn.net",
    "gcore.com",
    "cdn77.com",
];

/// Тип управляемого туннеля в 3.0 (`TargetSystem` отброшен в 3.0 по `BEHAVIOR.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetMode {
    Kernel,
    #[serde(alias = "nativewg")]
    Native,
}

impl TargetMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kernel => "kernel",
            Self::Native => "native",
        }
    }
}

/// Режим работы профилей автопилота.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProfileMode {
    #[default]
    Single,
    Multi,
}

/// Протокол рукопожатия.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Awg,
    Wg,
}

impl Protocol {
    pub fn parse(raw: &str) -> Result<Self, FreeVpnError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "awg" => Ok(Self::Awg),
            "wg" => Ok(Self::Wg),
            other => Err(FreeVpnError::InvalidInput(format!(
                "неизвестный протокол {other:?}"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Awg => "awg",
            Self::Wg => "wg",
        }
    }
}

/// Провайдер профиля/применения.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    #[default]
    Warp,
    Proton,
}

/// Происхождение токена WARP: официальный Cloudflare API, конкретный пользовательский
/// relay или неизвестное происхождение (fail closed: токен не отправляется по сети).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TokenOrigin {
    /// Подтверждённая регистрация на официальных хостах Cloudflare API.
    Official,
    /// Подтверждённая регистрация на конкретном нормализованном пользовательском relay.
    CustomRelay(String),
    /// Происхождение не зафиксировано (устаревшие данные до записи происхождения, либо
    /// аккаунт без токена): любая отправка токена по сети запрещена (fail closed).
    #[default]
    Unknown,
}

impl TokenOrigin {
    /// Можно ли отправлять токен этого аккаунта по сети на известный ему origin.
    pub fn allows_remote_call(&self) -> bool {
        !matches!(self, Self::Unknown)
    }

    /// Является ли происхождение подтверждённо официальным Cloudflare API.
    pub fn is_official(&self) -> bool {
        matches!(self, Self::Official)
    }

    /// URL пользовательского relay (пусто для `Official` и `Unknown`).
    pub fn relay_base(&self) -> &str {
        match self {
            Self::CustomRelay(base) => base.as_str(),
            Self::Official | Self::Unknown => "",
        }
    }

    /// Публичное представление без URL relay и без секретов.
    pub fn to_public(&self) -> PublicTokenOrigin {
        match self {
            Self::Official => PublicTokenOrigin::Official,
            Self::CustomRelay(_) => PublicTokenOrigin::Relay,
            Self::Unknown => PublicTokenOrigin::Unknown,
        }
    }
}

/// Публичный признак происхождения токена WARP (без URL relay и секретов).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PublicTokenOrigin {
    Official,
    Relay,
    #[default]
    Unknown,
}

/// Внутренняя запись аккаунта WARP с секретами (хранится только в `AWGM_DATA_FILE`).
///
/// Реализация [`fmt::Debug`] скрывает `token`, `private_key` и `license`.
#[derive(Clone, PartialEq, Eq)]
pub struct WarpAccount {
    pub id: String,
    pub token: String,
    pub private_key: String,
    pub public_key: String,
    pub peer_public_key: String,
    pub address_v4: String,
    pub address_v6: String,
    pub client_id: String,
    pub account_type: String,
    pub warp_plus: bool,
    pub license_unverified: bool,
    pub has_token: bool,
    pub imported: bool,
    pub license: String,
    pub created_at_unix: i64,
    pub token_origin: TokenOrigin,
    /// Сохранённый маршрут исходящих HTTPS-запросов для этого аккаунта (fail-closed, без отката в WAN).
    pub api_route: Option<FetchRoute>,
}

/// Возвращает relay-происхождение токена аккаунта (пустая строка — не custom relay).
pub fn relay_base_of(account: &WarpAccount) -> String {
    account.token_origin.relay_base().to_owned()
}

/// Возвращает строгое происхождение токена аккаунта.
pub fn token_origin_of(account: &WarpAccount) -> &TokenOrigin {
    &account.token_origin
}

/// Устанавливает происхождение токена: непустой `relay_base` задаёт `CustomRelay`,
/// пустой — `Official` (если у аккаунта есть токен) или `Unknown`.
pub fn set_relay_base(account: &mut WarpAccount, relay_base: &str) {
    let trimmed = relay_base.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        account.token_origin = if account.has_token && !account.token.is_empty() {
            TokenOrigin::Official
        } else {
            TokenOrigin::Unknown
        };
    } else {
        account.token_origin = TokenOrigin::CustomRelay(trimmed.to_owned());
    }
}

impl Serialize for WarpAccount {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let extra = match &self.token_origin {
            TokenOrigin::Official | TokenOrigin::CustomRelay(_) => 1,
            TokenOrigin::Unknown => 0,
        } + usize::from(self.api_route.is_some());
        let mut st = serializer.serialize_struct("WarpAccount", 15 + extra)?;
        st.serialize_field("id", &self.id)?;
        st.serialize_field("token", &self.token)?;
        st.serialize_field("privateKey", &self.private_key)?;
        st.serialize_field("publicKey", &self.public_key)?;
        st.serialize_field("peerPublicKey", &self.peer_public_key)?;
        st.serialize_field("addressV4", &self.address_v4)?;
        if !self.address_v6.is_empty() {
            st.serialize_field("addressV6", &self.address_v6)?;
        }
        if !self.client_id.is_empty() {
            st.serialize_field("clientId", &self.client_id)?;
        }
        if !self.account_type.is_empty() {
            st.serialize_field("accountType", &self.account_type)?;
        }
        st.serialize_field("warpPlus", &self.warp_plus)?;
        st.serialize_field("licenseUnverified", &self.license_unverified)?;
        st.serialize_field("hasToken", &self.has_token)?;
        st.serialize_field("imported", &self.imported)?;
        st.serialize_field("license", &self.license)?;
        st.serialize_field("createdAtUnix", &self.created_at_unix)?;
        match &self.token_origin {
            TokenOrigin::Official => st.serialize_field("tokenOrigin", "official")?,
            TokenOrigin::CustomRelay(base) => st.serialize_field("relayBase", base)?,
            TokenOrigin::Unknown => {}
        }
        if let Some(route) = &self.api_route {
            st.serialize_field("apiRoute", route)?;
        }
        st.end()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WarpAccountWire {
    id: String,
    #[serde(default)]
    token: String,
    private_key: String,
    public_key: String,
    peer_public_key: String,
    address_v4: String,
    #[serde(default)]
    address_v6: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    account_type: String,
    #[serde(default)]
    warp_plus: bool,
    #[serde(default)]
    license_unverified: bool,
    #[serde(default)]
    has_token: bool,
    #[serde(default)]
    imported: bool,
    #[serde(default)]
    license: String,
    #[serde(default)]
    created_at_unix: i64,
    #[serde(default)]
    relay_base: String,
    #[serde(default)]
    token_origin: Option<String>,
    #[serde(default)]
    api_route: Option<FetchRoute>,
}

impl<'de> Deserialize<'de> for WarpAccount {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = WarpAccountWire::deserialize(deserializer)?;
        let raw_relay = wire.relay_base.trim();
        let raw_origin = wire.token_origin.as_deref().map(str::trim);
        let token_origin = match (raw_origin, raw_relay.is_empty()) {
            (Some("official"), true) => TokenOrigin::Official,
            (Some("official"), false) => {
                return Err(serde::de::Error::custom(
                    "противоречивое происхождение токена WARP: tokenOrigin=official вместе с relayBase",
                ));
            }
            (None | Some("relay"), false) => {
                let norm = normalize_relay_base_url(raw_relay)
                    .map_err(|_| serde::de::Error::custom("некорректный relayBase аккаунта WARP"))?;
                TokenOrigin::CustomRelay(norm)
            }
            (Some("relay"), true) => {
                return Err(serde::de::Error::custom(
                    "tokenOrigin=relay требует непустой relayBase",
                ));
            }
            (None | Some("unknown"), true) => TokenOrigin::Unknown,
            (Some("unknown"), false) => {
                return Err(serde::de::Error::custom(
                    "противоречивое происхождение токена WARP: tokenOrigin=unknown вместе с relayBase",
                ));
            }
            (Some(other), _) => {
                return Err(serde::de::Error::custom(format!(
                    "неизвестное значение tokenOrigin: {other:?}"
                )));
            }
        };
        Ok(WarpAccount {
            id: wire.id,
            token: wire.token,
            private_key: wire.private_key,
            public_key: wire.public_key,
            peer_public_key: wire.peer_public_key,
            address_v4: wire.address_v4,
            address_v6: wire.address_v6,
            client_id: wire.client_id,
            account_type: wire.account_type,
            warp_plus: wire.warp_plus,
            license_unverified: wire.license_unverified,
            has_token: wire.has_token,
            imported: wire.imported,
            license: wire.license,
            created_at_unix: wire.created_at_unix,
            token_origin,
            api_route: wire.api_route,
        })
    }
}

impl fmt::Debug for WarpAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WarpAccount")
            .field("id", &self.id)
            .field("token", &"<redacted>")
            .field("private_key", &"<redacted>")
            .field("public_key", &self.public_key)
            .field("peer_public_key", &self.peer_public_key)
            .field("address_v4", &self.address_v4)
            .field("address_v6", &self.address_v6)
            .field("client_id", &self.client_id)
            .field("account_type", &self.account_type)
            .field("warp_plus", &self.warp_plus)
            .field("license_unverified", &self.license_unverified)
            .field("has_token", &self.has_token)
            .field("imported", &self.imported)
            .field("license", &"<redacted>")
            .field("created_at_unix", &self.created_at_unix)
            .field("token_origin", &self.token_origin)
            .field("api_route", &self.api_route)
            .finish()
    }
}

impl Drop for WarpAccount {
    fn drop(&mut self) {
        self.token.zeroize();
        self.private_key.zeroize();
        self.license.zeroize();
    }
}

impl WarpAccount {
    /// Возвращает 3 байта `reserved`, декодированные из `client_id`.
    pub fn reserved(&self) -> [u8; 3] {
        let mut out = [0u8; 3];
        if let Ok(bytes) = decode_b64_ignoring_ws(&self.client_id) {
            for (dst, src) in out.iter_mut().zip(bytes.iter()) {
                *dst = *src;
            }
        }
        out
    }

    /// Публичная карточка аккаунта без секретных полей (компилятор гарантирует B66).
    pub fn to_public(&self) -> PublicWarpAccount {
        PublicWarpAccount {
            id: self.id.clone(),
            public_key: self.public_key.clone(),
            peer_public_key: self.peer_public_key.clone(),
            address_v4: self.address_v4.clone(),
            address_v6: self.address_v6.clone(),
            client_id: self.client_id.clone(),
            account_type: self.account_type.clone(),
            warp_plus: self.warp_plus,
            license_unverified: self.license_unverified,
            has_token: self.has_token,
            imported: self.imported,
            created_at_unix: self.created_at_unix,
            token_origin: self.token_origin.to_public(),
        }
    }
}

/// Публичная карточка аккаунта WARP для API и событий: секретные поля отсутствуют в типе (B66).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublicWarpAccount {
    pub id: String,
    pub public_key: String,
    pub peer_public_key: String,
    pub address_v4: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub address_v6: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub account_type: String,
    pub warp_plus: bool,
    #[serde(default)]
    pub license_unverified: bool,
    pub has_token: bool,
    #[serde(default)]
    pub imported: bool,
    #[serde(default)]
    pub created_at_unix: i64,
    #[serde(default)]
    pub token_origin: PublicTokenOrigin,
}

/// Индивидуальный аккаунт WARP, привязанный к конкретному созданному туннелю (B16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TunnelAccount {
    pub tunnel_mode: TargetMode,
    pub tunnel_id: String,
    pub account: WarpAccount,
}

/// Параметры обфускации AmneziaWG, совместимые с WARP (S1..S4=0, H1..H4=1..4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AwgParams {
    #[serde(default = "default_signature_profile")]
    pub signature_profile: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signature_host_preset: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signature_domain: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub generated_domain: String,
    #[serde(default)]
    pub jc: u16,
    #[serde(default)]
    pub jmin: u16,
    #[serde(default)]
    pub jmax: u16,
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
    #[serde(default)]
    pub timing_jitter: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content_padding: String,
    #[serde(default)]
    pub random_trailers: bool,
    #[serde(default)]
    pub disable_cookies: bool,
}

fn default_signature_profile() -> String {
    "none".to_owned()
}

impl Default for AwgParams {
    fn default() -> Self {
        Self {
            signature_profile: "quic_initial".to_owned(),
            signature_host_preset: String::new(),
            signature_domain: String::new(),
            generated_domain: String::new(),
            jc: 4,
            jmin: 40,
            jmax: 70,
            i1: String::new(),
            i2: String::new(),
            i3: String::new(),
            i4: String::new(),
            i5: String::new(),
            timing_jitter: false,
            content_padding: String::new(),
            random_trailers: false,
            disable_cookies: false,
        }
    }
}

/// Требования к узлу для сканера и профилей автопилота.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Filters {
    #[serde(default)]
    pub protocol: Protocol,
    #[serde(default)]
    pub exclude_colos: Vec<String>,
    #[serde(default)]
    pub allowed_countries: Vec<String>,
    #[serde(default)]
    pub max_rtt_ms: u32,
    #[serde(default)]
    pub require_telegram: bool,
    #[serde(default)]
    pub max_candidates: u32,
    #[serde(default)]
    pub ports: Vec<u16>,
    #[serde(default)]
    pub adaptive: bool,
    #[serde(default)]
    pub search_seconds: u32,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            protocol: Protocol::Awg,
            exclude_colos: vec!["DME".to_owned(), "LED".to_owned()],
            allowed_countries: Vec::new(),
            max_rtt_ms: 0,
            require_telegram: false,
            max_candidates: 0,
            ports: Vec::new(),
            adaptive: false,
            search_seconds: 0,
        }
    }
}

/// Профиль автопилота для одного туннеля (в 3.0 без таймеров опроса/cooldown).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Profile {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
    pub target_mode: TargetMode,
    pub target_id: String,
    #[serde(default)]
    pub filters: Filters,
    #[serde(default)]
    pub provider: ProviderKind,
}

/// Конфигурация модуля (`auto_rename` — обычный `bool` по умолчанию `true`, без legacy `*bool`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FreeVpnConfig {
    #[serde(default)]
    pub profile_mode: ProfileMode,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub active_profile_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scan_interface: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warp_api_route: Option<FetchRoute>,
    #[serde(default = "default_true")]
    pub auto_rename: bool,
    #[serde(default)]
    pub profiles: Vec<Profile>,
    #[serde(default)]
    pub awg: AwgParams,
}

fn default_true() -> bool {
    true
}

impl Default for FreeVpnConfig {
    fn default() -> Self {
        Self {
            profile_mode: ProfileMode::Single,
            active_profile_id: String::new(),
            scan_interface: String::new(),
            warp_api_route: None,
            auto_rename: true,
            profiles: Vec::new(),
            awg: AwgParams::default(),
        }
    }
}

/// Запись истории ручной или автоматической смены эндпоинта.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwapEvent {
    pub at_unix: i64,
    pub profile_id: String,
    pub profile_name: String,
    pub target_mode: TargetMode,
    pub target_id: String,
    pub reason: String,
    pub old_endpoint: String,
    pub new_endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub colo: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub loc: String,
    #[serde(default)]
    pub ping_ms: u32,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// Одна точка оперативной серии событий (живёт только в памяти).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckSample {
    pub at_unix: i64,
    pub ok: bool,
    #[serde(default)]
    pub latency_ms: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub colo: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub loc: String,
    #[serde(default)]
    pub swapped: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

/// Статистика работы одного профиля автопилота (B46–B48).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProfileStats {
    pub profile_id: String,
    #[serde(default)]
    pub started_at_unix: i64,
    #[serde(default)]
    pub endpoint_since_unix: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub current_endpoint: String,
    #[serde(default)]
    pub checks_total: u64,
    #[serde(default)]
    pub checks_ok: u64,
    #[serde(default)]
    pub checks_fail: u64,
    #[serde(default)]
    pub swaps_ok: u64,
    #[serde(default)]
    pub swaps_fail: u64,
    #[serde(default)]
    pub downtime_secs_total: u64,
    #[serde(default)]
    pub latency_sum_ms: u64,
    #[serde(default)]
    pub latency_count: u64,
    #[serde(default)]
    pub min_latency_ms: u32,
    #[serde(default)]
    pub max_latency_ms: u32,
    #[serde(default)]
    pub avg_latency_ms: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub colos: BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub samples: Vec<CheckSample>,
}

impl ProfileStats {
    pub fn fresh(profile_id: String, current_endpoint: String, now_unix: i64) -> Self {
        Self {
            profile_id,
            started_at_unix: now_unix,
            endpoint_since_unix: now_unix,
            current_endpoint,
            ..Self::default()
        }
    }

    /// Копия для сохранения на диск: без оперативных точек `samples` (B46).
    pub fn without_samples(&self) -> Self {
        let mut copy = self.clone();
        copy.samples.clear();
        copy
    }
}

/// Целевой туннель глазами модуля (`local_public_key` и `peer_public_key` не сериализуются в публичные ответы).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelRef {
    pub mode: TargetMode,
    pub id: String,
    pub name: String,
    pub iface: String,
    pub endpoint: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub address_v4: String,
    #[serde(skip_serializing)]
    pub local_public_key: String,
    #[serde(skip_serializing)]
    pub peer_public_key: String,
    pub is_warp: bool,
    pub is_proton: bool,
    pub running: bool,
    pub protected: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub protect_reason: String,
}

/// Облегчённая запись туннеля для проверки занятости ключей (включая внешние защищённые, B18).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelKeyRef {
    pub mode: TargetMode,
    pub id: String,
    pub name: String,
    pub local_public_key: String,
    pub protected: bool,
}

/// Источник параметров маскировки для копирования в настройках (B43).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObfuscationSource {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub iface: String,
    pub mode: TargetMode,
    pub running: bool,
    pub is_warp: bool,
    pub awg: AwgParams,
}

/// Снимок `GET /api/m/freevpn/targets` без секретов (B43).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetsSnapshot {
    pub targets: Vec<TunnelRef>,
    pub obfuscation_sources: Vec<ObfuscationSource>,
}

/// Параметры регистрации WARP (B3, B6).
///
/// Учётные данные в `proxy_url`/`relay_url` маскируются в `Debug` и затираются в `Drop`.
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegisterRequest {
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub relay_url: String,
    #[serde(default)]
    pub proxy_url: String,
}

impl fmt::Debug for RegisterRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegisterRequest")
            .field("force", &self.force)
            .field("relay_url", &redact_url_credentials(&self.relay_url))
            .field("proxy_url", &redact_url_credentials(&self.proxy_url))
            .finish()
    }
}

impl Drop for RegisterRequest {
    fn drop(&mut self) {
        self.relay_url.zeroize();
        self.proxy_url.zeroize();
    }
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    let opt = Option::deserialize(deserializer)?;
    Ok(opt.unwrap_or_default())
}

/// Метаданные тарифа из ответа Cloudflare API `/reg` или `/account`.
///
/// Поле `license` скрыто в `Debug` и затирается при освобождении памяти.
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
pub struct AccountMeta {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub account_type: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub warp_plus: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub license: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub quota: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub premium_data: i64,
}

impl fmt::Debug for AccountMeta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountMeta")
            .field("account_type", &self.account_type)
            .field("warp_plus", &self.warp_plus)
            .field("license", &"<redacted>")
            .field("quota", &self.quota)
            .field("premium_data", &self.premium_data)
            .finish()
    }
}

impl Drop for AccountMeta {
    fn drop(&mut self) {
        self.license.zeroize();
    }
}

impl AccountMeta {
    /// Учитывает особенность `v0a4005`: у бесплатной учётки `warp_plus=true`
    /// при `account_type="free"` и нулевых квотах (B1, B4).
    pub fn is_warp_plus(&self) -> bool {
        if self.quota > 0 || self.premium_data > 0 {
            return true;
        }
        match self.account_type.trim().to_ascii_lowercase().as_str() {
            "" => self.warp_plus,
            "free" => false,
            _ => true,
        }
    }

    /// Возвращает однозначно определённый тариф по полям ответа `/account` (B11).
    pub fn definite_tier(&self) -> Option<bool> {
        if self.quota > 0 || self.premium_data > 0 {
            return Some(true);
        }
        match self.account_type.trim().to_ascii_lowercase().as_str() {
            "" => None,
            "free" => Some(false),
            _ => Some(true),
        }
    }

    /// Подтверждён ли тариф реальными полями `GET /reg/{id}/account` (не пустой `{}`).
    pub fn is_confirmed(&self) -> bool {
        self.definite_tier().is_some()
    }
}

/// Предупреждение при переносе лицензии WARP+ на новый туннель (B16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LicenseWarning {
    DeviceLimit,
    InvalidKey,
    NotApplied,
    Unverified,
    FreeTier,
    NoKey,
}

/// HTTP-ошибка API Cloudflare с разбором конверта `errors[]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudflareApiError {
    pub status: u16,
    pub body: String,
    pub cf_code: i32,
    pub cf_message: String,
    pub is_license_request: bool,
}

impl CloudflareApiError {
    pub fn from_response(status: u16, raw_body: &[u8], is_license_request: bool) -> Self {
        let (cf_code, cf_message) = parse_cf_api_error(raw_body);
        // Сырой текст ответа upstream/relay не сохраняем и не возвращаем наружу (P1-4, защита приватности).
        Self {
            status,
            body: String::new(),
            cf_code,
            cf_message,
            is_license_request,
        }
    }

    /// Применимо ли распознавание ошибок лицензии (только для запроса лицензии и 4xx != 429, B11).
    pub fn is_applicable_license_status(&self) -> bool {
        self.is_license_request && (400..500).contains(&self.status) && self.status != 429
    }

    pub fn is_permanent_license_error(&self) -> bool {
        self.is_applicable_license_status()
            && (is_license_device_limit_error(self.cf_code, &self.cf_message)
                || is_invalid_license_error(self.cf_code, &self.cf_message))
    }

    /// Сообщает, что Cloudflare API вернул HTTP 404 (регистрация удалена на сервере, `account.go`).
    pub fn is_not_found(&self) -> bool {
        self.status == 404
    }

    /// Решает, допустим ли однократный повтор через резервный транспорт (`account.go`).
    ///
    /// Редиректы `3xx`, ошибки клиента `400`/`401`/`404`/`422` и постоянные отказы лицензии `403`
    /// не повторяются; прочие `403`, `429` и `5xx` допускают резервную попытку.
    pub fn should_retry_fallback(&self) -> bool {
        if self.status == 403 && self.is_permanent_license_error() {
            return false;
        }
        self.status == 403 || self.status == 429 || self.status >= 500
    }

    pub fn to_domain_error(&self) -> FreeVpnError {
        if self.status == 429 {
            return FreeVpnError::RateLimited(
                "превышен лимит запросов Cloudflare API (HTTP 429)".to_owned(),
            );
        }
        if self.is_applicable_license_status() {
            if is_license_device_limit_error(self.cf_code, &self.cf_message) {
                return FreeVpnError::LicenseDeviceLimit(format!(
                    "достигнут лимит устройств по ключу WARP+ (максимум 5) (Cloudflare API: HTTP {})",
                    self.status
                ));
            }
            if is_invalid_license_error(self.cf_code, &self.cf_message) {
                return FreeVpnError::InvalidLicense(format!(
                    "неверный ключ лицензии WARP+ (Cloudflare API: HTTP {})",
                    self.status
                ));
            }
        }
        if self.cf_code != 0 {
            return FreeVpnError::Upstream(format!(
                "Cloudflare API: HTTP {} (код {})",
                self.status, self.cf_code
            ));
        }
        if self.status == 503 && self.body.starts_with("awgm-fetch") {
            return FreeVpnError::Upstream(format!("Cloudflare API: {}", self.body));
        }
        FreeVpnError::Upstream(format!("Cloudflare API: HTTP {}", self.status))
    }

    pub fn license_warning(&self) -> LicenseWarning {
        if self.is_applicable_license_status() {
            if is_license_device_limit_error(self.cf_code, &self.cf_message) {
                return LicenseWarning::DeviceLimit;
            }
            if is_invalid_license_error(self.cf_code, &self.cf_message) {
                return LicenseWarning::InvalidKey;
            }
        }
        LicenseWarning::NotApplied
    }
}

/// Разбирает первую ошибку из конверта `errors[]` ответа Cloudflare (B11).
pub fn parse_cf_api_error(raw: &[u8]) -> (i32, String) {
    #[derive(Deserialize)]
    struct CfErrItem {
        #[serde(default)]
        code: i32,
        #[serde(default)]
        message: String,
    }
    #[derive(Deserialize)]
    struct CfErrEnv {
        #[serde(default)]
        errors: Vec<CfErrItem>,
    }
    match serde_json::from_slice::<CfErrEnv>(raw) {
        Ok(env) if !env.errors.is_empty() => (env.errors[0].code, env.errors[0].message.trim().to_owned()),
        _ => (0, String::new()),
    }
}

/// Проверяет ошибку лимита 5 устройств по ключу WARP+ (B11).
pub fn is_license_device_limit_error(code: i32, msg: &str) -> bool {
    if code == 1014 {
        return true;
    }
    let low = msg.to_ascii_lowercase();
    (low.contains("too many") && low.contains("device"))
        || low.contains("device limit")
        || low.contains("maximum number of devices")
}

/// Проверяет ошибку неверного ключа лицензии WARP+ (B11).
pub fn is_invalid_license_error(code: i32, msg: &str) -> bool {
    code == 1046 || msg.to_ascii_lowercase().contains("invalid license")
}

/// Определяет, следует ли переносить сохранённую лицензию на новую регистрацию (B4, B11).
pub fn should_carry_license(primary: Option<&WarpAccount>) -> bool {
    let Some(primary) = primary else {
        return false;
    };
    if primary.license.trim().is_empty() {
        return false;
    }
    if primary.warp_plus || primary.license_unverified || primary.imported {
        return true;
    }
    !primary.account_type.trim().eq_ignore_ascii_case("free")
}

/// Обновляет тарифные поля аккаунта после двухфазной привязки лицензии `PUT` + `GET` (B11).
///
/// Строго fail closed: только подтверждающий `GET /account` с явными полями тарифа
/// (`definite_tier().is_some()`) снимает `license_unverified`. Неподтверждённый ответ `PUT`
/// и пустой `{}` от `GET` никогда не снимают `license_unverified`.
pub fn apply_license_meta(
    account: &mut WarpAccount,
    license: &str,
    _put_meta: &AccountMeta,
    get_meta: Option<&AccountMeta>,
) {
    account.license = license.trim().to_owned();
    if let Some(gm) = get_meta
        && let Some(plus) = gm.definite_tier()
    {
        account.account_type = gm.account_type.clone();
        account.warp_plus = plus;
        account.license_unverified = false;
        return;
    }
    account.account_type.clear();
    account.warp_plus = false;
    account.license_unverified = true;
}

/// Вычисляет пару ключей X25519 (base64) из 32 байт энтропии (стандартный `x25519-dalek`).
pub fn keypair_from_secret_bytes(secret_bytes: [u8; 32]) -> (String, String) {
    let secret = X25519StaticSecret::from(secret_bytes);
    let public = X25519PublicKey::from(&secret);
    (
        B64_STD.encode(secret.to_bytes()),
        B64_STD.encode(public.to_bytes()),
    )
}

/// Вычисляет открытый ключ X25519 (base64) из закрытого ключа WireGuard (B8).
pub fn public_key_of(priv_b64: &str) -> Result<String, FreeVpnError> {
    let raw = decode_b64_ignoring_ws(priv_b64)
        .map_err(|_| FreeVpnError::InvalidInput("некорректный приватный ключ".to_owned()))?;
    let bytes: [u8; 32] = raw
        .try_into()
        .map_err(|_| FreeVpnError::InvalidInput("некорректный приватный ключ".to_owned()))?;
    let secret = X25519StaticSecret::from(bytes);
    let public = X25519PublicKey::from(&secret);
    Ok(B64_STD.encode(public.to_bytes()))
}

/// Декодирует base64, игнорируя `\r` и `\n` (как Go `base64.StdEncoding`),
/// и возвращает каноническую однострочную строку для заданной длины байтов (B8).
pub fn canonical_base64(input: &str, expected_len: usize) -> Option<String> {
    let raw = decode_b64_ignoring_ws(input).ok()?;
    if raw.len() != expected_len {
        return None;
    }
    Some(B64_STD.encode(&raw))
}

fn decode_b64_ignoring_ws(input: &str) -> Result<Vec<u8>, base64::DecodeError> {
    let cleaned: String = input
        .trim()
        .chars()
        .filter(|&c| c != '\r' && c != '\n')
        .collect();
    B64_STD.decode(cleaned)
}

/// Проверяет допустимость `id` регистрации Cloudflare (`^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`, B2, B9).
pub fn is_valid_registration_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
}

/// Запрещает link-local, multicast и unspecified IP (включая IPv4-mapped IPv6, B7).
pub fn is_disallowed_ip(addr: IpAddr) -> bool {
    let addr = unmap_ip(addr);
    match addr {
        IpAddr::V4(v4) => {
            v4.is_link_local() || v4.is_multicast() || v4.is_unspecified()
        }
        IpAddr::V6(v6) => {
            v6.is_unicast_link_local() || v6.is_multicast() || v6.is_unspecified()
        }
    }
}

/// Строгая политика для внешнего HTTP-relay и Cloudflare API:
/// дополнительно запрещает loopback, RFC1918/ULA и CGNAT `100.64.0.0/10` (B6, B7).
pub fn is_disallowed_relay_ip(addr: IpAddr) -> bool {
    let addr = unmap_ip(addr);
    if is_disallowed_ip(addr) {
        return true;
    }
    match addr {
        IpAddr::V4(v4) => {
            v4.is_loopback() || v4.is_private() || is_cgnat_v4(v4)
        }
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local(),
    }
}

fn unmap_ip(addr: IpAddr) -> IpAddr {
    match addr {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        IpAddr::V4(v4) => IpAddr::V4(v4),
    }
}

fn is_cgnat_v4(v4: Ipv4Addr) -> bool {
    let octets = v4.octets();
    octets[0] == 100 && (64..=127).contains(&octets[1])
}

/// Проверяет литеральный IP по строгой политике relay (B6, B7).
pub fn is_disallowed_relay_literal_ip(host: &str) -> bool {
    let trimmed = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    if trimmed.is_empty() {
        return false;
    }
    let addr_str = if trimmed.contains(':')
        && let Some((ip_part, zone)) = trimmed.split_once('%')
    {
        if zone.is_empty() {
            return false;
        }
        ip_part
    } else {
        trimmed
    };
    addr_str
        .parse::<IpAddr>()
        .map(is_disallowed_relay_ip)
        .unwrap_or(false)
}

/// Проверяет и нормализует пользовательский URL HTTP-relay для регистрации WARP (B6, B7).
///
/// Ошибка разбора никогда не раскрывает исходный `relay_url`.
pub fn normalize_relay_base_url(raw: &str) -> Result<String, FreeVpnError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f || b == b' ') {
        return Err(FreeVpnError::InvalidInput(
            "некорректный URL relay".to_owned(),
        ));
    }
    let Some((scheme_raw, rest)) = trimmed.split_once("://") else {
        return Err(FreeVpnError::InvalidInput(
            "relay URL должен начинаться с https://".to_owned(),
        ));
    };
    let scheme = scheme_raw.trim().to_ascii_lowercase();
    if scheme != "https" {
        return Err(FreeVpnError::InvalidInput(
            "relay URL должен начинаться с https://".to_owned(),
        ));
    }
    if rest.contains('?') || rest.contains('#') {
        return Err(FreeVpnError::InvalidInput(
            "укажите чистый URL relay без параметров и учётных данных".to_owned(),
        ));
    }
    let (authority, path_raw) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err(FreeVpnError::InvalidInput(
            "укажите чистый URL relay без параметров и учётных данных".to_owned(),
        ));
    }
    let (host_only, _port) = split_authority_host_port(authority)
        .ok_or_else(|| FreeVpnError::InvalidInput("некорректный URL relay".to_owned()))?;
    let host = host_only
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "укажите чистый URL relay без параметров и учётных данных".to_owned(),
        ));
    }
    if host == "localhost" || host.ends_with(".localhost") {
        return Err(FreeVpnError::InvalidInput(
            "локальный адрес relay не допускается".to_owned(),
        ));
    }
    if is_disallowed_relay_literal_ip(&host) {
        return Err(FreeVpnError::InvalidInput(
            "указанный IP-адрес relay не допускается".to_owned(),
        ));
    }
    let mut path = path_raw.trim_end_matches('/').to_owned();
    if path.is_empty() || !path.contains("/v0") {
        path.push_str("/v0a4005");
    }
    Ok(format!("{scheme}://{authority}{path}"))
}

fn parse_u16_digits(s: &str) -> Option<u16> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u16>().ok()
}

fn split_authority_host_port(authority: &str) -> Option<(&str, Option<u16>)> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let close = after_open.find(']')?;
        let host = &after_open[..close];
        let rest = &after_open[close + 1..];
        if rest.is_empty() {
            return Some((host, None));
        }
        let port_str = rest.strip_prefix(':')?;
        let port = parse_u16_digits(port_str)?;
        if port == 0 {
            return None;
        }
        return Some((host, Some(port)));
    }
    if let Some((host, port_str)) = authority.rsplit_once(':') {
        if host.contains(':') {
            return None;
        }
        let port = parse_u16_digits(port_str)?;
        if port == 0 {
            return None;
        }
        return Some((host, Some(port)));
    }
    Some((authority, None))
}

/// Маскирует учётные данные в `proxy_url` для безопасных сообщений об ошибках (B6).
pub fn redact_url_credentials(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(scheme_end) = trimmed.find("://") {
        let auth_start = scheme_end + 3;
        let rest = &trimmed[auth_start..];
        let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..auth_end];
        if let Some(at) = authority.rfind('@') {
            let userinfo = &authority[..at];
            let host_and_rest = &rest[at + 1..];
            if let Some((user, _pass)) = userinfo.split_once(':') {
                return format!("{}{user}:xxxxx@{host_and_rest}", &trimmed[..auth_start]);
            }
            return format!("{}***@{host_and_rest}", &trimmed[..auth_start]);
        }
    }
    trimmed.to_owned()
}

fn percent_decode_utf8(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Удаляет пароль и логин прокси (включая percent-encoded и декодированный вид) из текста ошибки (B6).
pub fn sanitize_proxy_error(err_msg: &str, raw_proxy_url: &str) -> String {
    let trimmed = raw_proxy_url.trim();
    if trimmed.is_empty() {
        return err_msg.to_owned();
    }
    let redacted = redact_url_credentials(trimmed);
    let mut msg = err_msg.to_owned();
    if !redacted.is_empty() && trimmed != redacted && msg.contains(trimmed) {
        msg = msg.replace(trimmed, &redacted);
    }
    if let Some(scheme_end) = trimmed.find("://") {
        let rest = &trimmed[scheme_end + 3..];
        let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..auth_end];
        if let Some(at) = authority.rfind('@') {
            let userinfo = &authority[..at];
            let (user, pass_opt) = match userinfo.split_once(':') {
                Some((u, p)) => (u, Some(p)),
                None => (userinfo, None),
            };
            if let Some(pass) = pass_opt
                && !pass.is_empty()
            {
                if msg.contains(pass) {
                    msg = msg.replace(pass, "xxxxx");
                }
                if let Some(decoded_pass) = percent_decode_utf8(pass)
                    && !decoded_pass.is_empty()
                    && decoded_pass != pass
                    && msg.contains(&decoded_pass)
                {
                    msg = msg.replace(&decoded_pass, "xxxxx");
                }
            }
            if !user.is_empty() {
                let raw_needle = format!("{user}:");
                if msg.contains(&raw_needle) {
                    msg = msg.replace(&raw_needle, "***:");
                }
                if let Some(decoded_user) = percent_decode_utf8(user)
                    && !decoded_user.is_empty()
                    && decoded_user != user
                {
                    let decoded_needle = format!("{decoded_user}:");
                    if msg.contains(&decoded_needle) {
                        msg = msg.replace(&decoded_needle, "***:");
                    }
                }
            }
        }
    }
    msg
}

/// Вычисляет альтернативный базовый URL API Cloudflare независимо от переопределения основного (B6).
pub fn alt_api_base_for(primary_base: &str, relay_url: &str, alt_base: &str) -> Option<String> {
    if !relay_url.trim().is_empty() {
        return None;
    }
    if alt_base.is_empty() || alt_base == primary_base {
        return None;
    }
    Some(alt_base.to_owned())
}

/// Возвращает `false`, если задан пользовательский `relay_url` — действующий токен
/// аккаунта на сторонний релей передавать запрещено (B6).
pub fn should_send_existing_token(relay_url: &str) -> bool {
    relay_url.trim().is_empty()
}

#[derive(Deserialize)]
struct RegPeer {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    public_key: String,
}

#[derive(Deserialize, Default)]
struct RegAddrs {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    v4: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    v6: String,
}

#[derive(Deserialize, Default)]
struct RegIface {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    addresses: RegAddrs,
}

#[derive(Deserialize, Default)]
struct RegConfig {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    client_id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    peers: Vec<RegPeer>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    interface: RegIface,
}

#[derive(Deserialize)]
struct RegResp {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    token: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    warp_enabled: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    account: AccountMeta,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    config: RegConfig,
}

fn has_control_bytes(s: &str) -> bool {
    s.bytes().any(|b| b < 0x20 || b == 0x7f)
}

fn parse_cidr_prefix_len(raw: &str, min: u8, max: u8) -> Option<u8> {
    if raw.is_empty()
        || !raw.bytes().all(|b| b.is_ascii_digit())
        || (raw.len() > 1 && raw.starts_with('0'))
    {
        return None;
    }
    let bits = raw.parse::<u8>().ok()?;
    (min..=max).contains(&bits).then_some(bits)
}

fn finalize_registration_response(
    r: RegResp,
    priv_b64: &str,
    pub_b64: &str,
    now_unix: i64,
) -> Result<WarpAccount, FreeVpnError> {
    if r.id.is_empty() || r.token.is_empty() {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: в ответе нет id/token".to_owned(),
        ));
    }
    if !is_valid_registration_id(&r.id) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный id регистрации".to_owned(),
        ));
    }
    if has_control_bytes(&r.token) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный token регистрации".to_owned(),
        ));
    }
    if has_control_bytes(&r.account.account_type) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный account_type".to_owned(),
        ));
    }

    let peer_public_key = match r.config.peers.first().map(|p| p.public_key.as_str()) {
        Some(raw) if !raw.is_empty() => canonical_base64(raw, 32).ok_or_else(|| {
            FreeVpnError::Upstream("Cloudflare API: некорректный ключ пира".to_owned())
        })?,
        _ => WARP_PEER_PUBLIC_KEY.to_owned(),
    };

    let client_id = if r.config.client_id.is_empty() {
        String::new()
    } else {
        canonical_base64(&r.config.client_id, 3).ok_or_else(|| {
            FreeVpnError::Upstream("Cloudflare API: некорректный client_id".to_owned())
        })?
    };

    let address_v4 = if r.config.interface.addresses.v4.is_empty() {
        DEFAULT_TUNNEL_IPV4.to_owned()
    } else {
        let addr = r
            .config
            .interface
            .addresses
            .v4
            .parse::<Ipv4Addr>()
            .map_err(|_| {
                FreeVpnError::Upstream("Cloudflare API: некорректный IPv4-адрес".to_owned())
            })?;
        if addr.is_unspecified()
            || addr.is_loopback()
            || addr.is_link_local()
            || addr.is_multicast()
            || addr.is_broadcast()
        {
            return Err(FreeVpnError::Upstream(
                "Cloudflare API: недопустимый IPv4-адрес".to_owned(),
            ));
        }
        addr.to_string()
    };

    let address_v6 = normalize_imported_ipv6(&r.config.interface.addresses.v6)
        .map_err(|_| FreeVpnError::Upstream("Cloudflare API: некорректный IPv6-адрес".to_owned()))?;

    let is_plus = r.account.is_warp_plus();
    // Бесплатная лицензия никогда не сохраняется (B4).
    let license = if is_plus {
        let trimmed = r.account.license.trim();
        if has_control_bytes(trimmed) {
            return Err(FreeVpnError::Upstream(
                "Cloudflare API: некорректный ключ лицензии".to_owned(),
            ));
        }
        trimmed.to_owned()
    } else {
        String::new()
    };

    let acct = WarpAccount {
        id: r.id,
        token: r.token,
        private_key: priv_b64.to_owned(),
        public_key: pub_b64.to_owned(),
        peer_public_key,
        address_v4,
        address_v6,
        client_id,
        account_type: r.account.account_type.clone(),
        warp_plus: is_plus,
        license_unverified: false,
        has_token: true,
        imported: false,
        license,
        created_at_unix: now_unix,
        token_origin: TokenOrigin::Official,
        api_route: None,
    };
    Ok(acct)
}

/// Разбирает ответ регистрации Cloudflare `/reg` с проверкой всех полей (B1, B2, B4).
pub fn parse_registration_response(
    body: &[u8],
    priv_b64: &str,
    pub_b64: &str,
    now_unix: i64,
) -> Result<WarpAccount, FreeVpnError> {
    let r: RegResp = serde_json::from_slice(body).map_err(|e| {
        FreeVpnError::Upstream(format!(
            "Cloudflare API: разбор ответа: строка {}, колонка {}",
            e.line(),
            e.column()
        ))
    })?;
    finalize_registration_response(r, priv_b64, pub_b64, now_unix)
}

/// Разбирает двухшаговый ответ `POST /reg` + `PATCH /reg/{id}` (`warp_enabled`, `account.go`, B1–B2).
///
/// Возвращает разобранный аккаунт и признак `needs_warp_enable` (`!r.warp_enabled` в исходном `POST /reg`).
/// Если `patch_body` передан и содержит непустой `config.peers`, его конфигурация подменяет исходную
/// с сохранением `id` и `token` из `POST /reg`.
pub fn parse_registration_response_with_patch(
    reg_body: &[u8],
    patch_body: Option<&[u8]>,
    priv_b64: &str,
    pub_b64: &str,
    now_unix: i64,
) -> Result<(WarpAccount, bool), FreeVpnError> {
    let mut r: RegResp = serde_json::from_slice(reg_body).map_err(|e| {
        FreeVpnError::Upstream(format!(
            "Cloudflare API: разбор ответа: строка {}, колонка {}",
            e.line(),
            e.column()
        ))
    })?;
    if r.id.is_empty() || r.token.is_empty() {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: в ответе нет id/token".to_owned(),
        ));
    }
    if !is_valid_registration_id(&r.id) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный id регистрации".to_owned(),
        ));
    }
    if has_control_bytes(&r.token) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный token регистрации".to_owned(),
        ));
    }
    let needs_warp_enable = !r.warp_enabled;
    if needs_warp_enable
        && let Some(pb) = patch_body
        && !pb.iter().all(u8::is_ascii_whitespace)
    {
        let mut patched: RegResp = serde_json::from_slice(pb).map_err(|e| {
            FreeVpnError::Upstream(format!(
                "Cloudflare API: разбор ответа PATCH: строка {}, колонка {}",
                e.line(),
                e.column()
            ))
        })?;
        if !patched.config.peers.is_empty() {
            patched.id = r.id;
            patched.token = r.token;
            r = patched;
        }
    }
    let acct = finalize_registration_response(r, priv_b64, pub_b64, now_unix)?;
    Ok((acct, needs_warp_enable))
}

/// Минимальные сведения ответа `POST /reg` до возможного `PATCH /reg/{id}`.
pub(crate) fn registration_status(body: &[u8]) -> Result<(String, String, bool), FreeVpnError> {
    let r: RegResp = serde_json::from_slice(body).map_err(|e| {
        FreeVpnError::Upstream(format!(
            "Cloudflare API: разбор ответа: строка {}, колонка {}",
            e.line(),
            e.column()
        ))
    })?;
    if r.id.is_empty() || r.token.is_empty() {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: в ответе нет id/token".to_owned(),
        ));
    }
    if !is_valid_registration_id(&r.id) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный id регистрации".to_owned(),
        ));
    }
    if has_control_bytes(&r.token) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный token регистрации".to_owned(),
        ));
    }
    Ok((r.id, r.token, r.warp_enabled))
}

/// Разбирает ответ ротации ключа `PATCH /reg/{id}` по правилам Go `rotateAccountKeyWithBase`.
///
/// В отличие от регистрации, ответ ротации может не содержать `token`/`account`;
/// его поля дополняются из существующего аккаунта без потери уже сменённого ключа.
pub(crate) fn parse_rotation_account_response(
    body: &[u8],
    existing: &WarpAccount,
    priv_b64: &str,
    pub_b64: &str,
    now_unix: i64,
) -> Result<WarpAccount, FreeVpnError> {
    let r: RegResp = serde_json::from_slice(body).map_err(|e| {
        FreeVpnError::Upstream(format!(
            "Cloudflare API: разбор ответа: строка {}, колонка {}",
            e.line(),
            e.column()
        ))
    })?;
    let raw_type_empty = r.account.account_type.trim().is_empty();
    let raw_no_quota = r.account.quota == 0 && r.account.premium_data == 0;
    let peer_public_key = match r.config.peers.first().map(|p| p.public_key.as_str()) {
        Some(raw) if !raw.is_empty() => raw.to_owned(),
        _ => WARP_PEER_PUBLIC_KEY.to_owned(),
    };
    let address_v4 = if r.config.interface.addresses.v4.is_empty() {
        DEFAULT_TUNNEL_IPV4.to_owned()
    } else {
        r.config.interface.addresses.v4
    };
    let is_plus = r.account.is_warp_plus();
    let license = if is_plus {
        r.account.license.trim().to_owned()
    } else {
        String::new()
    };
    let mut acct = WarpAccount {
        id: existing.id.clone(),
        token: existing.token.clone(),
        private_key: priv_b64.to_owned(),
        public_key: pub_b64.to_owned(),
        peer_public_key,
        address_v4,
        address_v6: r.config.interface.addresses.v6,
        client_id: r.config.client_id,
        account_type: r.account.account_type.clone(),
        warp_plus: is_plus,
        license_unverified: false,
        has_token: !existing.id.is_empty() && !existing.token.is_empty(),
        imported: false,
        license,
        created_at_unix: now_unix,
        token_origin: existing.token_origin.clone(),
        api_route: existing.api_route.clone(),
    };
    if acct.license.is_empty() && should_carry_license(Some(existing)) {
        acct.license = existing.license.clone();
    }
    if raw_type_empty && raw_no_quota {
        acct.account_type = existing.account_type.clone();
        acct.warp_plus = existing.warp_plus;
        acct.license_unverified = existing.license_unverified;
    }
    if acct.client_id.is_empty() {
        acct.client_id = existing.client_id.clone();
    }
    Ok(acct)
}

#[derive(Default)]
struct ImportedFields {
    id: String,
    token: String,
    private_key: String,
    public_key: String,
    peer_public_key: String,
    address_v4: String,
    address_v6: String,
    client_id: String,
    reserved: Vec<i64>,
    license: String,
    account_type: String,
    warp_plus: bool,
    has_warp_plus: bool,
    quota: i64,
    premium_data: i64,
}

/// Разбирает импорт аккаунта WARP из JSON, TOML (`wgcf-account.toml`) или `.conf` (B8, B9, B10).
pub fn parse_account_import(raw: &str, now_unix: i64) -> Result<WarpAccount, FreeVpnError> {
    if raw.len() > MAX_IMPORT_BYTES {
        return Err(FreeVpnError::InvalidInput(
            "размер данных превышает 64 КБ".to_owned(),
        ));
    }
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(raw).trim();
    if trimmed.is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "вставьте данные аккаунта или .conf".to_owned(),
        ));
    }

    let fields = if trimmed.starts_with('{') {
        parse_json_account(trimmed)?
    } else if looks_like_conf(trimmed) {
        parse_conf_account(trimmed)
    } else if looks_like_toml(trimmed) {
        parse_toml_account(trimmed)
    } else {
        return Err(FreeVpnError::InvalidInput(
            "поддерживаются warpscout-account.json, wgcf-account.toml и .conf".to_owned(),
        ));
    };

    build_imported_account(fields, now_unix)
}

fn looks_like_conf(s: &str) -> bool {
    let low = s.to_ascii_lowercase();
    if low.contains("[interface]") || low.contains("[peer]") {
        return true;
    }
    s.lines().any(|line| {
        line.trim()
            .split_once('=')
            .is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case("privatekey"))
    })
}

fn looks_like_toml(s: &str) -> bool {
    s.lines().any(|line| {
        line.trim()
            .split_once('=')
            .is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case("private_key"))
    })
}

fn parse_json_account(raw: &str) -> Result<ImportedFields, FreeVpnError> {
    let top: serde_json::Map<String, serde_json::Value> = serde_json::from_str(raw)
        .map_err(|e| FreeVpnError::InvalidInput(format!("некорректный JSON: {e}")))?;
    let mut out = ImportedFields::default();
    if let Some(serde_json::Value::Object(nested)) = top.get("data") {
        apply_json_account_map(nested, &mut out);
    }
    apply_json_account_map(&top, &mut out);
    Ok(out)
}

fn apply_json_account_map(
    m: &serde_json::Map<String, serde_json::Value>,
    out: &mut ImportedFields,
) {
    let read_str = |keys: &[&str]| -> Option<String> {
        for k in keys {
            if let Some(serde_json::Value::String(s)) = m.get(*k) {
                let t = s.trim();
                if !t.is_empty() {
                    return Some(t.to_owned());
                }
            }
        }
        None
    };

    if let Some(v) = read_str(&["id", "device_id", "deviceId"]) {
        out.id = v;
    }
    if let Some(v) = read_str(&["token", "access_token", "accessToken"]) {
        out.token = v;
    }
    if let Some(v) = read_str(&["private_key", "privateKey", "secret_key", "secretKey"]) {
        out.private_key = v;
    }
    if let Some(v) = read_str(&["public_key", "publicKey"]) {
        out.public_key = v;
    }
    if let Some(v) = read_str(&["peer_public_key", "peerPublicKey"]) {
        out.peer_public_key = v;
    }
    if let Some(v) = read_str(&["address_v4", "addressV4"]) {
        out.address_v4 = v;
    }
    if let Some(v) = read_str(&["address_v6", "addressV6"]) {
        out.address_v6 = v;
    }
    if let Some(v) = read_str(&["client_id", "clientId"]) {
        out.client_id = v;
    }
    if let Some(v) = read_str(&["license", "license_key", "licenseKey"]) {
        out.license = v;
    }
    if let Some(v) = read_str(&["account_type", "accountType"]) {
        out.account_type = v;
    }
    for k in ["warp_plus", "warpPlus"] {
        if let Some(serde_json::Value::Bool(b)) = m.get(k) {
            out.warp_plus = *b;
            out.has_warp_plus = true;
            break;
        }
    }
    if let Some(serde_json::Value::Array(arr)) = m.get("reserved") {
        let parsed: Option<Vec<i64>> = arr.iter().map(|v| v.as_i64()).collect();
        if let Some(nums) = parsed
            && !nums.is_empty()
        {
            out.reserved = nums;
        }
    }
    if let Some(acc_val) = m.get("account")
        && let Ok(meta) = serde_json::from_value::<AccountMeta>(acc_val.clone())
    {
        if !meta.account_type.is_empty() {
            out.account_type = meta.account_type.clone();
        }
        if !meta.license.is_empty() {
            out.license = meta.license.clone();
        }
        if meta.quota > 0 {
            out.quota = meta.quota;
        }
        if meta.premium_data > 0 {
            out.premium_data = meta.premium_data;
        }
        if !out.has_warp_plus {
            out.warp_plus = meta.warp_plus;
            out.has_warp_plus = true;
        }
    }
    if let Some(serde_json::Value::Object(cfg)) = m.get("config") {
        if let Some(serde_json::Value::String(cid)) = cfg.get("client_id")
            && !cid.is_empty()
            && out.client_id.is_empty()
        {
            out.client_id = cid.clone();
        }
        if let Some(serde_json::Value::Array(peers)) = cfg.get("peers")
            && let Some(serde_json::Value::Object(first)) = peers.first()
            && let Some(serde_json::Value::String(pk)) = first.get("public_key")
            && !pk.is_empty()
            && out.peer_public_key.is_empty()
        {
            out.peer_public_key = pk.clone();
        }
        if let Some(serde_json::Value::Object(iface)) = cfg.get("interface")
            && let Some(serde_json::Value::Object(addrs)) = iface.get("addresses")
        {
            if let Some(serde_json::Value::String(v4)) = addrs.get("v4")
                && !v4.is_empty()
                && out.address_v4.is_empty()
            {
                out.address_v4 = v4.clone();
            }
            if let Some(serde_json::Value::String(v6)) = addrs.get("v6")
                && !v6.is_empty()
                && out.address_v6.is_empty()
            {
                out.address_v6 = v6.clone();
            }
        }
    }
}

fn parse_conf_account(raw: &str) -> ImportedFields {
    let mut out = ImportedFields::default();
    let mut section = String::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') || line.starts_with(';') {
            let body = line.trim_start_matches(['#', ';']).trim();
            if let Some((k, v)) = body.split_once('=') {
                match k.trim().to_ascii_lowercase().as_str() {
                    "reserved" if out.reserved.is_empty() => {
                        out.reserved = parse_reserved_list(v);
                    }
                    "clientid" | "client_id" if out.client_id.is_empty() => {
                        out.client_id = trim_conf_value(v);
                    }
                    _ => {}
                }
            }
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = trim_conf_value(v);
        match section.as_str() {
            "" | "interface" => match key.as_str() {
                "privatekey" => out.private_key = val,
                "address" => {
                    for part in val.split(',') {
                        let part = part.trim();
                        if part.is_empty() {
                            continue;
                        }
                        if part.contains(':') {
                            if out.address_v6.is_empty() {
                                out.address_v6 = part.to_owned();
                            }
                        } else if out.address_v4.is_empty() {
                            out.address_v4 = part.to_owned();
                        }
                    }
                }
                "reserved" => {
                    let nums = parse_reserved_list(&val);
                    if !nums.is_empty() {
                        out.reserved = nums;
                    }
                }
                "clientid" | "client_id" => out.client_id = val,
                _ => {}
            },
            "peer" => match key.as_str() {
                "publickey" => out.peer_public_key = val,
                "reserved" if out.reserved.is_empty() => {
                    let nums = parse_reserved_list(&val);
                    if !nums.is_empty() {
                        out.reserved = nums;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    out
}

fn parse_toml_account(raw: &str) -> ImportedFields {
    let mut out = ImportedFields::default();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = unquote_toml_value(v);
        match key.as_str() {
            "private_key" => out.private_key = val,
            "public_key" => out.public_key = val,
            "device_id" | "id" => out.id = val,
            "access_token" | "token" => out.token = val,
            "license_key" | "license" => out.license = val,
            "peer_public_key" => out.peer_public_key = val,
            "address_v4" => out.address_v4 = val,
            "address_v6" => out.address_v6 = val,
            "client_id" => out.client_id = val,
            "account_type" => out.account_type = val,
            _ => {}
        }
    }
    out
}

pub(crate) fn trim_conf_value(v: &str) -> String {
    let v = match v.find(['#', ';']) {
        Some(idx) => &v[..idx],
        None => v,
    };
    v.trim().to_owned()
}

fn unquote_toml_value(v: &str) -> String {
    let v = v.trim();
    if let Some(inner) = v
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| v.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
    {
        return inner.trim().to_owned();
    }
    let v = match v.find('#') {
        Some(idx) => &v[..idx],
        None => v,
    };
    v.trim().to_owned()
}

fn parse_reserved_list(raw: &str) -> Vec<i64> {
    let s = raw.trim();
    let s = s.strip_prefix('[').unwrap_or(s);
    let s = s.strip_suffix(']').unwrap_or(s).trim();
    if s.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for part in s.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let Ok(n) = p.parse::<i64>() else {
            return Vec::new();
        };
        out.push(n);
    }
    out
}

fn normalize_imported_ipv6(raw: &str) -> Result<String, FreeVpnError> {
    let v = raw.trim();
    if v.is_empty() {
        return Ok(String::new());
    }
    if v.contains('%') || has_control_bytes(v) {
        return Err(FreeVpnError::InvalidInput(
            "некорректный IPv6-адрес".to_owned(),
        ));
    }
    if let Some((ip_str, bits_str)) = v.split_once('/') {
        let addr: Ipv6Addr = ip_str
            .parse()
            .map_err(|_| FreeVpnError::InvalidInput("некорректный IPv6-адрес".to_owned()))?;
        let bits = parse_cidr_prefix_len(bits_str, 0, 128)
            .ok_or_else(|| FreeVpnError::InvalidInput("некорректный IPv6-адрес".to_owned()))?;
        return Ok(format!("{addr}/{bits}"));
    }
    let addr: Ipv6Addr = v
        .parse()
        .map_err(|_| FreeVpnError::InvalidInput("некорректный IPv6-адрес".to_owned()))?;
    Ok(addr.to_string())
}

fn build_imported_account(f: ImportedFields, now_unix: i64) -> Result<WarpAccount, FreeVpnError> {
    if f.private_key.trim().is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "отсутствует PrivateKey".to_owned(),
        ));
    }
    let public_key = public_key_of(&f.private_key)?;
    let private_key = canonical_base64(&f.private_key, 32)
        .ok_or_else(|| FreeVpnError::InvalidInput("некорректный приватный ключ".to_owned()))?;
    if !f.public_key.trim().is_empty() {
        let supplied_pub = canonical_base64(&f.public_key, 32).ok_or_else(|| {
            FreeVpnError::InvalidInput("некорректный публичный ключ аккаунта".to_owned())
        })?;
        if supplied_pub != public_key {
            return Err(FreeVpnError::InvalidInput(
                "несоответствующая пара ключей PrivateKey и PublicKey".to_owned(),
            ));
        }
    }

    let peer_public_key = if f.peer_public_key.trim().is_empty() {
        WARP_PEER_PUBLIC_KEY.to_owned()
    } else {
        canonical_base64(&f.peer_public_key, 32).ok_or_else(|| {
            FreeVpnError::InvalidInput("некорректный PublicKey пира WARP".to_owned())
        })?
    };

    let address_v4 = if f.address_v4.trim().is_empty() {
        DEFAULT_TUNNEL_IPV4.to_owned()
    } else {
        normalize_tunnel_ipv4(&f.address_v4)?
    };

    let client_id = if f.client_id.trim().is_empty() && !f.reserved.is_empty() {
        if f.reserved.len() != 3 {
            return Err(FreeVpnError::InvalidInput(
                "reserved должен содержать 3 байта".to_owned(),
            ));
        }
        let mut raw_res = [0u8; 3];
        for (i, &n) in f.reserved.iter().enumerate() {
            if !(0..=255).contains(&n) {
                return Err(FreeVpnError::InvalidInput(
                    "байт reserved вне диапазона 0..255".to_owned(),
                ));
            }
            raw_res[i] = n as u8;
        }
        B64_STD.encode(raw_res)
    } else if !f.client_id.trim().is_empty() {
        canonical_base64(&f.client_id, 3)
            .ok_or_else(|| FreeVpnError::InvalidInput("некорректный client_id".to_owned()))?
    } else {
        String::new()
    };

    let address_v6 = normalize_imported_ipv6(&f.address_v6)?;

    let raw_id = f.id.trim();
    if !raw_id.is_empty() && !is_valid_registration_id(raw_id) {
        return Err(FreeVpnError::InvalidInput(
            "некорректный id устройства".to_owned(),
        ));
    }
    let raw_token = f.token.trim();
    if has_control_bytes(raw_token) {
        return Err(FreeVpnError::InvalidInput(
            "некорректный токен аккаунта".to_owned(),
        ));
    }
    let has_token = !raw_id.is_empty() && !raw_token.is_empty();
    let token = if has_token {
        raw_token.to_owned()
    } else {
        String::new()
    };

    let id = if !raw_id.is_empty() {
        raw_id.to_owned()
    } else {
        let sum = Sha256::digest(public_key.as_bytes());
        format!("imported-{}", hex_encode(&sum[..4]))
    };

    let license = f.license.trim().to_owned();
    if has_control_bytes(&license) {
        return Err(FreeVpnError::InvalidInput(
            "некорректный ключ лицензии".to_owned(),
        ));
    }
    let raw_account_type = f.account_type.trim();
    if has_control_bytes(raw_account_type) {
        return Err(FreeVpnError::InvalidInput(
            "некорректный тип аккаунта".to_owned(),
        ));
    }

    let meta = AccountMeta {
        account_type: raw_account_type.to_owned(),
        warp_plus: f.warp_plus,
        license: license.clone(),
        quota: f.quota,
        premium_data: f.premium_data,
    };
    let mut warp_plus = meta.is_warp_plus();
    if f.has_warp_plus && meta.account_type.is_empty() && f.quota == 0 && f.premium_data == 0 {
        warp_plus = f.warp_plus;
    }
    let account_type = if !meta.account_type.is_empty() {
        meta.account_type.clone()
    } else if has_token {
        "free".to_owned()
    } else {
        "imported".to_owned()
    };

    let acct = WarpAccount {
        id,
        token,
        private_key,
        public_key,
        peer_public_key,
        address_v4,
        address_v6,
        client_id,
        account_type,
        warp_plus,
        license_unverified: false,
        has_token,
        imported: true,
        license,
        created_at_unix: now_unix,
        // Fail-closed (G1/B8-B10): происхождение импортированного токена не подтверждено
        // модулем (токен мог быть получен через сторонний relay/источник); удалённые вызовы
        // license/delete/rotate заблокированы до явного перевыпуска с force=true.
        token_origin: TokenOrigin::Unknown,
        api_route: None,
    };
    Ok(acct)
}

/// Проверяет и нормализует локальный IPv4 туннеля (`172.16.0.3` или `172.16.0.3/32` → `172.16.0.3`, B13–B14).
pub fn normalize_tunnel_ipv4(raw: &str) -> Result<String, FreeVpnError> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "укажите IPv4-адрес туннеля".to_owned(),
        ));
    }
    let (addr, bits) = if let Some((ip_part, bits_part)) = s.split_once('/') {
        let addr: IpAddr = ip_part
            .parse()
            .map_err(|_| FreeVpnError::InvalidInput("неверный IPv4-адрес туннеля".to_owned()))?;
        let bits = parse_cidr_prefix_len(bits_part, 1, 32)
            .ok_or_else(|| FreeVpnError::InvalidInput("неверный IPv4-адрес туннеля".to_owned()))?;
        (addr, bits)
    } else {
        let addr: IpAddr = s
            .parse()
            .map_err(|_| FreeVpnError::InvalidInput("неверный IPv4-адрес туннеля".to_owned()))?;
        (addr, 32)
    };

    let IpAddr::V4(v4) = addr else {
        return Err(FreeVpnError::InvalidInput(
            "допустим только IPv4-адрес".to_owned(),
        ));
    };
    if v4.is_unspecified()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_multicast()
        || v4.is_broadcast()
    {
        return Err(FreeVpnError::InvalidInput(
            "этот IPv4-адрес не может использоваться как адрес туннеля".to_owned(),
        ));
    }
    if bits == 32 {
        Ok(v4.to_string())
    } else {
        Ok(format!("{v4}/{bits}"))
    }
}

/// Извлекает голый IPv4 без `/маски` из строки адреса или возвращает `None`.
pub fn bare_ip_host(raw: &str) -> Option<String> {
    let head = raw.split('/').next().unwrap_or("").trim();
    head.parse::<Ipv4Addr>().ok().map(|ip| ip.to_string())
}

/// Подбирает неконфликтующий локальный IPv4 туннеля (B13–B14).
pub fn pick_non_colliding_ipv4(preferred: &str, used: &[String], avoid: &[&str]) -> String {
    let mut occupied = BTreeSet::new();
    for a in avoid {
        if let Some(h) = bare_ip_host(a) {
            occupied.insert(h);
        }
    }
    for u in used {
        if let Some(h) = bare_ip_host(u) {
            occupied.insert(h);
        }
    }
    if let Some(h) = bare_ip_host(preferred)
        && !occupied.contains(&h)
    {
        return preferred.to_owned();
    }
    for sub in 0..=1u8 {
        for last in 2..=254u8 {
            let cand = format!("172.16.{sub}.{last}");
            if !occupied.contains(&cand) {
                return cand;
            }
        }
    }
    "172.16.0.3".to_owned()
}

/// Проверяет эндпоинт строго в формате `ip:port` (`[ipv6]:port`), порт `1..=65535` (B20).
pub fn valid_endpoint(ep: &str) -> Result<(), FreeVpnError> {
    if ep.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(FreeVpnError::InvalidInput(
            "endpoint должен быть вида ip:port".to_owned(),
        ));
    }
    let (host, port_str) = split_host_port(ep).ok_or_else(|| {
        FreeVpnError::InvalidInput("endpoint должен быть вида ip:port".to_owned())
    })?;
    if host.contains('%') {
        return Err(FreeVpnError::InvalidInput(
            "endpoint должен быть вида ip:port".to_owned(),
        ));
    }
    let _addr: IpAddr = host.parse().map_err(|_| {
        FreeVpnError::InvalidInput("endpoint должен быть вида ip:port".to_owned())
    })?;
    let port = parse_u16_digits(port_str).ok_or_else(|| {
        FreeVpnError::InvalidInput("endpoint должен быть вида ip:port".to_owned())
    })?;
    if port == 0 {
        return Err(FreeVpnError::InvalidInput(
            "endpoint должен быть вида ip:port".to_owned(),
        ));
    }
    Ok(())
}

fn split_host_port(ep: &str) -> Option<(&str, &str)> {
    if let Some(rest) = ep.strip_prefix('[') {
        let close = rest.find(']')?;
        let host = &rest[..close];
        let port = rest[close + 1..].strip_prefix(':')?;
        return Some((host, port));
    }
    let (host, port) = ep.rsplit_once(':')?;
    if host.contains(':') {
        return None;
    }
    Some((host, port))
}

/// Хост из строки `endpoint` (B20).
pub fn endpoint_host(ep: &str) -> String {
    let ep = ep.trim();
    if ep.is_empty() {
        return String::new();
    }
    if let Some((host, _)) = ep.split_once(':') {
        host.trim().to_owned()
    } else {
        ep.to_owned()
    }
}

/// Возвращает IPv4-хост из `endpoint` для `exclude_endpoints` сканера, либо `None` (B20).
pub fn endpoint_ipv4(ep: &str) -> Option<String> {
    bare_ip_host(&endpoint_host(ep))
}

/// Проверяет и нормализует `ContentPaddingAddition` (`0..=65535` или `min-max`, B26).
pub fn normalize_content_padding(raw: &str) -> Result<String, FreeVpnError> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(String::new());
    }
    let parse_u16 = |v: &str| -> Option<u16> {
        if v.is_empty() || v.len() > 5 || !v.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        v.parse::<u16>().ok()
    };
    if let Some((lo_s, hi_s)) = s.split_once('-') {
        let lo = parse_u16(lo_s.trim());
        let hi = parse_u16(hi_s.trim());
        match (lo, hi) {
            (Some(lo), Some(hi)) if lo <= hi => Ok(format!("{lo}-{hi}")),
            _ => Err(FreeVpnError::InvalidInput(
                "ContentPadding должен быть числом 0-65535 или диапазоном min-max".to_owned(),
            )),
        }
    } else {
        match parse_u16(s) {
            Some(n) => Ok(n.to_string()),
            None => Err(FreeVpnError::InvalidInput(
                "ContentPadding должен быть числом 0-65535 или диапазоном min-max".to_owned(),
            )),
        }
    }
}

/// Разворачивает CPS-шаблон (`<b 0x...>`, `<r N>`, `<rc N>`, `<rd N>`, `<t>`, `<c>`) в байты (B26).
///
/// Источник случайных байтов и метка времени передаются явно для воспроизводимости тестов.
pub fn cps_to_raw<F>(spec: &str, now_unix: u32, mut fill_random: F) -> Result<Vec<u8>, FreeVpnError>
where
    F: FnMut(&mut [u8]),
{
    let spec = spec.trim();
    if spec.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let bytes = spec.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let Some(open_rel) = bytes[i..].iter().position(|&b| b == b'<') else {
            break;
        };
        let open = i + open_rel;
        let Some(close_rel) = bytes[open + 1..].iter().position(|&b| b == b'>') else {
            break;
        };
        let close = open + 1 + close_rel;
        let inner = &spec[open + 1..close];

        let tag_end = inner
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(inner.len());
        if tag_end == 0 {
            i = open + 1;
            continue;
        }
        let rest = &inner[tag_end..];
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            i = open + 1;
            continue;
        }
        i = close + 1;
        let tag = inner[..tag_end].to_ascii_lowercase();
        let arg = rest.trim();

        match tag.as_str() {
            "b" => {
                let h = arg
                    .strip_prefix("0x")
                    .or_else(|| arg.strip_prefix("0X"))
                    .unwrap_or(arg);
                let decoded = hex_decode(h)
                    .map_err(|e| FreeVpnError::InvalidInput(format!("CPS <b>: {e}")))?;
                out.extend_from_slice(&decoded);
            }
            "r" | "rc" | "rd" => {
                if arg.is_empty() || !arg.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(FreeVpnError::InvalidInput(format!(
                        "CPS <{tag} {arg}>: неверная длина"
                    )));
                }
                let n: usize = arg.parse().map_err(|_| {
                    FreeVpnError::InvalidInput(format!("CPS <{tag} {arg}>: неверная длина"))
                })?;
                if n > MAX_CPS_RAND_TAG_BYTES {
                    return Err(FreeVpnError::InvalidInput(format!(
                        "CPS <{tag} {arg}>: неверная длина"
                    )));
                }
                let mut buf = vec![0u8; n];
                fill_random(&mut buf);
                match tag.as_str() {
                    "rc" => {
                        const LETTERS: &[u8] =
                            b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
                        for b in &mut buf {
                            *b = LETTERS[usize::from(*b) % LETTERS.len()];
                        }
                    }
                    "rd" => {
                        for b in &mut buf {
                            *b = b'0' + (*b % 10);
                        }
                    }
                    _ => {}
                }
                out.extend_from_slice(&buf);
            }
            "t" => {
                out.extend_from_slice(&now_unix.to_be_bytes());
            }
            "c" => {
                out.extend_from_slice(&[0, 0, 0, 0]);
            }
            other => {
                return Err(FreeVpnError::InvalidInput(format!(
                    "CPS: неизвестный тег <{other}>"
                )));
            }
        }
    }
    if out.len() > MAX_CPS_RAW_BYTES {
        return Err(FreeVpnError::InvalidInput(format!(
            "CPS: пакет {} байт больше {MAX_CPS_RAW_BYTES}",
            out.len()
        )));
    }
    Ok(out)
}

/// Подгоняет пакеты `I1..I5` под `max_raw` байт, усекая длинные в `<b 0x...>` (B26).
pub fn fit_signature<F>(
    mut awg: AwgParams,
    max_raw: usize,
    now_unix: u32,
    mut fill_random: F,
) -> Result<AwgParams, FreeVpnError>
where
    F: FnMut(&mut [u8]),
{
    let slots = [
        &mut awg.i1,
        &mut awg.i2,
        &mut awg.i3,
        &mut awg.i4,
        &mut awg.i5,
    ];
    for (idx, slot) in slots.into_iter().enumerate() {
        let raw = cps_to_raw(slot, now_unix, &mut fill_random).map_err(|e| {
            FreeVpnError::InvalidInput(format!("сигнатура I{}: {e}", idx + 1))
        })?;
        if raw.len() > max_raw {
            *slot = format!("<b 0x{}>", hex_encode(&raw[..max_raw]));
        }
    }
    Ok(awg)
}

/// Преобразует `I1..I5` в 5 hex-строк сырых байтов для `stdin` сканера.
pub fn signature_hex<F>(
    awg: &AwgParams,
    now_unix: u32,
    mut fill_random: F,
) -> Result<[String; 5], FreeVpnError>
where
    F: FnMut(&mut [u8]),
{
    let specs = [&awg.i1, &awg.i2, &awg.i3, &awg.i4, &awg.i5];
    let mut out = [
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
    ];
    for (i, spec) in specs.into_iter().enumerate() {
        let raw = cps_to_raw(spec, now_unix, &mut fill_random)
            .map_err(|e| FreeVpnError::InvalidInput(format!("I{}: {e}", i + 1)))?;
        out[i] = hex_encode(&raw);
    }
    Ok(out)
}

/// Канонический ключ профиля имитации (B26).
pub fn canonical_protocol(raw: &str) -> Option<&'static str> {
    let p = raw.trim().to_ascii_lowercase();
    SIGNATURE_PROFILES.iter().copied().find(|&k| k == p)
}

/// Канонический ключ пула доменов (`default`, `ru_whitelist`, `cdn`, `custom`, B26).
pub fn canonical_host_preset(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "default" => Some("default"),
        "ru_whitelist" | "ru" | "whitelist" => Some("ru_whitelist"),
        "cdn" => Some("cdn"),
        "custom" => Some("custom"),
        _ => None,
    }
}

pub fn norm_host_preset(raw: &str) -> String {
    match canonical_host_preset(raw) {
        Some("default") | None => String::new(),
        Some(other) => other.to_owned(),
    }
}

/// Список доменов для встроенного пресета (B26, B31).
pub fn preset_domains(preset: &str) -> Option<&'static [&'static str]> {
    match canonical_host_preset(preset)? {
        "ru_whitelist" => Some(RU_WHITELIST_DOMAINS),
        "cdn" => Some(CDN_HOST_DOMAINS),
        "default" => Some(&["google.com", "cloudflare.com", "github.com", "apple.com", "yandex.ru"]),
        _ => None,
    }
}

/// Очищает схему, путь и порт из доменного имени (как `signature.NormalizeDomain`).
pub fn normalize_domain(raw: &str) -> String {
    let mut d = raw.trim();
    d = d
        .strip_prefix("https://")
        .or_else(|| d.strip_prefix("http://"))
        .unwrap_or(d);
    if let Some(idx) = d.find('/') {
        d = &d[..idx];
    }
    if let Some((host, port)) = d.rsplit_once(':')
        && !host.contains(':')
        && parse_u16_digits(port).is_some()
    {
        d = host;
    }
    d.to_owned()
}

/// Проверяет и нормализует доменное имя для сигнатуры `I1` (B26, B31).
pub fn validate_domain(raw: &str) -> Result<String, FreeVpnError> {
    let norm = normalize_domain(raw);
    let d = norm.trim_end_matches('.').to_ascii_lowercase();
    if d.is_empty() || d.len() > 128 {
        return Err(FreeVpnError::InvalidInput(format!(
            "некорректный домен: {raw:?}"
        )));
    }
    let labels: Vec<&str> = d.split('.').collect();
    if labels.len() < 2 {
        return Err(FreeVpnError::InvalidInput(format!(
            "некорректный домен: {raw:?}"
        )));
    }
    for lbl in &labels {
        if lbl.is_empty()
            || lbl.len() > 63
            || lbl.starts_with('-')
            || lbl.ends_with('-')
            || !lbl
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(FreeVpnError::InvalidInput(format!(
                "некорректный домен: {raw:?}"
            )));
        }
    }
    let tld = labels[labels.len() - 1];
    if tld.len() < 2 || !tld.bytes().any(|b| b.is_ascii_lowercase()) {
        return Err(FreeVpnError::InvalidInput(format!(
            "некорректный домен: {raw:?}"
        )));
    }
    Ok(d)
}

/// Разбирает список доменов, убирая дубликаты (до 64 записей, B26, B31).
pub fn parse_domain_list(raw: &str) -> Result<Vec<String>, FreeVpnError> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for field in raw.split([',', ';', ' ', '\t', '\n', '\r']) {
        if field.is_empty() {
            continue;
        }
        let d = validate_domain(field)?;
        if seen.insert(d.clone()) {
            out.push(d);
            if out.len() > 64 {
                return Err(FreeVpnError::InvalidInput(
                    "слишком много доменов (максимум 64)".to_owned(),
                ));
            }
        }
    }
    Ok(out)
}

/// Детерминированный генератор CPS-пакета `I1` по профилю, домену и соли (для `EnsureSignature` и `find-junk`).
pub fn generate_signature_for_profile(
    profile: &str,
    domain: &str,
    salt: u64,
) -> Result<(String, String), FreeVpnError> {
    let canon = canonical_protocol(profile).ok_or_else(|| {
        FreeVpnError::InvalidInput(format!("неизвестный профиль сигнатуры {profile:?}"))
    })?;
    let chosen_domain = if domain.trim().is_empty() {
        "cloudflare.com".to_owned()
    } else {
        validate_domain(domain)?
    };
    let domain_hex = hex_encode(chosen_domain.as_bytes());
    let tag_byte = match canon {
        "quic_initial" => "c000000001",
        "dns" => "010000010000",
        "stun" => "000100082112a442",
        "dtls" => "16fefd00000000",
        "sip" => "5245474953544552",
        _ => "c000000001",
    };
    let salt_hex = hex_encode(&salt.to_be_bytes()[..4]);
    let pad_len = 24 + (salt as usize % 32);
    let i1 = format!("<b 0x{tag_byte}{salt_hex}{domain_hex}><r {pad_len}>");
    Ok((i1, chosen_domain))
}

/// Заполняет `I1..I5` для заданного профиля, если `I1` пуст (B26).
pub fn ensure_signature(awg: &mut AwgParams, salt: u64) -> Result<bool, FreeVpnError> {
    let Some(prof) = canonical_protocol(&awg.signature_profile) else {
        return Ok(false);
    };
    if !awg.i1.is_empty() {
        return Ok(false);
    }
    let mut preset = canonical_host_preset(&awg.signature_host_preset).unwrap_or("default");
    if preset == "custom" && awg.signature_domain.trim().is_empty() {
        preset = "default";
    }
    let dom = if !awg.signature_domain.trim().is_empty() {
        let list = parse_domain_list(&awg.signature_domain)?;
        list.get((salt as usize) % list.len())
            .cloned()
            .unwrap_or_default()
    } else if let Some(pool) = preset_domains(preset) {
        pool[(salt as usize) % pool.len()].to_owned()
    } else {
        String::new()
    };
    let (i1, used_domain) = generate_signature_for_profile(prof, &dom, salt)?;
    awg.signature_profile = prof.to_owned();
    awg.i1 = i1;
    awg.i2.clear();
    awg.i3.clear();
    awg.i4.clear();
    awg.i5.clear();
    awg.generated_domain = used_domain;
    Ok(true)
}

/// Проверяет и нормализует `override_awg`, включая пакеты `I1..I5` для именованного профиля (B26).
pub fn validate_override_awg(mut input: AwgParams, salt: u64) -> Result<AwgParams, FreeVpnError> {
    input = normalize_awg_params(input);
    for (idx, v) in [&input.i1, &input.i2, &input.i3, &input.i4, &input.i5]
        .into_iter()
        .enumerate()
    {
        if v.contains(['\r', '\n', '\0']) {
            return Err(FreeVpnError::InvalidInput(format!(
                "I{} содержит перевод строки",
                idx + 1
            )));
        }
    }
    let prof = input.signature_profile.trim().to_owned();
    match prof.as_str() {
        "" | "none" => {
            input.signature_profile = "none".to_owned();
            input.i1.clear();
            input.i2.clear();
            input.i3.clear();
            input.i4.clear();
            input.i5.clear();
            input.generated_domain.clear();
            validate_and_normalize_awg_signature(&mut input)?;
        }
        "custom" => {
            input.signature_profile = "custom".to_owned();
            input.generated_domain.clear();
            check_signature_packets(&input)?;
        }
        _ => {
            let canon = canonical_protocol(&prof).ok_or_else(|| {
                FreeVpnError::InvalidInput(format!("неизвестный профиль сигнатуры {prof:?}"))
            })?;
            input.signature_profile = canon.to_owned();
            validate_and_normalize_awg_signature(&mut input)?;
            ensure_signature(&mut input, salt)?;
            check_signature_packets(&input)?;
        }
    }
    input.content_padding = normalize_content_padding(&input.content_padding)?;
    Ok(input)
}

pub fn validate_and_normalize_awg_signature(awg: &mut AwgParams) -> Result<(), FreeVpnError> {
    if !awg.signature_host_preset.trim().is_empty() {
        let canon = canonical_host_preset(&awg.signature_host_preset).ok_or_else(|| {
            FreeVpnError::InvalidInput(format!(
                "неизвестный пресет доменов {:?}",
                awg.signature_host_preset
            ))
        })?;
        awg.signature_host_preset = norm_host_preset(canon);
    } else {
        awg.signature_host_preset.clear();
    }
    let dom_trim = awg.signature_domain.trim();
    if !dom_trim.is_empty() {
        let list = parse_domain_list(dom_trim)?;
        awg.signature_domain = list.join(", ");
    } else {
        awg.signature_domain.clear();
        if awg.signature_host_preset == "custom" {
            awg.signature_host_preset.clear();
        }
    }
    Ok(())
}

pub fn check_signature_packets(awg: &AwgParams) -> Result<(), FreeVpnError> {
    let total_chars =
        awg.i1.len() + awg.i2.len() + awg.i3.len() + awg.i4.len() + awg.i5.len();
    if total_chars > MAX_SIGNATURE_CHARS {
        return Err(FreeVpnError::InvalidInput(format!(
            "суммарная длина сигнатур I1–I5 ({total_chars} символов) превышает предел {MAX_SIGNATURE_CHARS}"
        )));
    }
    for (idx, spec) in [&awg.i1, &awg.i2, &awg.i3, &awg.i4, &awg.i5]
        .into_iter()
        .enumerate()
    {
        cps_to_raw(spec, 0, |buf| buf.fill(0x55)).map_err(|e| {
            FreeVpnError::InvalidInput(format!("сигнатура I{}: {e}", idx + 1))
        })?;
    }
    Ok(())
}

/// Опции сборки `.conf` без привязки к версии прошивки или kmod (B27, Q5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfOptions {
    pub mtu: u16,
    pub include_awg3: bool,
    pub include_awg31: bool,
    pub range_keepalive: bool,
}

impl Default for ConfOptions {
    fn default() -> Self {
        Self {
            mtu: DEFAULT_MTU,
            include_awg3: true,
            include_awg31: true,
            range_keepalive: true,
        }
    }
}

/// Собирает текст `.conf` WireGuard/AmneziaWG с безопасными для WARP параметрами (B27, B45).
pub fn build_conf_with_options(
    account: &WarpAccount,
    awg: &AwgParams,
    protocol: Protocol,
    endpoint: &str,
    opts: ConfOptions,
) -> String {
    let mtu = if opts.mtu == 0 { DEFAULT_MTU } else { opts.mtu };
    let mut b = String::new();
    b.push_str("[Interface]\n");
    b.push_str(&format!("PrivateKey = {}\n", account.private_key));
    let mut addr = account.address_v4.trim().to_owned();
    if addr.is_empty() {
        addr = DEFAULT_TUNNEL_IPV4.to_owned();
    }
    if !addr.contains('/') {
        addr.push_str("/32");
    }
    b.push_str(&format!("Address = {addr}\n"));
    b.push_str("DNS = 1.1.1.1, 1.0.0.1\n");
    b.push_str(&format!("MTU = {mtu}\n"));

    if protocol != Protocol::Wg {
        if awg.jc > 0 {
            b.push_str(&format!(
                "Jc = {}\nJmin = {}\nJmax = {}\n",
                awg.jc, awg.jmin, awg.jmax
            ));
        }
        // Серверы WARP — штатный WireGuard: S1/S2 и H1..H4 фиксированы.
        b.push_str("S1 = 0\nS2 = 0\nH1 = 1\nH2 = 2\nH3 = 3\nH4 = 4\n");
        for (i, v) in [&awg.i1, &awg.i2, &awg.i3, &awg.i4, &awg.i5]
            .into_iter()
            .enumerate()
        {
            if !v.trim().is_empty() {
                b.push_str(&format!("I{} = {v}\n", i + 1));
            }
        }
        if opts.include_awg3 {
            if let Ok(cp) = normalize_content_padding(&awg.content_padding)
                && !cp.is_empty()
            {
                b.push_str(&format!("ContentPaddingAddition = {cp}\n"));
            }
            if awg.timing_jitter {
                b.push_str(&format!(
                    "RekeyAfterTime = {WARP_REKEY_AFTER_TIME}\nRekeyTimeout = {WARP_REKEY_TIMEOUT}\nRejectAfterTime = {WARP_REJECT_AFTER_TIME}\nKeepaliveTimeout = {WARP_KEEPALIVE_TIMEOUT}\nMaxHandshakeAttempts = {WARP_MAX_HANDSHAKE_ATTEMPTS}\n"
                ));
            }
        }
        if opts.include_awg31 {
            if awg.random_trailers {
                b.push_str("RandomTrailers = on\n");
            }
            if awg.disable_cookies {
                b.push_str("DisableCookies = on\n");
            }
        }
    }

    b.push_str("\n[Peer]\n");
    let peer = if account.peer_public_key.is_empty() {
        WARP_PEER_PUBLIC_KEY
    } else {
        &account.peer_public_key
    };
    b.push_str(&format!("PublicKey = {peer}\n"));
    b.push_str("AllowedIPs = 0.0.0.0/0\n");
    b.push_str(&format!("Endpoint = {endpoint}\n"));
    if protocol != Protocol::Wg && opts.include_awg3 && opts.range_keepalive && awg.timing_jitter {
        b.push_str(&format!("PersistentKeepalive = {WARP_JITTER_KEEPALIVE}\n"));
    } else {
        b.push_str("PersistentKeepalive = 25\n");
    }
    b
}

/// Собирает `.conf` со стандартными опциями 3.0.
pub fn build_conf(account: &WarpAccount, awg: &AwgParams, protocol: Protocol, endpoint: &str) -> String {
    build_conf_with_options(account, awg, protocol, endpoint, ConfOptions::default())
}

const NON_COLO_WORDS: &[&str] = &[
    "AWG", "VPN", "PRO", "MAX", "DNS", "WAN", "LAN", "NAT", "RAW", "TCP", "UDP", "ONE", "APP",
    "CLI", "BOT", "NET", "NEW", "OLD", "TOP",
];

pub fn is_valid_colo_code(s: &str) -> bool {
    s.len() == 3 && s.bytes().all(|b| b.is_ascii_uppercase())
}

/// Обновляет код площадки (`HEL`, `FRA`, …) в автогенерированном имени карточки WARP (B39, B41).
///
/// Пользовательские имена (например, `WARP Mom` или `Дом WARP Bob`) не изменяются.
pub fn derive_warp_tunnel_name(current_name: &str, new_colo: &str) -> Option<String> {
    let colo = new_colo.trim().to_ascii_uppercase();
    if !is_valid_colo_code(&colo) || NON_COLO_WORDS.contains(&colo.as_str()) {
        return None;
    }
    let trimmed = current_name.trim();
    let (prefix, rest) = if let Some(r) = trimmed.strip_prefix("WARP-in-WARP") {
        ("WARP-in-WARP", r)
    } else {
        ("WARP", trimmed.strip_prefix("WARP")?)
    };

    let (old_colo, suffix) = parse_colo_and_suffix(rest)?;
    if let Some(old) = old_colo
        && NON_COLO_WORDS.contains(&old)
    {
        return None;
    }

    let next = match suffix {
        Some(num) => format!("{prefix} {colo} {num}"),
        None => format!("{prefix} {colo}"),
    };
    if next == trimmed || next.len() > 64 {
        return None;
    }
    Some(next)
}

fn parse_colo_and_suffix(rest: &str) -> Option<(Option<&str>, Option<&str>)> {
    if rest.is_empty() {
        return Some((None, None));
    }
    let after_space = rest.strip_prefix(' ')?;
    if after_space.is_empty() {
        return None;
    }
    if after_space.bytes().all(|b| b.is_ascii_digit()) {
        return Some((None, Some(after_space)));
    }
    let (first, tail) = match after_space.split_once(' ') {
        Some((f, t)) => (f, Some(t)),
        None => (after_space, None),
    };
    if !is_valid_colo_code(first) {
        return None;
    }
    if let Some(num) = tail {
        if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        return Some((Some(first), Some(num)));
    }
    Some((Some(first), None))
}

/// Очищает имя туннеля для безопасного имени `.conf` (B39).
pub fn sanitize_conf_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|&c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        .collect();
    if cleaned.is_empty() {
        "warp".to_owned()
    } else {
        cleaned
    }
}

/// Нормализация границ `SearchSeconds` для адаптивного поиска (B28).
pub fn adaptive_search_seconds(f: &Filters) -> u32 {
    if f.search_seconds == 0 {
        ADAPTIVE_SEARCH_DEFAULT_SEC
    } else {
        f.search_seconds
            .clamp(ADAPTIVE_SEARCH_MIN_SEC, ADAPTIVE_SEARCH_MAX_SEC)
    }
}

/// Нормализация фильтров (B28, B37).
pub fn normalize_filters(mut f: Filters) -> Filters {
    if f.protocol == Protocol::Wg {
        f.adaptive = false;
    }
    if !f.adaptive {
        f.search_seconds = 0;
    } else {
        f.search_seconds = adaptive_search_seconds(&f);
    }
    f.exclude_colos = norm_codes(&f.exclude_colos);
    f.allowed_countries = norm_codes(&f.allowed_countries);
    let mut ports: Vec<u16> = f.ports.into_iter().filter(|&p| p > 0).collect();
    if ports.len() > MAX_FILTER_PORTS {
        ports.truncate(MAX_FILTER_PORTS);
    }
    f.ports = ports;
    f
}

/// Нормализация параметров AWG (B37).
pub fn normalize_awg_params(mut a: AwgParams) -> AwgParams {
    if a.jc > 128 {
        a.jc = 128;
    }
    if a.jmax < a.jmin {
        a.jmax = a.jmin;
    }
    if a.jmax > 1280 {
        a.jmax = 1280;
    }
    if a.signature_profile.is_empty() {
        a.signature_profile = "none".to_owned();
    }
    a
}

/// Нормализация профиля автопилота (B37).
pub fn normalize_profile(mut p: Profile) -> Profile {
    p.name = p.name.trim().to_owned();
    p.target_id = p.target_id.trim().to_owned();
    p.filters = normalize_filters(p.filters);
    if p.provider == ProviderKind::Proton {
        p.filters.exclude_colos.clear();
    }
    p
}

/// Нормализация конфигурации модуля: режим `single` оставляет включённым только один профиль (B37).
pub fn normalize_config(mut c: FreeVpnConfig) -> FreeVpnConfig {
    c.scan_interface = sanitize_iface_name(&c.scan_interface);
    c.profiles = c.profiles.into_iter().map(normalize_profile).collect();
    c.awg = normalize_awg_params(c.awg);

    if c.profile_mode == ProfileMode::Single {
        let mut active = c.active_profile_id.clone();
        if active.is_empty()
            && let Some(first_enabled) = c.profiles.iter().find(|p| p.enabled)
        {
            active = first_enabled.id.clone();
        }
        let mut found = false;
        for p in &mut c.profiles {
            if p.id == active {
                found = true;
            } else {
                p.enabled = false;
            }
        }
        if !found {
            active.clear();
        }
        c.active_profile_id = active;
    }
    c
}

/// Очистка имени сетевого интерфейса (B20, B37).
pub fn sanitize_iface_name(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() || s.len() > 32 {
        return String::new();
    }
    if s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        s.to_owned()
    } else {
        String::new()
    }
}

fn norm_codes(input: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in input {
        let v = raw.trim().to_ascii_uppercase();
        if v.is_empty() || v.len() > 8 {
            continue;
        }
        if seen.insert(v.clone()) {
            out.push(v);
        }
    }
    out
}

/// Запрос экспорта `.conf` (единственная точка явного раскрытия `PrivateKey`, B45, B66).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportRequest {
    pub endpoint: String,
    #[serde(default)]
    pub colo: String,
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub mtu: u16,
    #[serde(default)]
    pub awg: Option<AwgParams>,
}

/// Результат экспорта `.conf` (содержит `PrivateKey` по явному действию пользователя, B45).
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    pub filename: String,
    pub content: String,
}

impl fmt::Debug for ExportResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExportResult")
            .field("filename", &self.filename)
            .field("content", &"<redacted conf>")
            .finish()
    }
}

/// Параметры замены эндпоинта туннеля для `PUT /tunnels/{id}` (B41, B60).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwapOptions {
    pub protocol: Option<Protocol>,
    pub awg: Option<AwgParams>,
    pub peer_public_key: Option<String>,
}

/// Запрос создания или обновления туннеля `POST /api/m/freevpn/apply` (B16, B17, B39–B42).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApplyRequest {
    pub action: String,
    pub endpoint: String,
    #[serde(default)]
    pub colo: String,
    pub mode: TargetMode,
    #[serde(default)]
    pub target_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub address_v4: String,
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub awg: Option<AwgParams>,
    #[serde(default)]
    pub enable_autopilot: bool,
    #[serde(default)]
    pub filters: Option<Filters>,
    #[serde(default)]
    pub reuse_account: bool,
}

/// Итог `POST /api/m/freevpn/apply` без секретов (B39–B42).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyResult {
    pub tunnel_id: String,
    pub name: String,
    pub endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub profile_id: String,
    #[serde(default)]
    pub account_reused: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<LicenseWarning>,
}

/// Абстракция каталога туннелей ядра (для изолированных тестов без `core.sock`).
pub trait TunnelDirectory {
    fn list_tunnels(&self) -> Result<Vec<TunnelRef>, FreeVpnError>;
    fn list_keys(&self) -> Result<Vec<TunnelKeyRef>, FreeVpnError>;
    fn get_tunnel(&self, mode: TargetMode, id: &str) -> Result<TunnelRef, FreeVpnError>;
    fn used_ipv4(&self) -> Result<Vec<String>, FreeVpnError>;
    fn obfuscation_sources(&self) -> Result<Vec<ObfuscationSource>, FreeVpnError>;
    fn create_tunnel(
        &mut self,
        mode: TargetMode,
        name: &str,
        conf: &str,
    ) -> Result<TunnelRef, FreeVpnError>;
    fn swap_endpoint(
        &mut self,
        mode: TargetMode,
        id: &str,
        endpoint: &str,
        opts: &SwapOptions,
    ) -> Result<(), FreeVpnError>;
    fn rename_tunnel(&mut self, mode: TargetMode, id: &str, new_name: &str) -> Result<(), FreeVpnError>;
}

/// Изолированный клиент API Cloudflare WARP (без встроенного TLS и без реальной сети).
pub trait WarpApiClient {
    fn register_new(
        &mut self,
        pub_key: &str,
        priv_key: &str,
        relay_base: &str,
    ) -> Result<WarpAccount, CloudflareApiError>;

    fn rotate_key(
        &mut self,
        existing: &WarpAccount,
        new_pub_key: &str,
        new_priv_key: &str,
    ) -> Result<WarpAccount, CloudflareApiError>;

    fn put_license(
        &mut self,
        account: &WarpAccount,
        license: &str,
    ) -> Result<AccountMeta, CloudflareApiError>;

    fn get_account_meta(&mut self, account: &WarpAccount) -> Result<AccountMeta, CloudflareApiError>;

    fn delete_registration(&mut self, account: &WarpAccount) -> Result<(), CloudflareApiError>;
}

/// Все туннели, использующие указанный открытый ключ (включая неучтённые внешние и защищённые, B18).
pub fn key_owners_in_list(
    keys: &[TunnelKeyRef],
    tunnel_accounts: &[TunnelAccount],
    pub_key: &str,
) -> Vec<TunnelKeyRef> {
    let pub_key = pub_key.trim();
    if pub_key.is_empty() {
        return Vec::new();
    }
    let mut owners = Vec::new();
    let mut seen = BTreeSet::new();
    let mut by_id = BTreeMap::new();

    for t in keys {
        let k = format!("{}:{}", t.mode.as_str(), t.id);
        let mut norm = t.clone();
        norm.name = norm.name.trim().to_owned();
        if norm.name.is_empty() {
            norm.name = norm.id.clone();
        }
        by_id.insert(k.clone(), norm.clone());
        if norm.local_public_key.trim() == pub_key && seen.insert(k) {
            owners.push(norm);
        }
    }

    for ta in tunnel_accounts {
        let k = format!("{}:{}", ta.tunnel_mode.as_str(), ta.tunnel_id);
        if ta.account.public_key.trim() != pub_key || seen.contains(&k) {
            continue;
        }
        if let Some(alive) = by_id.get(&k) {
            seen.insert(k);
            owners.push(alive.clone());
        }
    }

    owners
}

/// Допустим ли скан ключом данных владельцев: ключ свободен или у единственного незащищённого туннеля (B20).
pub fn may_interrupt_owners(owners: &[TunnelKeyRef]) -> bool {
    owners.is_empty() || (owners.len() == 1 && !owners[0].protected)
}

/// Проверяет, что туннель принадлежит модулю `freevpn`, не защищён и является WARP (B41, B42).
pub fn check_owned_warp_target(ref_tun: &TunnelRef, owned: &[String]) -> Result<(), FreeVpnError> {
    if !owned.iter().any(|id| id == &ref_tun.id) {
        return Err(FreeVpnError::NotOwned(format!(
            "туннель {:?} не создан модулем freevpn",
            ref_tun.id
        )));
    }
    if ref_tun.protected {
        let reason = if ref_tun.protect_reason.is_empty() {
            "интерфейс защищён от изменений".to_owned()
        } else {
            ref_tun.protect_reason.clone()
        };
        return Err(FreeVpnError::NotOwned(reason));
    }
    if !ref_tun.is_warp {
        return Err(FreeVpnError::InvalidInput(
            "целевой туннель не является туннелем Cloudflare WARP".to_owned(),
        ));
    }
    Ok(())
}

/// Проверяет точное совпадение `(mode, id)`, владение `owned`, отсутствие защиты и тип WARP (B41, B42).
pub fn check_owned_warp_target_exact(
    ref_tun: &TunnelRef,
    expected_mode: TargetMode,
    expected_id: &str,
    owned: &[String],
) -> Result<(), FreeVpnError> {
    if ref_tun.id != expected_id || ref_tun.mode != expected_mode {
        return Err(FreeVpnError::NotOwned(format!(
            "ответ ядра не соответствует целевому туннелю {}:{expected_id}",
            expected_mode.as_str()
        )));
    }
    check_owned_warp_target(ref_tun, owned)
}

/// Ошибка выполнения обновления туннеля с различением неопределённого и точного отказа (B41, B42).
#[derive(Debug)]
pub enum SwapExecError {
    /// Запись в ядро могла примениться (таймаут / обрыв связи): повтор вслепую запрещён,
    /// `pending` остаётся для восстановления перечитыванием.
    Ambiguous {
        pending: Box<PendingTunnelOp>,
        error: FreeVpnError,
    },
    /// Ядро однозначно отклонило операцию до применения: `pending` безопасно снимается.
    Definite(FreeVpnError),
}

impl SwapExecError {
    pub fn is_ambiguous(&self) -> bool {
        matches!(self, Self::Ambiguous { .. })
    }

    pub fn error(&self) -> &FreeVpnError {
        match self {
            Self::Ambiguous { error, .. } | Self::Definite(error) => error,
        }
    }

    pub fn into_error(self) -> FreeVpnError {
        match self {
            Self::Ambiguous { error, .. } | Self::Definite(error) => error,
        }
    }
}

/// Успешно выполненная на стороне ядра смена эндпоинта, ожидающая чистой фиксации в `ModuleData`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutedTunnelSwap {
    pub result: ApplyResult,
    pub pending: PendingTunnelOp,
    pub renamed: Option<(String, String)>,
}

impl ExecutedTunnelSwap {
    /// Чистая мутация `ModuleData` после успешного обновления туннеля: снимает `pending`
    /// и синхронизирует имя профиля при переименовании (без I/O, для `awgm-store::update`).
    pub fn commit_to_data(&self, data: &mut ModuleData) {
        data.clear_pending_op(self.pending.target_mode, &self.pending.target_id);
        if let Some((old_name, new_name)) = &self.renamed {
            data.sync_profile_target_name(
                self.pending.target_mode,
                &self.pending.target_id,
                old_name,
                new_name,
            );
        }
    }

    /// Фиксирует маркер `tunnel_applied = true` в `ModuleData`, если финальная запись
    /// должна быть повторена позже без повторного вызова `swap_endpoint`.
    pub fn record_unpersisted_pending(&self, data: &mut ModuleData) {
        data.upsert_pending_op(self.pending.clone());
    }
}

/// Подготовленная двухфазная смена эндпоинта WARP: валидация + `pending` до записи в ядро (B41, B42).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedWarpSwap {
    pending: PendingTunnelOp,
    swap_opts: SwapOptions,
    current_name: String,
    derived_name: Option<String>,
}

impl PreparedWarpSwap {
    pub fn pending_op(&self) -> &PendingTunnelOp {
        &self.pending
    }

    /// Чистая мутация: атомарно записывает намерение `pending` в `ModuleData` до обращения
    /// к `swap_endpoint`; при уже существующей операции для того же туннеля возвращает `409 Conflict`.
    pub fn record_pending(&self, data: &mut ModuleData) -> Result<(), FreeVpnError> {
        data.try_insert_pending_op(self.pending.clone())
    }

    /// Чистая мутация: снимает только собственную запись `pending` при однозначном отказе `SwapExecError::Definite`.
    pub fn abort_pending(&self, data: &mut ModuleData) -> bool {
        data.clear_matching_pending_op(&self.pending)
    }

    /// Выполняет обновление туннеля вне мутатора хранилища с повторной проверкой владения и состояния.
    pub fn execute(
        &self,
        data: &ModuleData,
        tunnels: &mut dyn TunnelDirectory,
        auto_rename: bool,
    ) -> Result<ExecutedTunnelSwap, SwapExecError> {
        let mode = self.pending.target_mode;
        let id = &self.pending.target_id;

        // Повторно читаем туннель перед записью: защита от смены владения, защиты или дрейфа endpoint.
        let cur = tunnels.get_tunnel(mode, id).map_err(SwapExecError::Definite)?;
        check_owned_warp_target_exact(&cur, mode, id, &data.owned)
            .map_err(SwapExecError::Definite)?;
        if cur.endpoint != self.pending.old_endpoint {
            return Err(SwapExecError::Definite(FreeVpnError::Conflict(
                "endpoint туннеля изменился во время подготовки обновления".to_owned(),
            )));
        }

        if let Err(err) = tunnels.swap_endpoint(mode, id, &self.pending.target_endpoint, &self.swap_opts) {
            if matches!(err, FreeVpnError::TunnelsUnavailable(_)) {
                return Err(SwapExecError::Ambiguous {
                    pending: Box::new(self.pending.clone()),
                    error: err,
                });
            }
            return Err(SwapExecError::Definite(err));
        }

        let mut final_name = cur.name.clone();
        let mut renamed = None;
        if auto_rename
            && let Some(new_name) = &self.derived_name
            && new_name != &cur.name
            && tunnels.rename_tunnel(mode, id, new_name).is_ok()
        {
            renamed = Some((self.current_name.clone(), new_name.clone()));
            final_name = new_name.clone();
        }

        let mut applied_pending = self.pending.clone();
        applied_pending.tunnel_applied = true;
        applied_pending.target_name = final_name.clone();

        Ok(ExecutedTunnelSwap {
            result: ApplyResult {
                tunnel_id: cur.id,
                name: final_name,
                endpoint: self.pending.target_endpoint.clone(),
                profile_id: String::new(),
                account_reused: false,
                warnings: Vec::new(),
            },
            pending: applied_pending,
            renamed,
        })
    }
}

/// Контекст создания туннеля для двухфазного [`WarpService::execute_create`].
#[derive(Debug, Clone, Copy)]
pub struct CreateContext<'a> {
    pub active_scan_key: Option<&'a str>,
    pub new_secret_bytes: [u8; 32],
    pub salt: u64,
    pub now_unix: i64,
}

/// Результат выполненного `create_tunnel` для идемпотентной чистой фиксации в `ModuleData` (B16, B39, B40).
///
/// Если сохранение в `awgm-store` временно отказало после создания туннеля в ядре,
/// вызывающий код повторно применяет [`Self::commit_to_data`] без повторного создания туннеля.
pub struct ExecutedWarpCreate {
    result: ApplyResult,
    pending: PendingTunnelOp,
    tunnel_account: TunnelAccount,
    stale_tunnel_ids: BTreeSet<String>,
    retired_accounts: Vec<WarpAccount>,
    autopilot: Option<(Protocol, Option<Filters>)>,
    temp_created: bool,
}

impl fmt::Debug for ExecutedWarpCreate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExecutedWarpCreate")
            .field("result", &self.result)
            .field("pending", &self.pending)
            .field("retired_count", &self.retired_accounts.len())
            .finish()
    }
}

impl ExecutedWarpCreate {
    pub fn apply_result(&self) -> &ApplyResult {
        &self.result
    }

    pub fn pending_op(&self) -> &PendingTunnelOp {
        &self.pending
    }

    /// Устаревшие регистрации удалённых ранее туннелей — удаляются в Cloudflare
    /// строго ПОСЛЕ успешной записи `ModuleData`.
    pub fn retired_accounts(&self) -> &[WarpAccount] {
        &self.retired_accounts
    }

    /// Временная регистрация, которую нужно снять, если сохранение `ModuleData` не удалось.
    pub fn rollback_account(&self) -> Option<&WarpAccount> {
        if self.temp_created && self.tunnel_account.account.has_token {
            Some(&self.tunnel_account.account)
        } else {
            None
        }
    }

    /// Чистая идемпотентная мутация `ModuleData` для `awgm-store::update`.
    ///
    /// Удаляет только явно зафиксированные как исчезнувшие `stale_tunnel_ids`
    /// (не затрагивая конкурентно созданные туннели и туннели с активной `pending_ops`).
    pub fn commit_to_data(&self, data: &mut ModuleData, salt: u64) -> ApplyResult {
        if !self.stale_tunnel_ids.is_empty() {
            let new_id = self.result.tunnel_id.as_str();
            let pending_ids: BTreeSet<String> = data
                .pending_ops
                .iter()
                .map(|op| op.target_id.clone())
                .collect();
            let should_prune = |id: &str| {
                id != new_id && self.stale_tunnel_ids.contains(id) && !pending_ids.contains(id)
            };
            data.owned.retain(|id| !should_prune(id));
            data.tunnel_accounts
                .retain(|ta| !should_prune(&ta.tunnel_id));
        }
        data.mark_owned(self.result.tunnel_id.clone());
        data.clear_pending_op(self.pending.target_mode, &self.pending.target_id);
        let already_recorded = data.tunnel_accounts.iter().any(|ta| {
            ta.tunnel_mode == self.tunnel_account.tunnel_mode
                && ta.tunnel_id == self.tunnel_account.tunnel_id
        });
        if !already_recorded {
            data.tunnel_accounts.push(self.tunnel_account.clone());
        }

        let mut out = self.result.clone();
        if let Some((protocol, req_filters)) = &self.autopilot {
            let mut cfg = data.config.clone();
            let mut filters = req_filters.clone().unwrap_or_default();
            if *protocol == Protocol::Wg {
                filters.protocol = Protocol::Wg;
            }
            let pid = format!("wp{:08x}", salt as u32);
            cfg.profiles.retain(|old| {
                !(old.target_mode == self.pending.target_mode
                    && old.target_id == self.result.tunnel_id)
            });
            cfg.profiles.push(Profile {
                id: pid.clone(),
                name: self.result.name.clone(),
                enabled: true,
                target_mode: self.pending.target_mode,
                target_id: self.result.tunnel_id.clone(),
                filters,
                provider: ProviderKind::Warp,
            });
            if cfg.profile_mode == ProfileMode::Single {
                cfg.active_profile_id = pid.clone();
            }
            // B40: ошибка настройки автопилота не отменяет созданный туннель.
            if WarpService::save_config(data, None, cfg, salt).is_ok() {
                out.profile_id = pid;
            }
        }
        out
    }
}

/// Итог проверки одной незавершённой операции при восстановлении через чтение ядра (B41, B52, B62).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingOpOutcome {
    /// Запись подтверждена на роутере (повторная отправка не нужна).
    AppliedOnRouter { endpoint: String },
    /// Туннель существует на роутере и возвращён в `owned`, однако утрачены несохранённые
    /// метаданные создания (`tunnel_accounts` для WARP или запись `proton` / профиль автопилота),
    /// поскольку `PendingTunnelOp` не хранит секреты (`B66`), а `core.sock` не отдаёт `privateKey`.
    CreateRecoveredWithoutAccount { endpoint: String },
    /// Запись не применилась (туннель остался на прежнем эндпоинте); повтор не запускается.
    NotApplied,
    /// Туннель изменился на другой эндпоинт внешне/вручную.
    Superseded { actual_endpoint: String },
    /// Туннель удалён пользователем.
    TargetGone,
    /// Утрачено владение или туннель стал защищённым.
    OwnershipLost,
    /// Ядро недоступно: операция остаётся в `pending_ops` (fail-closed).
    StillUnreachable,
}

/// Запись плана восстановления для одной `PendingTunnelOp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRecoveryEntry {
    pub op: PendingTunnelOp,
    pub outcome: PendingOpOutcome,
}

/// Чистый план восстановления `pending_ops`, построенный по факту перечитывания туннелей у ядра.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingRecoveryPlan {
    pub entries: Vec<PendingRecoveryEntry>,
}

impl PendingRecoveryPlan {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn has_unresolved(&self) -> bool {
        self.entries
            .iter()
            .any(|e| e.outcome == PendingOpOutcome::StillUnreachable)
    }

    /// Чистая мутация `ModuleData`: снимает разрешённые `pending_ops`, сохраняет
    /// `StillUnreachable` и дописывает `owned` для подтверждённых операций создания.
    pub fn apply_to_data(&self, data: &mut ModuleData) {
        for entry in &self.entries {
            match &entry.outcome {
                PendingOpOutcome::StillUnreachable => {}
                PendingOpOutcome::AppliedOnRouter { .. }
                | PendingOpOutcome::CreateRecoveredWithoutAccount { .. } => {
                    if matches!(
                        entry.op.kind,
                        PendingOpKind::WarpCreate | PendingOpKind::ProtonCreate
                    ) {
                        data.mark_owned(entry.op.target_id.clone());
                    }
                    data.clear_matching_pending_op(&entry.op);
                }
                PendingOpOutcome::NotApplied
                | PendingOpOutcome::Superseded { .. }
                | PendingOpOutcome::TargetGone
                | PendingOpOutcome::OwnershipLost => {
                    data.clear_matching_pending_op(&entry.op);
                }
            }
        }
    }
}

/// Классифицирует одну `PendingTunnelOp` путём перечитывания туннеля у ядра без записи (B41, B52, B62).
pub fn inspect_pending_op(
    op: &PendingTunnelOp,
    data: &ModuleData,
    tunnels: &dyn TunnelDirectory,
) -> PendingOpOutcome {
    let cur = match tunnels.get_tunnel(op.target_mode, &op.target_id) {
        Ok(t) => t,
        Err(FreeVpnError::TunnelsUnavailable(_)) => return PendingOpOutcome::StillUnreachable,
        Err(_) => return PendingOpOutcome::TargetGone,
    };

    if cur.id != op.target_id || cur.mode != op.target_mode {
        return PendingOpOutcome::OwnershipLost;
    }

    match op.kind {
        PendingOpKind::WarpCreate => {
            if cur.protected || !cur.is_warp {
                return PendingOpOutcome::OwnershipLost;
            }
            let has_account = data
                .tunnel_accounts
                .iter()
                .any(|ta| ta.tunnel_mode == op.target_mode && ta.tunnel_id == op.target_id);
            if has_account {
                PendingOpOutcome::AppliedOnRouter {
                    endpoint: cur.endpoint,
                }
            } else {
                PendingOpOutcome::CreateRecoveredWithoutAccount {
                    endpoint: cur.endpoint,
                }
            }
        }
        PendingOpKind::ProtonCreate => {
            if cur.protected || !cur.is_proton {
                return PendingOpOutcome::OwnershipLost;
            }
            if data.proton.is_some() {
                PendingOpOutcome::AppliedOnRouter {
                    endpoint: cur.endpoint,
                }
            } else {
                PendingOpOutcome::CreateRecoveredWithoutAccount {
                    endpoint: cur.endpoint,
                }
            }
        }
        PendingOpKind::WarpSwap => {
            if !data.is_owned(&cur.id) || cur.protected || !cur.is_warp {
                return PendingOpOutcome::OwnershipLost;
            }
            if !op.target_endpoint.is_empty() && cur.endpoint == op.target_endpoint {
                PendingOpOutcome::AppliedOnRouter {
                    endpoint: cur.endpoint,
                }
            } else if !op.tunnel_applied
                && !op.old_endpoint.is_empty()
                && cur.endpoint == op.old_endpoint
            {
                PendingOpOutcome::NotApplied
            } else {
                PendingOpOutcome::Superseded {
                    actual_endpoint: cur.endpoint,
                }
            }
        }
        PendingOpKind::ProtonSwap => {
            if !data.is_owned(&cur.id) || cur.protected || !cur.is_proton {
                return PendingOpOutcome::OwnershipLost;
            }
            let key_matches = op.target_peer_public_key.is_empty()
                || cur.peer_public_key == op.target_peer_public_key;
            if !op.target_endpoint.is_empty() && cur.endpoint == op.target_endpoint && key_matches {
                PendingOpOutcome::AppliedOnRouter {
                    endpoint: cur.endpoint,
                }
            } else if !op.tunnel_applied
                && !op.old_endpoint.is_empty()
                && cur.endpoint == op.old_endpoint
            {
                PendingOpOutcome::NotApplied
            } else {
                PendingOpOutcome::Superseded {
                    actual_endpoint: cur.endpoint,
                }
            }
        }
    }
}

/// Строит план восстановления всех незавершённых операций из `ModuleData` через перечитывание ядра.
///
/// Никогда не отправляет повторных `swap_endpoint`/`create_tunnel` вслепую.
pub fn recover_pending_ops(
    data: &ModuleData,
    tunnels: &dyn TunnelDirectory,
) -> PendingRecoveryPlan {
    let entries = data
        .pending_ops
        .iter()
        .map(|op| PendingRecoveryEntry {
            op: op.clone(),
            outcome: inspect_pending_op(op, data, tunnels),
        })
        .collect();
    PendingRecoveryPlan { entries }
}

/// Возвращает снимок целей без секретов; при сбое списка туннелей возвращает ошибку (B43, B44).
pub fn list_targets(tunnels: &dyn TunnelDirectory) -> Result<TargetsSnapshot, FreeVpnError> {
    let mut targets = tunnels.list_tunnels()?;
    targets.sort_by(|a, b| a.mode.cmp(&b.mode).then_with(|| a.name.cmp(&b.name)));
    let mut obfuscation_sources = tunnels.obfuscation_sources()?;
    obfuscation_sources.sort_by(|a, b| {
        b.running
            .cmp(&a.running)
            .then_with(|| a.is_warp.cmp(&b.is_warp))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(TargetsSnapshot {
        targets,
        obfuscation_sources,
    })
}

/// Итог чистой мутации основного аккаунта WARP вместе с устаревшим аккаунтом
/// для удаления в API Cloudflare после успешного сохранения `ModuleData` через `awgm-store`.
pub struct AccountChangeOutcome {
    pub account: PublicWarpAccount,
    pub retired_account: Option<WarpAccount>,
}

impl fmt::Debug for AccountChangeOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountChangeOutcome")
            .field("account", &self.account)
            .field("has_retired", &self.retired_account.is_some())
            .finish()
    }
}

fn confirm_license_meta(
    api: &mut dyn WarpApiClient,
    acct: &WarpAccount,
) -> Option<AccountMeta> {
    match api.get_account_meta(acct) {
        Ok(meta) if meta.is_confirmed() => Some(meta),
        Ok(_) => api.get_account_meta(acct).ok().filter(AccountMeta::is_confirmed),
        Err(err) if err.should_retry_fallback() => {
            api.get_account_meta(acct).ok().filter(AccountMeta::is_confirmed)
        }
        Err(_) => None,
    }
}

fn check_cross_provider_key_collision(
    data: &ModuleData,
    pub_key: &str,
) -> Result<(), FreeVpnError> {
    let key = pub_key.trim();
    if !key.is_empty()
        && data
            .proton
            .as_ref()
            .is_some_and(|p| p.public_key.trim() == key)
    {
        return Err(FreeVpnError::KeyInUse(
            "ключ уже используется учётной записью ProtonVPN".to_owned(),
        ));
    }
    Ok(())
}

fn same_account_content(a: &WarpAccount, b: &WarpAccount) -> bool {
    a.id == b.id
        && a.token == b.token
        && a.private_key == b.private_key
        && a.public_key == b.public_key
        && a.peer_public_key == b.peer_public_key
        && a.address_v4 == b.address_v4
        && a.address_v6 == b.address_v6
        && a.client_id == b.client_id
        && a.account_type == b.account_type
        && a.warp_plus == b.warp_plus
        && a.license_unverified == b.license_unverified
        && a.has_token == b.has_token
        && a.imported == b.imported
        && a.license == b.license
        && a.token_origin == b.token_origin
}

fn validate_account_for_conf(acct: &WarpAccount) -> Result<WarpAccount, FreeVpnError> {
    let private_key = canonical_base64(&acct.private_key, 32).ok_or_else(|| {
        FreeVpnError::InvalidInput("некорректный приватный ключ учётной записи WARP".to_owned())
    })?;
    let peer_public_key = if acct.peer_public_key.trim().is_empty() {
        WARP_PEER_PUBLIC_KEY.to_owned()
    } else {
        canonical_base64(&acct.peer_public_key, 32).ok_or_else(|| {
            FreeVpnError::InvalidInput("некорректный PublicKey пира WARP".to_owned())
        })?
    };
    let address_v4 = if acct.address_v4.trim().is_empty() {
        DEFAULT_TUNNEL_IPV4.to_owned()
    } else {
        normalize_tunnel_ipv4(&acct.address_v4)?
    };
    let mut clean = acct.clone();
    clean.private_key = private_key;
    clean.peer_public_key = peer_public_key;
    clean.address_v4 = address_v4;
    Ok(clean)
}

fn resolve_awg_for_conf(
    stored: &AwgParams,
    override_awg: Option<&AwgParams>,
    protocol: Protocol,
    salt: u64,
) -> Result<AwgParams, FreeVpnError> {
    if protocol == Protocol::Wg {
        return Ok(AwgParams::default());
    }
    if let Some(ovr) = override_awg {
        return validate_override_awg(ovr.clone(), salt);
    }
    let mut awg = normalize_awg_params(stored.clone());
    awg.content_padding = normalize_content_padding(&awg.content_padding)?;
    for (idx, v) in [&awg.i1, &awg.i2, &awg.i3, &awg.i4, &awg.i5]
        .into_iter()
        .enumerate()
    {
        if v.contains(['\r', '\n', '\0']) {
            return Err(FreeVpnError::InvalidInput(format!(
                "I{} содержит перевод строки",
                idx + 1
            )));
        }
    }
    ensure_signature(&mut awg, salt)?;
    check_signature_packets(&awg)?;
    Ok(awg)
}

fn export_conf_for_account(
    acct: &WarpAccount,
    stored_awg: &AwgParams,
    req: &ExportRequest,
    salt: u64,
) -> Result<ExportResult, FreeVpnError> {
    if has_control_bytes(&req.endpoint) {
        return Err(FreeVpnError::InvalidInput(
            "endpoint должен быть вида ip:port".to_owned(),
        ));
    }
    valid_endpoint(&req.endpoint)?;
    let endpoint = req.endpoint.as_str();
    let clean_acct = validate_account_for_conf(acct)?;
    let protocol = Protocol::parse(&req.protocol)?;
    let mtu = if req.mtu == 0 { DEFAULT_MTU } else { req.mtu };
    if !(576..=1500).contains(&mtu) {
        return Err(FreeVpnError::InvalidInput(
            "MTU должен быть в диапазоне 576–1500".to_owned(),
        ));
    }
    let awg = resolve_awg_for_conf(stored_awg, req.awg.as_ref(), protocol, salt)?;

    let content = build_conf_with_options(
        &clean_acct,
        &awg,
        protocol,
        endpoint,
        ConfOptions {
            mtu,
            include_awg3: true,
            include_awg31: true,
            range_keepalive: true,
        },
    );
    let colo = req.colo.trim().to_ascii_uppercase();
    let filename = if is_valid_colo_code(&colo) {
        format!("warp-{}-{}.conf", colo.to_ascii_lowercase(), protocol.as_str())
    } else {
        format!("warp-{}.conf", protocol.as_str())
    };
    Ok(ExportResult { filename, content })
}

/// План создания туннеля WARP, отделённый от вызова `POST /tunnels` ядра (B39, B40).
///
/// Секреты содержит только `conf`/`tunnel_account`; `Debug` их не печатает. Рантайм модуля
/// выполняет асинхронный `POST /tunnels` через `Core` и затем вызывает [`Self::finish`].
pub struct WarpCreatePlan {
    mode: TargetMode,
    name: String,
    conf: String,
    endpoint: String,
    tunnel_account: WarpAccount,
    account_reused: bool,
    warnings: Vec<LicenseWarning>,
    protocol: Protocol,
    filters: Option<Filters>,
    enable_autopilot: bool,
    stale_tunnel_ids: BTreeSet<String>,
    retired_accounts: Vec<WarpAccount>,
    temp_created: bool,
    now_unix: i64,
}

impl fmt::Debug for WarpCreatePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WarpCreatePlan")
            .field("mode", &self.mode)
            .field("name", &self.name)
            .field("conf", &"<redacted conf>")
            .finish()
    }
}

impl WarpCreatePlan {
    pub fn mode(&self) -> TargetMode {
        self.mode
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn conf(&self) -> &str {
        &self.conf
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn peer_public_key(&self) -> &str {
        &self.tunnel_account.peer_public_key
    }

    pub fn tunnel_account(&self) -> &WarpAccount {
        &self.tunnel_account
    }

    pub fn temp_created(&self) -> bool {
        self.temp_created
    }

    /// Отбрасывает временную регистрацию WARP, если `POST /tunnels` не удался (B16, B40).
    pub fn rollback(self, api: &mut dyn WarpApiClient) {
        if self.temp_created && self.tunnel_account.has_token {
            let _ = api.delete_registration(&self.tunnel_account);
        }
    }

    /// Завершает план по туннелю, созданному ядром.
    pub fn finish(self, created: TunnelRef) -> ExecutedWarpCreate {
        let pending = PendingTunnelOp {
            kind: PendingOpKind::WarpCreate,
            target_mode: created.mode,
            target_id: created.id.clone(),
            profile_id: String::new(),
            old_endpoint: String::new(),
            target_endpoint: self.endpoint.clone(),
            target_peer_public_key: String::new(),
            target_name: created.name.clone(),
            started_at_unix: self.now_unix,
            tunnel_applied: true,
        };
        ExecutedWarpCreate {
            result: ApplyResult {
                tunnel_id: created.id.clone(),
                name: created.name,
                endpoint: self.endpoint,
                profile_id: String::new(),
                account_reused: self.account_reused,
                warnings: self.warnings,
            },
            pending,
            tunnel_account: TunnelAccount {
                tunnel_mode: created.mode,
                tunnel_id: created.id,
                account: self.tunnel_account,
            },
            stale_tunnel_ids: self.stale_tunnel_ids,
            retired_accounts: self.retired_accounts,
            autopilot: if self.enable_autopilot {
                Some((self.protocol, self.filters))
            } else {
                None
            },
            temp_created: self.temp_created,
        }
    }
}

/// Сервис независимой P2-логики WARP (чистые мутации [`ModuleData`] поверх изолированных трейтов).
pub struct WarpService;

impl WarpService {
    /// Завершает удаление выведенных из эксплуатации регистраций WARP в API Cloudflare
    /// после того как `awgm-store` успешно сохранил новое состояние.
    pub fn retire_account(api: &mut dyn WarpApiClient, retired: Option<&WarpAccount>) {
        if let Some(old) = retired
            && old.has_token
            && !old.id.is_empty()
            && !old.token.is_empty()
        {
            let _ = api.delete_registration(old);
        }
    }

    /// Проверяет, занят ли открытый ключ основного аккаунта WARP каким-либо туннелем (B18, B19).
    ///
    /// При ошибке чтения списка туннелей у ядра завершается отказом (fail-closed).
    pub fn account_key_in_use_by(
        data: &ModuleData,
        tunnels: &dyn TunnelDirectory,
    ) -> Result<Option<String>, FreeVpnError> {
        let Some(acct) = &data.account else {
            return Ok(None);
        };
        let keys = tunnels.list_keys()?;
        let owners = key_owners_in_list(&keys, &data.tunnel_accounts, &acct.public_key);
        Ok(owners.into_iter().next().map(|o| o.name))
    }

    /// Выбирает аккаунт WARP, закреплённый за конкретным собственным туннелем (`owned`, B16, B45).
    ///
    /// Изолирован от других провайдеров: для чужого туннеля возвращает `403 NotOwned`,
    /// для собственного туннеля без записи WARP (например, ProtonVPN) — `409 NoAccount`.
    pub fn select_account_for_tunnel<'a>(
        data: &'a ModuleData,
        mode: TargetMode,
        tunnel_id: &str,
    ) -> Result<&'a WarpAccount, FreeVpnError> {
        let id = tunnel_id.trim();
        if id.is_empty() {
            return Err(FreeVpnError::InvalidInput(
                "не указан target_id туннеля".to_owned(),
            ));
        }
        if !data.is_owned(id) {
            return Err(FreeVpnError::NotOwned(format!(
                "туннель {id:?} не создан модулем freevpn"
            )));
        }
        data.tunnel_accounts
            .iter()
            .find(|ta| ta.tunnel_mode == mode && ta.tunnel_id == id)
            .map(|ta| &ta.account)
            .ok_or_else(|| {
                FreeVpnError::NoAccount(format!(
                    "для туннеля {id:?} не найдена учётная запись WARP"
                ))
            })
    }

    /// Регистрация или перевыпуск ключей основного слота WARP (B1–B6, B18–B19).
    pub fn register_account(
        data: &mut ModuleData,
        api: &mut dyn WarpApiClient,
        tunnels: &dyn TunnelDirectory,
        req: &RegisterRequest,
        new_secret_bytes: [u8; 32],
    ) -> Result<AccountChangeOutcome, FreeVpnError> {
        let relay_base = normalize_relay_base_url(&req.relay_url)?;
        let old = data.account.clone();
        if let Some(existing) = &old
            && !req.force
        {
            return Ok(AccountChangeOutcome {
                account: existing.to_public(),
                retired_account: None,
            });
        }

        // B18/B19: отказ при ошибке списка туннелей (fail-closed) или занятом ключе.
        if let Some(existing) = &old {
            let keys = tunnels.list_keys()?;
            let owners = key_owners_in_list(&keys, &data.tunnel_accounts, &existing.public_key);
            if let Some(owner) = owners.first() {
                return Err(FreeVpnError::KeyInUse(format!(
                    "ключ текущего аккаунта используется туннелем {:?}",
                    owner.name
                )));
            }
        }

        let (priv_b64, pub_b64) = keypair_from_secret_bytes(new_secret_bytes);
        check_cross_provider_key_collision(data, &pub_b64)?;
        let use_custom_relay = !relay_base.is_empty();
        // B5/B6: лицензия WARP+ не переносится через сторонний relay — отменяем до создания
        // лишней регистрации, чтобы не оставлять висячую учётку и не терять прежний слот.
        if use_custom_relay && should_carry_license(old.as_ref()) {
            return Err(FreeVpnError::Conflict(
                "лицензия WARP+ не переносится через пользовательский relay — прежний аккаунт сохранён"
                    .to_owned(),
            ));
        }

        let mut old_not_found = false;
        let mut next = if !use_custom_relay
            && let Some(existing) = &old
            && existing.token_origin.is_official()
            && existing.has_token
            && !existing.id.is_empty()
            && !existing.token.is_empty()
        {
            match api.rotate_key(existing, &pub_b64, &priv_b64) {
                Ok(mut rotated) => {
                    rotated.id = existing.id.clone();
                    rotated.token = existing.token.clone();
                    rotated.has_token = true;
                    if rotated.license.is_empty() && should_carry_license(Some(existing)) {
                        rotated.license = existing.license.clone();
                    }
                    if rotated.account_type.is_empty() && !rotated.warp_plus {
                        rotated.account_type = existing.account_type.clone();
                        rotated.warp_plus = existing.warp_plus;
                        rotated.license_unverified = existing.license_unverified;
                    }
                    if rotated.client_id.is_empty() {
                        rotated.client_id = existing.client_id.clone();
                    }
                    if rotated.peer_public_key.is_empty() {
                        rotated.peer_public_key = existing.peer_public_key.clone();
                    }
                    if rotated.address_v4.is_empty() {
                        rotated.address_v4 = existing.address_v4.clone();
                    }
                    if rotated.address_v6.is_empty() {
                        rotated.address_v6 = existing.address_v6.clone();
                    }
                    rotated
                }
                Err(err) if err.is_not_found() => {
                    old_not_found = true;
                    api.register_new(&pub_b64, &priv_b64, &relay_base)
                        .map_err(|e| e.to_domain_error())?
                }
                Err(err) => return Err(err.to_domain_error()),
            }
        } else {
            api.register_new(&pub_b64, &priv_b64, &relay_base)
                .map_err(|e| e.to_domain_error())?
        };

        // B4/B5: при создании новой регистрации переносим платную лицензию до замены слота;
        // при неудаче отменяем замену, сохраняя старый аккаунт.
        if let Some(existing) = &old
            && existing.id != next.id
            && should_carry_license(Some(existing))
        {
            let put_meta = match api.put_license(&next, &existing.license) {
                Ok(meta) => meta,
                Err(err) => {
                    let _ = api.delete_registration(&next);
                    return Err(err.to_domain_error());
                }
            };
            let get_meta = confirm_license_meta(api, &next);
            apply_license_meta(&mut next, &existing.license, &put_meta, get_meta.as_ref());
        }

        // B3: сохраняем ранее заданный custom_ipv4.
        if let Some(existing) = &old
            && !existing.address_v4.trim().is_empty()
            && existing.address_v4 != DEFAULT_TUNNEL_IPV4
        {
            next.address_v4 = existing.address_v4.clone();
        }
        if let Some(existing) = &old
            && existing.id == next.id
        {
            next.token_origin = existing.token_origin.clone();
        } else {
            set_relay_base(&mut next, &relay_base);
        }

        let public = next.to_public();
        data.account = Some(next);

        let retired_account = old.filter(|existing| {
            existing.token_origin.allows_remote_call()
                && existing.has_token
                && !existing.id.is_empty()
                && !existing.token.is_empty()
                && existing.id != public.id
                && !old_not_found
        });

        Ok(AccountChangeOutcome {
            account: public,
            retired_account,
        })
    }

    /// Импорт аккаунта WARP с проверкой занятости импортируемого ключа и изоляцией провайдеров
    /// (B8–B10, B18–B19, `service.go:ImportAccount`).
    ///
    /// - Импорт ключа, уже используемого живым туннелем или слотом ProtonVPN, отклоняется (`409`).
    /// - Импорт нового свободного ключа при занятом прежнем основном слоте разрешается: прежняя
    ///   регистрация при этом НЕ возвращается в `retired_account`, чтобы не разорвать живой туннель.
    /// - Повторный импорт идентичного аккаунта сохраняет исходный `created_at_unix` (без лишней
    ///   перезаписи равных байтов на флеш) и не выводит аккаунт из эксплуатации.
    pub fn import_account(
        data: &mut ModuleData,
        tunnels: &dyn TunnelDirectory,
        raw: &str,
        now_unix: i64,
    ) -> Result<AccountChangeOutcome, FreeVpnError> {
        let mut acct = parse_account_import(raw, now_unix)?;
        let keys = tunnels.list_keys()?;
        let owners = key_owners_in_list(&keys, &data.tunnel_accounts, &acct.public_key);
        if let Some(owner) = owners.first() {
            return Err(FreeVpnError::KeyInUse(format!(
                "ключ из импортируемых данных уже используется туннелем {:?}",
                owner.name
            )));
        }
        check_cross_provider_key_collision(data, &acct.public_key)?;

        let old = data.account.clone();
        let old_in_use = old.as_ref().is_some_and(|o| {
            !key_owners_in_list(&keys, &data.tunnel_accounts, &o.public_key).is_empty()
        });
        if let Some(prev) = &old
            && same_account_content(prev, &acct)
        {
            acct.created_at_unix = prev.created_at_unix;
        }

        let public = acct.to_public();
        data.account = Some(acct);

        let retired_account = old.filter(|prev| {
            !old_in_use
                && prev.token_origin.allows_remote_call()
                && prev.has_token
                && !prev.id.is_empty()
                && !prev.token.is_empty()
                && prev.id != public.id
                && prev.public_key.trim() != public.public_key.trim()
        });

        Ok(AccountChangeOutcome {
            account: public,
            retired_account,
        })
    }

    /// Установка или снятие лицензии WARP+ в две фазы (`PUT` + `GET`, B10–B12).
    pub fn set_license(
        data: &mut ModuleData,
        api: &mut dyn WarpApiClient,
        raw_license: &str,
    ) -> Result<PublicWarpAccount, FreeVpnError> {
        let license = raw_license.trim();
        if has_control_bytes(license) {
            return Err(FreeVpnError::InvalidInput(
                "некорректный ключ лицензии".to_owned(),
            ));
        }
        let mut acct = data
            .account
            .clone()
            .ok_or_else(|| FreeVpnError::NoAccount("учётная запись WARP не зарегистрирована".to_owned()))?;

        if !acct.has_token || acct.id.is_empty() || acct.token.is_empty() {
            return Err(FreeVpnError::TokenRequired(
                "импортированный аккаунт без токена не поддерживает управление лицензией".to_owned(),
            ));
        }

        if license.is_empty() {
            acct.license.clear();
            acct.warp_plus = false;
            acct.license_unverified = false;
            acct.account_type = "free".to_owned();
        } else {
            if !acct.token_origin.allows_remote_call() {
                return Err(FreeVpnError::Conflict(
                    "происхождение токена WARP не зафиксировано — перевыпустите аккаунт с force=true".to_owned(),
                ));
            }
            let put_meta = api
                .put_license(&acct, license)
                .map_err(|e| e.to_domain_error())?;
            let get_meta = confirm_license_meta(api, &acct);
            apply_license_meta(&mut acct, license, &put_meta, get_meta.as_ref());
        }

        let public = acct.to_public();
        data.account = Some(acct);
        Ok(public)
    }

    /// Настройка пользовательского IPv4 адреса туннеля (B13–B14).
    pub fn set_address(
        data: &mut ModuleData,
        tunnels: &dyn TunnelDirectory,
        raw_address: &str,
    ) -> Result<PublicWarpAccount, FreeVpnError> {
        let mut acct = data
            .account
            .clone()
            .ok_or_else(|| FreeVpnError::NoAccount("учётная запись WARP не зарегистрирована".to_owned()))?;

        let trimmed = raw_address.trim();
        let norm = if trimmed.is_empty() {
            DEFAULT_TUNNEL_IPV4.to_owned()
        } else {
            let candidate = normalize_tunnel_ipv4(trimmed)?;
            let cand_host = bare_ip_host(&candidate).unwrap_or_default();
            let used = tunnels.used_ipv4()?;
            if used
                .iter()
                .filter_map(|u| bare_ip_host(u))
                .any(|h| h == cand_host)
            {
                return Err(FreeVpnError::AddressInUse(format!(
                    "IPv4-адрес {cand_host} уже занят другим туннелем"
                )));
            }
            candidate
        };

        acct.address_v4 = norm;
        let public = acct.to_public();
        data.account = Some(acct);
        Ok(public)
    }

    /// Локальное удаление аккаунта WARP с проверкой занятости ключа (B15, B18–B19).
    ///
    /// Возвращает удалённый аккаунт для последующего вызова [`Self::retire_account`]
    /// после успешной записи `ModuleData` через `awgm-store`.
    pub fn delete_account(
        data: &mut ModuleData,
        tunnels: &dyn TunnelDirectory,
    ) -> Result<Option<WarpAccount>, FreeVpnError> {
        let old = data.account.clone();
        if let Some(existing) = &old {
            let keys = tunnels.list_keys()?;
            let owners = key_owners_in_list(&keys, &data.tunnel_accounts, &existing.public_key);
            if let Some(owner) = owners.first() {
                return Err(FreeVpnError::KeyInUse(format!(
                    "ключ аккаунта используется туннелем {:?}",
                    owner.name
                )));
            }
        }
        data.account = None;
        Ok(old.filter(|e| e.has_token && e.token_origin.allows_remote_call()))
    }

    /// Валидация и чистая мутация конфигурации в `ModuleData` (B26, B37–B38).
    pub fn save_config(
        data: &mut ModuleData,
        tunnels: Option<&dyn TunnelDirectory>,
        mut input: FreeVpnConfig,
        salt: u64,
    ) -> Result<FreeVpnConfig, FreeVpnError> {
        input.awg.content_padding = normalize_content_padding(&input.awg.content_padding)?;
        let mut cfg = normalize_config(input);

        let mut seen_ids = BTreeSet::new();
        let mut seen_targets = BTreeMap::new();
        for (idx, p) in cfg.profiles.iter_mut().enumerate() {
            if p.id.is_empty() {
                p.id = format!("wp{:08x}{:02x}", salt as u32, idx);
            }
            if !seen_ids.insert(p.id.clone()) {
                return Err(FreeVpnError::InvalidInput(format!(
                    "повтор id профиля {}",
                    p.id
                )));
            }
            if p.target_id.is_empty() {
                return Err(FreeVpnError::InvalidInput(format!(
                    "профиль {:?} — не выбран туннель",
                    p.name
                )));
            }
            if p.name.is_empty() {
                p.name = format!("{}:{}", p.target_mode.as_str(), p.target_id);
            }
            if !p.enabled {
                continue;
            }
            let tkey = format!("{}/{}", p.target_mode.as_str(), p.target_id);
            if let Some(other) = seen_targets.insert(tkey, p.name.clone()) {
                return Err(FreeVpnError::InvalidInput(format!(
                    "туннель {} уже привязан к профилю {other:?}",
                    p.target_id
                )));
            }
            if !data.is_owned(&p.target_id) {
                return Err(FreeVpnError::NotOwned(format!(
                    "туннель {:?} не создан модулем freevpn",
                    p.target_id
                )));
            }
            if let Some(dir) = tunnels {
                let tun = dir.get_tunnel(p.target_mode, &p.target_id)?;
                if p.provider == ProviderKind::Warp {
                    check_owned_warp_target_exact(&tun, p.target_mode, &p.target_id, &data.owned)?;
                } else {
                    if tun.id != p.target_id || tun.mode != p.target_mode || !data.is_owned(&tun.id) {
                        return Err(FreeVpnError::NotOwned(format!(
                            "туннель {:?} не создан модулем freevpn",
                            p.target_id
                        )));
                    }
                    if tun.protected {
                        return Err(FreeVpnError::NotOwned(
                            "туннель защищён от изменений".to_owned(),
                        ));
                    }
                    if !tun.is_proton {
                        return Err(FreeVpnError::InvalidInput(
                            "целевой туннель не является туннелем ProtonVPN".to_owned(),
                        ));
                    }
                }
            }
        }
        if cfg.profile_mode == ProfileMode::Single
            && !cfg.active_profile_id.is_empty()
            && !seen_ids.contains(&cfg.active_profile_id)
        {
            cfg.active_profile_id.clear();
        }

        for (idx, v) in [
            &cfg.awg.i1,
            &cfg.awg.i2,
            &cfg.awg.i3,
            &cfg.awg.i4,
            &cfg.awg.i5,
        ]
        .into_iter()
        .enumerate()
        {
            if v.contains(['\r', '\n', '\0']) {
                return Err(FreeVpnError::InvalidInput(format!(
                    "I{} содержит перевод строки",
                    idx + 1
                )));
            }
        }

        let old_awg = data.config.awg.clone();
        let sig_prof = cfg.awg.signature_profile.trim().to_owned();
        match sig_prof.as_str() {
            "" | "none" => {
                cfg.awg.signature_profile = "none".to_owned();
                cfg.awg.i1.clear();
                cfg.awg.i2.clear();
                cfg.awg.i3.clear();
                cfg.awg.i4.clear();
                cfg.awg.i5.clear();
                cfg.awg.generated_domain.clear();
                validate_and_normalize_awg_signature(&mut cfg.awg)?;
            }
            "custom" => {
                cfg.awg.signature_profile = "custom".to_owned();
                cfg.awg.generated_domain.clear();
                check_signature_packets(&cfg.awg)?;
            }
            prof => {
                let canon = canonical_protocol(prof).ok_or_else(|| {
                    FreeVpnError::InvalidInput(format!("неизвестный профиль сигнатуры {prof:?}"))
                })?;
                cfg.awg.signature_profile = canon.to_owned();
                validate_and_normalize_awg_signature(&mut cfg.awg)?;
                let preset_changed = old_awg.signature_profile != cfg.awg.signature_profile
                    || norm_host_preset(&old_awg.signature_host_preset)
                        != norm_host_preset(&cfg.awg.signature_host_preset)
                    || old_awg.signature_domain.trim() != cfg.awg.signature_domain.trim();
                if preset_changed {
                    cfg.awg.i1.clear();
                    cfg.awg.i2.clear();
                    cfg.awg.i3.clear();
                    cfg.awg.i4.clear();
                    cfg.awg.i5.clear();
                    cfg.awg.generated_domain.clear();
                } else if cfg.awg.i1.is_empty() {
                    cfg.awg.i1 = old_awg.i1;
                    cfg.awg.i2 = old_awg.i2;
                    cfg.awg.i3 = old_awg.i3;
                    cfg.awg.i4 = old_awg.i4;
                    cfg.awg.i5 = old_awg.i5;
                    cfg.awg.generated_domain = old_awg.generated_domain;
                }
                ensure_signature(&mut cfg.awg, salt)?;
                check_signature_packets(&cfg.awg)?;
            }
        }

        data.config = normalize_config(cfg);
        Ok(data.config.clone())
    }

    /// Создаёт или обновляет WARP-туннель (`POST /api/m/freevpn/apply`, B16–B17, B39–B42).
    pub fn apply(
        data: &mut ModuleData,
        api: &mut dyn WarpApiClient,
        tunnels: &mut dyn TunnelDirectory,
        req: &ApplyRequest,
        active_scan_key: Option<&str>,
        new_secret_bytes: [u8; 32],
        salt: u64,
    ) -> Result<ApplyResult, FreeVpnError> {
        valid_endpoint(&req.endpoint)?;
        match req.action.as_str() {
            "create" => Self::apply_create(
                data,
                api,
                tunnels,
                req,
                active_scan_key,
                new_secret_bytes,
                salt,
            ),
            "swap" => Self::apply_swap(data, tunnels, req, salt),
            _ => Err(FreeVpnError::InvalidInput(
                "action должен быть create или swap".to_owned(),
            )),
        }
    }

    fn apply_create(
        data: &mut ModuleData,
        api: &mut dyn WarpApiClient,
        tunnels: &mut dyn TunnelDirectory,
        req: &ApplyRequest,
        active_scan_key: Option<&str>,
        new_secret_bytes: [u8; 32],
        salt: u64,
    ) -> Result<ApplyResult, FreeVpnError> {
        let executed = Self::execute_create(
            data,
            api,
            tunnels,
            req,
            CreateContext {
                active_scan_key,
                new_secret_bytes,
                salt,
                now_unix: 0,
            },
        )?;
        let res = executed.commit_to_data(data, salt);
        for old in executed.retired_accounts() {
            Self::retire_account(api, Some(old));
        }
        Ok(res)
    }

    /// Выполняет создание туннеля WARP вне мутатора хранилища (B16–B17, B39–B40).
    ///
    /// Возвращает [`ExecutedWarpCreate`] для последующей чистой идемпотентной фиксации
    /// через [`ExecutedWarpCreate::commit_to_data`]: при сбое записи `AWGM_DATA_FILE`
    /// туннель не создаётся повторно, а владение и `tunnel_accounts` не теряются.
    pub fn execute_create(
        data: &ModuleData,
        api: &mut dyn WarpApiClient,
        tunnels: &mut dyn TunnelDirectory,
        req: &ApplyRequest,
        ctx: CreateContext<'_>,
    ) -> Result<ExecutedWarpCreate, FreeVpnError> {
        let plan = Self::prepare_create(data, api, tunnels, req, ctx)?;
        let (mode, name, conf) = (plan.mode(), plan.name().to_owned(), plan.conf().to_owned());
        let created = match tunnels.create_tunnel(mode, &name, &conf) {
            Ok(t) => t,
            Err(err) => {
                plan.rollback(api);
                return Err(err);
            }
        };
        Ok(plan.finish(created))
    }

    /// Проверяет запрос и готовит конфигурацию WARP для `POST /tunnels`, не обращаясь к ядру (B39, B40).
    pub fn prepare_create(
        data: &ModuleData,
        api: &mut dyn WarpApiClient,
        tunnels: &dyn TunnelDirectory,
        req: &ApplyRequest,
        ctx: CreateContext<'_>,
    ) -> Result<WarpCreatePlan, FreeVpnError> {
        if has_control_bytes(&req.endpoint) {
            return Err(FreeVpnError::InvalidInput(
                "endpoint должен быть вида ip:port".to_owned(),
            ));
        }
        valid_endpoint(&req.endpoint)?;
        if req.action != "create" {
            return Err(FreeVpnError::InvalidInput(
                "ожидается action=\"create\"".to_owned(),
            ));
        }
        let primary = data
            .account
            .clone()
            .ok_or_else(|| FreeVpnError::NoAccount("учётная запись WARP не зарегистрирована".to_owned()))?;

        let protocol = Protocol::parse(&req.protocol)?;
        if req.mode == TargetMode::Native && protocol == Protocol::Wg {
            return Err(FreeVpnError::IncompatibleProtocol(
                "тип Native WG требует протокол AmneziaWG".to_owned(),
            ));
        }

        let awg = resolve_awg_for_conf(&data.config.awg, req.awg.as_ref(), protocol, ctx.salt)?;

        let mut name = if req.name.trim().is_empty() {
            "WARP".to_owned()
        } else {
            req.name.trim().to_owned()
        };
        if data.config.auto_rename
            && !req.colo.trim().is_empty()
            && let Some(derived) = derive_warp_tunnel_name(&name, &req.colo)
        {
            name = derived;
        }

        let addr_v4 = if req.address_v4.trim().is_empty() {
            primary.address_v4.clone()
        } else {
            normalize_tunnel_ipv4(&req.address_v4)?
        };

        // Определяем только явно исчезнувшие ID из текущего снимка data, чтобы не трогать
        // конкурентно созданные туннели и туннели с активной pending_ops (B16).
        let mut stale_tunnel_ids = BTreeSet::new();
        let mut retired_accounts = Vec::new();
        let mut live_tunnel_accounts = data.tunnel_accounts.clone();
        if let Ok(list) = tunnels.list_tunnels() {
            let alive: BTreeSet<String> = list.into_iter().map(|t| t.id).collect();
            for id in &data.owned {
                if !alive.contains(id) && !data.has_pending_op_by_id(id) {
                    stale_tunnel_ids.insert(id.clone());
                }
            }
            for ta in &data.tunnel_accounts {
                if !alive.contains(&ta.tunnel_id) && !data.has_pending_op_by_id(&ta.tunnel_id) {
                    stale_tunnel_ids.insert(ta.tunnel_id.clone());
                    let same_as_primary = (!ta.account.public_key.trim().is_empty()
                        && ta.account.public_key.trim() == primary.public_key.trim())
                        || (!ta.account.id.trim().is_empty()
                            && ta.account.id.trim() == primary.id.trim());
                    if ta.account.has_token && !same_as_primary {
                        retired_accounts.push(ta.account.clone());
                    }
                }
            }
            live_tunnel_accounts.retain(|ta| alive.contains(&ta.tunnel_id));
        }

        let mut warnings = Vec::new();
        let (tun_acct, account_reused, temp_created) = if req.reuse_account {
            let clean_primary = validate_account_for_conf(&primary)?;
            check_cross_provider_key_collision(data, &clean_primary.public_key)?;
            if ctx
                .active_scan_key
                .map(str::trim)
                .is_some_and(|k| !k.is_empty() && k == clean_primary.public_key.trim())
            {
                return Err(FreeVpnError::KeyInUse(
                    "ключом текущего аккаунта сейчас идёт скан".to_owned(),
                ));
            }
            let keys = tunnels.list_keys()?;
            let owners = key_owners_in_list(&keys, &live_tunnel_accounts, &clean_primary.public_key);
            if let Some(owner) = owners.first() {
                return Err(FreeVpnError::KeyInUse(format!(
                    "ключ текущего аккаунта уже используется туннелем {:?}",
                    owner.name
                )));
            }
            if clean_primary.license_unverified {
                warnings.push(LicenseWarning::Unverified);
            }
            (clean_primary, true, false)
        } else {
            let (priv_b64, pub_b64) = keypair_from_secret_bytes(ctx.new_secret_bytes);
            check_cross_provider_key_collision(data, &pub_b64)?;
            let mut fresh = api
                .register_new(&pub_b64, &priv_b64, "")
                .map_err(|e| e.to_domain_error())?;

            if should_carry_license(Some(&primary)) {
                match api.put_license(&fresh, &primary.license) {
                    Err(err) => warnings.push(err.license_warning()),
                    Ok(put_meta) => {
                        let get_meta = confirm_license_meta(api, &fresh);
                        apply_license_meta(&mut fresh, &primary.license, &put_meta, get_meta.as_ref());
                        if fresh.license_unverified {
                            warnings.push(LicenseWarning::Unverified);
                        } else if !fresh.warp_plus {
                            warnings.push(LicenseWarning::FreeTier);
                        }
                    }
                }
            } else if primary.warp_plus || primary.license_unverified {
                warnings.push(LicenseWarning::NoKey);
            }
            let clean_fresh = match validate_account_for_conf(&fresh) {
                Ok(c) => c,
                Err(err) => {
                    if fresh.has_token {
                        let _ = api.delete_registration(&fresh);
                    }
                    return Err(err);
                }
            };
            (clean_fresh, false, true)
        };

        let mut conf_acct = tun_acct.clone();
        conf_acct.address_v4 = addr_v4;
        let conf = build_conf_with_options(
            &conf_acct,
            &awg,
            protocol,
            req.endpoint.trim(),
            ConfOptions {
                mtu: DEFAULT_MTU,
                include_awg3: true,
                include_awg31: true,
                range_keepalive: req.mode == TargetMode::Kernel,
            },
        );

        Ok(WarpCreatePlan {
            mode: req.mode,
            name,
            conf,
            endpoint: req.endpoint.trim().to_owned(),
            tunnel_account: tun_acct,
            account_reused,
            warnings,
            protocol,
            filters: req.filters.clone(),
            enable_autopilot: req.enable_autopilot,
            stale_tunnel_ids,
            retired_accounts,
            temp_created,
            now_unix: ctx.now_unix,
        })
    }

    /// Подготавливает безопасное двухфазное обновление туннеля WARP (B41, B42).
    pub fn prepare_swap(
        data: &ModuleData,
        tunnels: &dyn TunnelDirectory,
        req: &ApplyRequest,
        salt: u64,
        now_unix: i64,
    ) -> Result<PreparedWarpSwap, FreeVpnError> {
        if has_control_bytes(&req.endpoint) {
            return Err(FreeVpnError::InvalidInput(
                "endpoint должен быть вида ip:port".to_owned(),
            ));
        }
        valid_endpoint(&req.endpoint)?;
        let endpoint = req.endpoint.as_str();
        if req.action != "swap" {
            return Err(FreeVpnError::InvalidInput(
                "ожидается action=\"swap\"".to_owned(),
            ));
        }
        let target_id = req.target_id.trim();
        if target_id.is_empty() {
            return Err(FreeVpnError::InvalidInput(
                "не указан target_id для обновления туннеля".to_owned(),
            ));
        }
        if data.has_pending_op(req.mode, target_id) {
            return Err(FreeVpnError::Conflict(format!(
                "для туннеля {target_id:?} уже есть незавершённая операция обновления"
            )));
        }

        let protocol = if !req.protocol.trim().is_empty() {
            Protocol::parse(&req.protocol)?
        } else if let Some(f) = &req.filters {
            f.protocol
        } else {
            Protocol::Awg
        };

        if req.mode == TargetMode::Native && protocol == Protocol::Wg {
            return Err(FreeVpnError::IncompatibleProtocol(
                "тип Native WG требует протокол AmneziaWG".to_owned(),
            ));
        }

        let cur = tunnels.get_tunnel(req.mode, target_id)?;
        check_owned_warp_target_exact(&cur, req.mode, target_id, &data.owned)?;

        let awg_opt = if protocol == Protocol::Wg {
            None
        } else {
            Some(resolve_awg_for_conf(
                &data.config.awg,
                req.awg.as_ref(),
                protocol,
                salt,
            )?)
        };

        let derived_name = if !req.colo.trim().is_empty() {
            derive_warp_tunnel_name(&cur.name, &req.colo)
        } else {
            None
        };

        let pending = PendingTunnelOp {
            kind: PendingOpKind::WarpSwap,
            target_mode: req.mode,
            target_id: target_id.to_owned(),
            profile_id: String::new(),
            old_endpoint: cur.endpoint.clone(),
            target_endpoint: endpoint.to_owned(),
            target_peer_public_key: String::new(),
            target_name: derived_name.clone().unwrap_or_default(),
            started_at_unix: now_unix,
            tunnel_applied: false,
        };

        Ok(PreparedWarpSwap {
            pending,
            swap_opts: SwapOptions {
                protocol: Some(protocol),
                awg: awg_opt,
                peer_public_key: None,
            },
            current_name: cur.name,
            derived_name,
        })
    }

    fn apply_swap(
        data: &ModuleData,
        tunnels: &mut dyn TunnelDirectory,
        req: &ApplyRequest,
        salt: u64,
    ) -> Result<ApplyResult, FreeVpnError> {
        let prepared = Self::prepare_swap(data, tunnels, req, salt, 0)?;
        let executed = prepared
            .execute(data, tunnels, data.config.auto_rename)
            .map_err(SwapExecError::into_error)?;
        Ok(executed.result)
    }

    /// Экспорт `.conf` основного аккаунта WARP по явному действию пользователя
    /// (единственное раскрытие `PrivateKey`, B45, B66).
    pub fn export_conf(
        data: &ModuleData,
        req: &ExportRequest,
        salt: u64,
    ) -> Result<ExportResult, FreeVpnError> {
        let acct = data.account.as_ref().ok_or_else(|| {
            FreeVpnError::NoAccount("учётная запись WARP не зарегистрирована".to_owned())
        })?;
        export_conf_for_account(acct, &data.config.awg, req, salt)
    }

    /// Экспорт `.conf` для конкретного собственного WARP-туннеля из `owned`/`tunnel_accounts` (B16, B45, B66).
    pub fn export_tunnel_conf(
        data: &ModuleData,
        mode: TargetMode,
        tunnel_id: &str,
        req: &ExportRequest,
        salt: u64,
    ) -> Result<ExportResult, FreeVpnError> {
        let acct = Self::select_account_for_tunnel(data, mode, tunnel_id)?;
        export_conf_for_account(acct, &data.config.awg, req, salt)
    }
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub(crate) fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) {
        return Err("нечётная длина hex-строки".to_owned());
    }
    let (pairs, _) = s.as_bytes().as_chunks::<2>();
    let mut out = Vec::with_capacity(pairs.len());
    for &[hi_b, lo_b] in pairs {
        let hi = hex_nibble(hi_b).ok_or_else(|| "некорректный hex-символ".to_owned())?;
        let lo = hex_nibble(lo_b).ok_or_else(|| "некорректный hex-символ".to_owned())?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
