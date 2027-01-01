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

use crate::address_holder::AddressHolder;
use crate::error::FreeVpnError;
use crate::fetch::{FetchError, FetchRoute};
use crate::scanner::is_false;
use crate::signature::GENERATED_PROFILES;
use crate::tunnel_status::Status;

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
    check_key_free, check_target_is_ours, key_owners_in_list, owners_of_keys, resolve_awg_for_conf, resolve_create_address_v4,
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

mod account;
mod api_error;
pub use account::{PublicTokenOrigin, PublicWarpAccount, TokenOrigin, TunnelAccount, WarpAccount};
pub use api_error::{CloudflareApiError, LicenseWarning, apply_license_meta, is_invalid_license_error, is_license_device_limit_error, parse_cf_api_error, should_carry_license};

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

/// Тип управляемого туннеля в 3.0. Что умеет роутер, знает панель и шлёт вид сама; без него — `Native`:
/// прошивка, которая его не умеет, откажет с причиной (B39).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetMode {
    Kernel,
    #[default]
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

    /// То же для туннеля вида `mode`: прошивка ведёт только AmneziaWG.
    pub fn parse_for(mode: TargetMode, raw: &str) -> Result<Self, FreeVpnError> {
        let protocol = Self::parse(raw)?;
        if mode == TargetMode::Native && protocol == Self::Wg {
            return Err(FreeVpnError::IncompatibleProtocol(
                "тип Native WG требует протокол AmneziaWG".to_owned(),
            ));
        }
        Ok(protocol)
    }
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
// Без `deny_unknown_fields`: в файле прежних сборок лежит `autoRename`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FreeVpnConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warp_api_route: Option<FetchRoute>,
    /// Путь запросов к Proton; свой, чтобы вход через туннель не менял путь регистрации WARP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proton_api_route: Option<FetchRoute>,
    /// Явное имя интерфейса ядра (`link.kernel`) для сканера; пусто — маршрут по умолчанию.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scan_interface: String,
    /// Площадки, которые пропускает поиск сервера; пустой список — ни одной.
    #[serde(default = "default_exclude_colos")]
    pub exclude_colos: Vec<String>,
    #[serde(default)]
    pub awg: AwgParams,
}

fn default_exclude_colos() -> Vec<String> {
    DEFAULT_EXCLUDE_COLOS.iter().map(|c| (*c).to_owned()).collect()
}

impl Default for FreeVpnConfig {
    fn default() -> Self {
        Self {
            warp_api_route: None,
            proton_api_route: None,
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
    #[serde(default, deserialize_with = "awgm_proto::body::present")]
    pub warp_api_route: Option<Option<FetchRoute>>,
    #[serde(default, deserialize_with = "awgm_proto::body::present")]
    pub proton_api_route: Option<Option<FetchRoute>>,
    #[serde(default)]
    pub scan_interface: Option<String>,
    #[serde(default)]
    pub exclude_colos: Option<Vec<String>>,
    #[serde(default)]
    pub awg: Option<AwgParamsPatch>,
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
    /// Модуль его ведёт: создал сам либо принял.
    pub owned: bool,
    /// Туннель пользователя, принятый модулем (B92).
    #[serde(skip_serializing_if = "is_false")]
    pub adopted: bool,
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

/// Строка `targets[]`: туннель и его состояние словами.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Target {
    #[serde(flatten)]
    pub tunnel: TunnelRef,
    pub status: Status,
}

impl std::ops::Deref for Target {
    type Target = TunnelRef;

    fn deref(&self) -> &TunnelRef {
        &self.tunnel
    }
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
    pub targets: Vec<Target>,
    pub obfuscation_sources: Vec<ObfuscationSource>,
    pub used_ipv4: Vec<String>,
    /// Кем занят адрес, если это туннель панели или подключение роутера.
    pub used_ipv4_by: Vec<AddressHolder>,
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
