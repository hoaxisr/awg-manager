//! Доменная логика Cloudflare WARP: типы учётных записей, конфигурация, ошибки API,
//! валидация (`validate`), сборка `.conf` и маскировка (`conf`), операции (`ops`).

mod conf;
mod ops;
mod validate;

use std::fmt;

use awgm_proto::tunnel::TunnelState;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zeroize::Zeroize;

use crate::error::FreeVpnError;
use crate::fetch::{FetchError, FetchRoute};
use crate::signature::GENERATED_PROFILES;

pub use crate::warp_import::parse_account_import;
pub use conf::{
    ConfOptions, ExportRequest, ExportResult, MAX_SCAN_SIGNATURE_RAW_BYTES, NESTED_SIGNATURE_MAX,
    adaptive_search_seconds, build_conf_with_options, check_signature_packets, cps_to_raw,
    current_unix_u32, derive_warp_tunnel_name, export_conf, export_tunnel_conf, fill_os_random,
    fit_signature_runtime, is_valid_colo_code, normalize_awg_params, normalize_config,
    normalize_content_padding, normalize_filters, sanitize_iface_name, signature_hex_runtime,
    validate_awg_params, validate_scan_iface_name,
};
pub(crate) use conf::normalize_code;
pub use ops::{
    ApplyRequest, ApplyResult, BeforeWrite, ExecutedWarpCreate, PreparedWarpSwap, SwapOptions,
    WarpCreatePlan,
    apply_config_patch, check_address_available, check_owned_warp_target_exact, delete_account,
    import_account, list_targets, may_interrupt_owners, pick_non_colliding_ipv4,
    prepare_create_reuse_account, set_address,
};
pub(crate) use ops::{
    check_key_free, key_owners_in_list, resolve_awg_for_conf, resolve_create_address_v4,
    resolve_create_name, validate_account_for_conf, validate_exclude_colos,
};
pub(crate) use validate::{
    has_control_bytes, hex_encode, normalize_imported_ipv6, parse_registration_response_with_patch,
    parse_rotation_account_response, preliminary_registration_account, registration_status,
};
pub use validate::{
    alt_api_base_for, bare_ip_host, canonical_base64, is_disallowed_relay_ip,
    is_disallowed_relay_literal_ip, is_valid_registration_id, keypair_from_secret_bytes,
    normalize_relay_base_url, normalize_tunnel_ipv4, public_key_of, valid_endpoint,
    valid_ipv4_endpoint,
};

/// Коды площадок, которые поиск сервера пропускает, пока пользователь не задал свои.
pub const DEFAULT_EXCLUDE_COLOS: &[&str] = &["DME", "LED"];

/// Публичный ключ серверов Cloudflare WARP.
pub const WARP_PEER_PUBLIC_KEY: &str = "bmXOC+F1FxEMF9dyiK2H5/1SUtzH0JuVo51h2wPfgyo=";

/// Адрес туннеля WARP по умолчанию.
pub const DEFAULT_TUNNEL_IPV4: &str = "172.16.0.2";

/// Базовый MTU туннеля WARP.
pub const DEFAULT_MTU: u16 = 1280;

/// Максимальный размер импортируемого текста аккаунта (64 КиБ).
pub const MAX_IMPORT_BYTES: usize = 64 * 1024;

/// Предел сырых байтов CPS-пакета `I1..I5`.
pub const MAX_CPS_RAW_BYTES: usize = 1500;

/// Предел одного тега `<r>/<rc>/<rd>` в `cps_to_raw`.
pub const MAX_CPS_RAND_TAG_BYTES: usize = 2048;

/// Потолок суммарной длины строк `I1..I5` (защита буфера netlink `awg setconf`).
pub const MAX_SIGNATURE_CHARS: usize = 3500;

/// Основной и запасной URL API Cloudflare WARP (`v0a4005`).
pub const API_BASE_PRIMARY: &str = "https://api.devices.cloudflare.com/v0a4005";
pub const API_BASE_ALT: &str = "https://api.cloudflareclient.com/v0a4005";

/// Безопасные параметры AWG 3.0 для Cloudflare WARP.
pub const WARP_REKEY_AFTER_TIME: &str = "100-120";
pub const WARP_REKEY_TIMEOUT: &str = "3-7";
pub const WARP_REJECT_AFTER_TIME: &str = "150-180";
pub const WARP_KEEPALIVE_TIMEOUT: &str = "5-15";
pub const WARP_MAX_HANDSHAKE_ATTEMPTS: &str = "15-20";
pub const WARP_JITTER_KEEPALIVE: &str = "25-35";

/// Тип управляемого туннеля в 3.0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetMode {
    #[default]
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
}

/// Происхождение токена WARP: официальный Cloudflare API, пользовательский relay
/// или неизвестное происхождение (fail closed: токен не отправляется по сети).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TokenOrigin {
    Official,
    CustomRelay(String),
    #[default]
    Unknown,
}

impl TokenOrigin {
    pub fn allows_remote_call(&self) -> bool {
        !matches!(self, Self::Unknown)
    }

    pub fn is_official(&self) -> bool {
        matches!(self, Self::Official)
    }

    pub fn to_public(&self) -> PublicTokenOrigin {
        match self {
            Self::Official => PublicTokenOrigin::Official,
            Self::CustomRelay(_) => PublicTokenOrigin::Relay,
            Self::Unknown => PublicTokenOrigin::Unknown,
        }
    }
}

/// Публичный признак происхождения токена без URL relay и секретов.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PublicTokenOrigin {
    Official,
    Relay,
    #[default]
    Unknown,
}

/// Внутренняя запись аккаунта WARP с секретами (хранится только в `AWGM_DATA_FILE`).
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
}

impl WarpAccount {
    pub fn can_retire_remotely(&self) -> bool {
        self.has_token
            && !self.id.is_empty()
            && !self.token.is_empty()
            && self.token_origin.allows_remote_call()
    }

    /// Публичная карточка аккаунта без секретных полей (компилятор гарантирует отсутствие секретов).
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

impl Serialize for WarpAccount {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let extra = usize::from(!matches!(self.token_origin, TokenOrigin::Unknown));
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
                    "противоречивое происхождение токена: official вместе с relayBase",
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
                    "противоречивое происхождение токена: unknown вместе с relayBase",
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

/// Публичная карточка аккаунта WARP для API (без секретов).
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

/// Индивидуальный аккаунт WARP, закреплённый за конкретным созданным туннелем (B16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TunnelAccount {
    pub tunnel_mode: TargetMode,
    pub tunnel_id: String,
    pub account: WarpAccount,
}

/// Мусор перед рукопожатием WARP: `(Jc, Jmin, Jmax)`.
///
/// Провайдер с DPI судит по первым пакетам потока и пропускает рукопожатие, если до него ушло не
/// меньше 7 пакетов (Jc и I1–I5 вместе). Замер 25.12.2026, 40 серверов, без сигнатуры: Jc 4 — ни
/// одного ответа, 6 — 1–2, 7 — 32–35, 10 — 32–36; 10 — с запасом.
pub const WARP_JUNK: (u16, u16, u16) = (10, 40, 70);

/// Параметры маскировки AmneziaWG для WARP.
/// Профиль — генератор из [`crate::signature`] (пустой `i1` означает «собрать при использовании»),
/// `"custom"` со своими `i1..i5` или `"none"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct AwgParams {
    pub signature_profile: String,
    pub jc: u16,
    pub jmin: u16,
    pub jmax: u16,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub i1: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub i2: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub i3: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub i4: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub i5: String,
    pub timing_jitter: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub content_padding: String,
    pub random_trailers: bool,
    pub disable_cookies: bool,
}

impl Default for AwgParams {
    fn default() -> Self {
        Self {
            signature_profile: GENERATED_PROFILES[0].to_owned(),
            jc: WARP_JUNK.0,
            jmin: WARP_JUNK.1,
            jmax: WARP_JUNK.2,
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

/// Частичное обновление `AwgParams` для `POST /config`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AwgParamsPatch {
    pub signature_profile: Option<String>,
    pub jc: Option<u16>,
    pub jmin: Option<u16>,
    pub jmax: Option<u16>,
    pub i1: Option<String>,
    pub i2: Option<String>,
    pub i3: Option<String>,
    pub i4: Option<String>,
    pub i5: Option<String>,
    pub timing_jitter: Option<bool>,
    pub content_padding: Option<String>,
    pub random_trailers: Option<bool>,
    pub disable_cookies: Option<bool>,
}

/// Фильтры подбора узлов ручного сканера WARP.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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

/// Конфигурация модуля `freevpn` (WARP + сканер и маскировка).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FreeVpnConfig {
    #[serde(default = "default_true")]
    pub auto_rename: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warp_api_route: Option<FetchRoute>,
    /// Явное имя интерфейса ядра (`link.kernel`) для сканера; пусто — маршрут по умолчанию.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scan_interface: String,
    /// Площадки, которые пропускает поиск сервера; пустой список — ни одной.
    #[serde(default = "default_exclude_colos")]
    pub exclude_colos: Vec<String>,
    #[serde(default)]
    pub awg: AwgParams,
}

fn default_true() -> bool {
    true
}

fn default_exclude_colos() -> Vec<String> {
    DEFAULT_EXCLUDE_COLOS.iter().map(|c| (*c).to_owned()).collect()
}

impl Default for FreeVpnConfig {
    fn default() -> Self {
        Self {
            auto_rename: true,
            warp_api_route: None,
            scan_interface: String::new(),
            exclude_colos: default_exclude_colos(),
            awg: AwgParams::default(),
        }
    }
}

/// Частичное обновление `POST /api/m/freevpn/config` (присваиваются только присланные поля).
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigPatch {
    #[serde(default)]
    pub auto_rename: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub warp_api_route: Option<Option<FetchRoute>>,
    #[serde(default)]
    pub scan_interface: Option<String>,
    #[serde(default)]
    pub exclude_colos: Option<Vec<String>>,
    #[serde(default)]
    pub awg: Option<AwgParamsPatch>,
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// Целевой туннель глазами модуля (`local_public_key` и `peer_public_key` не сериализуются).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelRef {
    pub mode: TargetMode,
    pub id: String,
    pub name: String,
    pub iface: String,
    pub endpoint: String,
    /// Код площадки сервера; у чужих туннелей пусто.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub colo: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub address_v4: String,
    #[serde(skip_serializing)]
    pub local_public_key: String,
    #[serde(skip_serializing)]
    pub peer_public_key: String,
    pub is_warp: bool,
    pub is_proton: bool,
    pub owned: bool,
    pub running: bool,
    pub state: TunnelState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub stale: bool,
    #[serde(default)]
    pub default_route: bool,
    pub protected: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub protect_reason: String,
}

/// Доступный маршрут для выбора интерфейса сканирования (`name` = `link.kernel`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteRef {
    pub name: String,
    pub label: String,
    pub kind: String,
    pub up: bool,
    pub default_route: bool,
    pub tunnel_id: String,
    pub tunnel_mode: TargetMode,
}

/// Источник параметров маскировки для копирования в настройках.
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
    /// Маскировку собрал модуль, и с тех пор её не меняли: своего у пользователя в ней нет.
    pub generated: bool,
    pub awg: AwgParams,
}

/// Снимок `GET /api/m/freevpn/targets` без секретов.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetsSnapshot {
    pub targets: Vec<TunnelRef>,
    pub obfuscation_sources: Vec<ObfuscationSource>,
    pub used_ipv4: Vec<String>,
    pub routes: Vec<RouteRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_route_tunnel_id: Option<String>,
}

/// Параметры регистрации WARP (`POST /account/register`).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RegisterRequest {
    pub force: bool,
    pub relay_url: String,
}

impl fmt::Debug for RegisterRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegisterRequest")
            .field("force", &self.force)
            .field("relay_url", &(!self.relay_url.is_empty()))
            .finish()
    }
}

/// Тарифные поля ответа Cloudflare API (`account`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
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

impl AccountMeta {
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

    pub fn is_confirmed(&self) -> bool {
        self.definite_tier().is_some()
    }
}

pub(crate) fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(|opt| opt.unwrap_or_default())
}

/// Предупреждения при переносе лицензии WARP+ на новый туннель.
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

/// Ошибка обращения к Cloudflare WARP API (HTTP, транспорт `awgm-fetch` или разбор ответа).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudflareApiError {
    Http {
        status: u16,
        cf_code: i32,
        cf_message: String,
        is_license_request: bool,
    },
    Transport {
        message: String,
        retryable: bool,
        ambiguous: bool,
        cancelled: bool,
    },
    Parse(String),
}

impl CloudflareApiError {
    pub fn from_response(status: u16, raw_body: &[u8], is_license_request: bool) -> Self {
        let (cf_code, cf_message) = parse_cf_api_error(raw_body);
        Self::Http {
            status,
            cf_code,
            cf_message,
            is_license_request,
        }
    }

    pub fn from_fetch_error(err: FetchError) -> Self {
        Self::Transport {
            retryable: err.is_retryable(),
            ambiguous: err.is_ambiguous(),
            cancelled: matches!(err, FetchError::Cancelled),
            message: err.message().to_owned(),
        }
    }

    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Http { status: 404, .. })
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Transport { cancelled: true, .. })
    }

    /// Могла ли удалённая мутация (`PATCH`) уже примениться на сервере до этой ошибки.
    pub fn is_ambiguous_mutation(&self) -> bool {
        match self {
            Self::Transport { ambiguous, .. } => *ambiguous,
            Self::Http { status, .. } => *status >= 500,
            Self::Parse(_) => true,
        }
    }

    pub fn is_applicable_license_status(&self) -> bool {
        matches!(
            self,
            Self::Http {
                status,
                is_license_request: true,
                ..
            } if (400..500).contains(status) && *status != 429
        )
    }

    pub fn is_permanent_license_error(&self) -> bool {
        match self {
            Self::Http {
                cf_code,
                cf_message,
                ..
            } if self.is_applicable_license_status() => {
                is_license_device_limit_error(*cf_code, cf_message)
                    || is_invalid_license_error(*cf_code, cf_message)
            }
            _ => false,
        }
    }

    /// Допустим ли переход на запасной хост Cloudflare (`api.cloudflareclient.com`):
    /// сеть/TLS, 403 (кроме явной ошибки лицензии), 429, 5xx.
    pub fn should_retry_fallback(&self) -> bool {
        match self {
            Self::Transport { retryable, .. } => *retryable,
            Self::Parse(_) => false,
            Self::Http { status, .. } => {
                if *status == 403 && self.is_permanent_license_error() {
                    return false;
                }
                *status == 403 || *status == 429 || *status >= 500
            }
        }
    }

    pub fn short_reason(&self) -> String {
        match self {
            Self::Http { status, .. } => format!("HTTP {status}"),
            Self::Transport { message, .. } | Self::Parse(message) => message.clone(),
        }
    }

    pub fn to_domain_error(&self) -> FreeVpnError {
        match self {
            Self::Transport { message, .. } => FreeVpnError::Upstream(message.clone()),
            Self::Parse(message) => FreeVpnError::Upstream(message.clone()),
            Self::Http { status: 429, .. } => FreeVpnError::RateLimited(
                "превышен лимит запросов Cloudflare API (HTTP 429)".to_owned(),
            ),
            Self::Http {
                status,
                cf_code,
                cf_message,
                ..
            } => {
                if self.is_applicable_license_status() {
                    if is_license_device_limit_error(*cf_code, cf_message) {
                        return FreeVpnError::LicenseDeviceLimit(format!(
                            "достигнут лимит устройств по ключу WARP+ (максимум 5) (HTTP {status})"
                        ));
                    }
                    if is_invalid_license_error(*cf_code, cf_message) {
                        return FreeVpnError::InvalidLicense(format!(
                            "неверный ключ лицензии WARP+ (HTTP {status})"
                        ));
                    }
                }
                if *cf_code != 0 {
                    FreeVpnError::Upstream(format!(
                        "Cloudflare API: HTTP {status} (код {cf_code})"
                    ))
                } else {
                    FreeVpnError::Upstream(format!("Cloudflare API: HTTP {status}"))
                }
            }
        }
    }

    pub fn license_warning(&self) -> LicenseWarning {
        if let Self::Http {
            cf_code,
            cf_message,
            ..
        } = self
            && self.is_applicable_license_status()
        {
            if is_license_device_limit_error(*cf_code, cf_message) {
                return LicenseWarning::DeviceLimit;
            }
            if is_invalid_license_error(*cf_code, cf_message) {
                return LicenseWarning::InvalidKey;
            }
        }
        LicenseWarning::NotApplied
    }
}

pub fn parse_cf_api_error(raw: &[u8]) -> (i32, String) {
    #[derive(Deserialize)]
    struct Item {
        #[serde(default)]
        code: i32,
        #[serde(default)]
        message: String,
    }
    #[derive(Deserialize)]
    struct Env {
        #[serde(default)]
        errors: Vec<Item>,
    }
    match serde_json::from_slice::<Env>(raw) {
        Ok(env) if !env.errors.is_empty() => {
            (env.errors[0].code, env.errors[0].message.trim().to_owned())
        }
        _ => (0, String::new()),
    }
}

pub fn is_license_device_limit_error(code: i32, msg: &str) -> bool {
    if code == 1014 {
        return true;
    }
    let low = msg.to_ascii_lowercase();
    (low.contains("too many") && low.contains("device"))
        || low.contains("device limit")
        || low.contains("maximum number of devices")
}

pub fn is_invalid_license_error(code: i32, msg: &str) -> bool {
    code == 1046 || msg.to_ascii_lowercase().contains("invalid license")
}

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

/// Двухфазная фиксация тарифа: только подтверждённый `GET /account` снимает `license_unverified`.
pub fn apply_license_meta(
    account: &mut WarpAccount,
    license: &str,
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
