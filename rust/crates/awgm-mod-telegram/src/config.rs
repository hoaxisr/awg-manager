//! Каноническая модель конфигурации 3.0, сетевые профили, RAM-бюджет,
//! патчи конфигурации, а также отрисовка и строгая валидация конфигов MTProto и `tproxy`.
//!
//! Покрывает пункты `B1`–`B4`, `B8`–`B10`, `B20`, `B30`, `B32`–`B33`,
//! `B53`–`B56`, `B80`, `B112`.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::address::{
    AddressError, effective_tls_domain, is_keendns_cloud_hostname, is_same_loopback_upstream,
    parse_loopback_http_upstream, parse_loopback_socket_addr, validate_base_path,
    validate_tproxy_hostname,
};
use crate::egress::{
    EgressError, UpstreamKind, UpstreamSpec, is_valid_upstream_device_name, normalize_upstreams,
    preserve_upstream_passwords, validate_upstreams,
};
use crate::ports::{
    DEFAULT_ADMIN_PORT, DEFAULT_DIRECT_PORT, DEFAULT_ENDPOINT_LISTEN_PORT, DEFAULT_LISTEN_PORT,
    PortError, PortPolicy, validate_direct_port_transition, validate_ports_and_upstreams,
};
use crate::secret::{
    MtProtoSecret, SecretError, decode_tproxy_profile_secret, validate_dummy_secret,
};
use crate::users::{
    DEFAULT_LEGACY_GRACE_SECS, TelegramUser, format_rfc3339_utc, is_legacy_expired,
    reconcile_expired_legacy,
};

/// Версия схемы постоянного файла данных модуля `telegram` в 3.0 (`BEHAVIOR.md`).
pub const CURRENT_SCHEMA_VERSION: u32 = 1;

/// Локальный адрес сырого MTProto-бэкенда по умолчанию (`B8`).
pub const DEFAULT_BACKEND: &str = "127.0.0.1:2398";

/// Порог ОЗУ роутера в МБ, при котором включается экономный бюджет веб-прокси (`B4`).
pub const LOW_RAM_THRESHOLD_MB: u32 = 350;

/// Верхний предел `carrier_batch_bytes` для loopback WebSocket в Telegram Desktop (`2 MiB`, `B56`).
pub const MAX_CARRIER_BATCH_BYTES: u32 = 2 * 1024 * 1024;

/// Нижний предел `carrier_batch_bytes` (`256 KiB`, `B56`).
pub const MIN_CARRIER_BATCH_BYTES: u32 = 256 * 1024;

/// Максимальный размер полезной нагрузки бинарного кадра (`1 MiB`, `B56`, `B57`).
pub const MAX_FRAME_PAYLOAD_BYTES: u32 = 1024 * 1024;

/// Ошибка конфигурации или валидации файлов `tproxy` (`B1`–`B4`, `B53`–`B56`, `B112`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ConfigError {
    /// Ошибка разбора строгого JSON (неизвестное поле, синтаксис или хвостовые байты, `B53`, `B112`).
    #[error("некорректный JSON конфигурации: {reason}")]
    InvalidJson { reason: String },
    /// Неподдерживаемая версия схемы данных (более новая, чем `CURRENT_SCHEMA_VERSION`).
    #[error("неподдерживаемая версия схемы {found} (поддерживается {expected})")]
    UnsupportedSchema { found: u32, expected: u32 },
    /// Неизвестный или неподдерживаемый сетевой профиль (включая `cdn_file_https`, `B3`, `Q8`).
    #[error("неподдерживаемый сетевой профиль '{preset}'")]
    UnsupportedPreset { preset: String },
    /// Ошибка проверки портов (`B5`–`B8`).
    #[error(transparent)]
    Port(#[from] PortError),
    /// Ошибка проверки исходящих каналов (`B32`–`B34`).
    #[error(transparent)]
    Egress(#[from] EgressError),
    /// Ошибка проверки адреса или домена (`B53`–`B55`).
    #[error(transparent)]
    Address(#[from] AddressError),
    /// Ошибка проверки секрета (`B15`, `B30`, `B56`).
    #[error(transparent)]
    Secret(#[from] SecretError),
    /// Ошибка проверки параметров веб-прокси (`tproxy`, `B53`–`B56`).
    #[error("ошибка конфигурации веб-прокси: {reason}")]
    InvalidTproxyConfig { reason: String },
}

/// Сценарий работы модуля `telegram` (`B1`, `B2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scenario {
    /// Оба режима одновременно (по умолчанию).
    #[default]
    Dual,
    /// Только прямой MTProto Fake-TLS (публичный веб-домен не требуется).
    DirectFakeTls,
    /// Только веб-прокси и локальный MTProto-бэкенд.
    CdnHttp,
}

impl Scenario {
    /// Включён ли прямой MTProto Fake-TLS при активном сервисе.
    pub fn includes_direct(self) -> bool {
        matches!(self, Self::Dual | Self::DirectFakeTls)
    }

    /// Включён ли локальный MTProto-бэкенд при активном сервисе.
    pub fn includes_raw(self) -> bool {
        matches!(self, Self::Dual | Self::CdnHttp)
    }

    /// Включён ли веб-прокси при активном сервисе.
    pub fn includes_web(self) -> bool {
        matches!(self, Self::Dual | Self::CdnHttp)
    }
}

/// Четыре поддерживаемых сетевых профиля веб-прокси (`B3`).
///
/// Неподдерживаемый в 3.0 профиль `cdn_file_https` намеренно исключён (`Q8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkPreset {
    /// CDN поверх облачного домена KeenDNS (`https-lanes`, 2 MiB, 32 MiB, 128 потоков).
    #[serde(rename = "cdn_keendns")]
    CdnKeenDns,
    /// CDN напрямую к белому IP (`https-lanes`, 512 KiB, 64 MiB, 256 потоков).
    CdnStatic,
    /// Прямой облачный домен KeenDNS без CDN (`websocket-lanes`, 256 KiB, 32 MiB, 128 потоков, `#1443`).
    #[serde(rename = "keendns")]
    KeenDns,
    /// Прямой белый IP/домен без CDN (`websocket-lanes`, 2 MiB, 64 MiB, 256 потоков).
    StaticIp,
}

impl NetworkPreset {
    /// Строковый идентификатор профиля.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CdnKeenDns => "cdn_keendns",
            Self::CdnStatic => "cdn_static",
            Self::KeenDns => "keendns",
            Self::StaticIp => "static_ip",
        }
    }

    /// Разбирает строковое имя профиля; отклоняет неизвестные имена и `cdn_file_https` (`B3`, `Q8`).
    pub fn parse(raw: &str) -> Result<Self, ConfigError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cdn_keendns" => Ok(Self::CdnKeenDns),
            "cdn_static" => Ok(Self::CdnStatic),
            "keendns" => Ok(Self::KeenDns),
            "static_ip" => Ok(Self::StaticIp),
            other => Err(ConfigError::UnsupportedPreset {
                preset: other.to_owned(),
            }),
        }
    }
}

/// Способ передачи данных веб-прокси (`B56`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CarrierMode {
    /// Базовый HTTPS (значение по умолчанию в парсере `tproxy` при пропущенном поле).
    #[serde(rename = "https")]
    Https,
    /// Параллельные полосы HTTPS.
    #[serde(rename = "https-lanes")]
    HttpsLanes,
    /// WebSocket (значение по умолчанию в конфигурации модуля).
    #[default]
    #[serde(rename = "websocket")]
    WebSocket,
    /// Параллельные полосы WebSocket.
    #[serde(rename = "websocket-lanes")]
    WebSocketLanes,
}

impl CarrierMode {
    /// Строковое представление для JSON конфигов исполнителя.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Https => "https",
            Self::HttpsLanes => "https-lanes",
            Self::WebSocket => "websocket",
            Self::WebSocketLanes => "websocket-lanes",
        }
    }

    /// Возвращает `true` для WebSocket-носителей (`websocket` и `websocket-lanes`, `#1443`).
    pub fn is_websocket(self) -> bool {
        matches!(self, Self::WebSocket | Self::WebSocketLanes)
    }
}

/// Параметры сетевого профиля веб-прокси (`B3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresetSpec {
    /// Идентификатор профиля.
    pub preset: NetworkPreset,
    /// Признак работы за CDN.
    pub is_cdn: bool,
    /// Способ передачи данных.
    pub carrier_mode: CarrierMode,
    /// Размер порции `carrier_batch_bytes`.
    pub carrier_batch_bytes: u32,
    /// Буфер на сессию `max_pending_per_session`.
    pub max_pending_per_session: u32,
    /// Потоков на сессию `max_streams_per_session`.
    pub max_streams_per_session: u32,
    /// Таймаут простоя (`idle`).
    pub idle_timeout: &'static str,
    /// Льготный срок переподключения (`reconnect_grace`).
    pub reconnect_grace: &'static str,
    /// Таймаут ожидания (`long_poll`).
    pub long_poll_timeout: &'static str,
}

/// Возвращает точную спецификацию одного из четырёх сетевых профилей (`B3`).
pub fn resolve_preset_spec(preset: NetworkPreset) -> PresetSpec {
    match preset {
        NetworkPreset::CdnKeenDns => PresetSpec {
            preset,
            is_cdn: true,
            carrier_mode: CarrierMode::HttpsLanes,
            carrier_batch_bytes: 2 * 1024 * 1024,
            max_pending_per_session: 32 * 1024 * 1024,
            max_streams_per_session: 128,
            idle_timeout: "300s",
            reconnect_grace: "120s",
            long_poll_timeout: "25s",
        },
        NetworkPreset::CdnStatic => PresetSpec {
            preset,
            is_cdn: true,
            carrier_mode: CarrierMode::HttpsLanes,
            carrier_batch_bytes: 512 * 1024,
            max_pending_per_session: 64 * 1024 * 1024,
            max_streams_per_session: 256,
            idle_timeout: "300s",
            reconnect_grace: "120s",
            long_poll_timeout: "20s",
        },
        NetworkPreset::KeenDns => PresetSpec {
            preset,
            is_cdn: false,
            carrier_mode: CarrierMode::WebSocketLanes,
            carrier_batch_bytes: 256 * 1024,
            max_pending_per_session: 32 * 1024 * 1024,
            max_streams_per_session: 128,
            idle_timeout: "180s",
            reconnect_grace: "120s",
            long_poll_timeout: "25s",
        },
        NetworkPreset::StaticIp => PresetSpec {
            preset,
            is_cdn: false,
            carrier_mode: CarrierMode::WebSocketLanes,
            carrier_batch_bytes: 2 * 1024 * 1024,
            max_pending_per_session: 64 * 1024 * 1024,
            max_streams_per_session: 256,
            idle_timeout: "300s",
            reconnect_grace: "90s",
            long_poll_timeout: "25s",
        },
    }
}

/// Описание эндпоинта веб-прокси (`B80`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WebProxyEndpoint {
    /// Идентификатор эндпоинта.
    pub id: String,
    /// Публичное доменное имя эндпоинта.
    pub hostname: String,
    /// Локальный порт слушателя (для встроенного или внешнего бэкенда).
    #[serde(default = "default_endpoint_listen_port")]
    pub listen_port: u16,
    /// Служебный порт (если используется).
    #[serde(default = "default_admin_port")]
    pub admin_port: u16,
    /// Необязательное описание.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Явно заданный сетевой профиль.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<NetworkPreset>,
    /// Явно заданный способ передачи.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carrier_mode: Option<CarrierMode>,
    /// Признак работы за CDN.
    #[serde(default)]
    pub is_cdn: bool,
    /// Признак активности эндпоинта.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Если `true`, мультиплексор маршрутизирует на `listen_port` без генерации конфига `tproxy` (`B80`).
    #[serde(default)]
    pub external_backend: bool,
    /// Опциональный loopback HTTP-адрес сайта прикрытия (`B8`, `B55`, `Q7`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub public_upstream: String,
    /// Опциональный префикс пути `base_path` (`B54`, `B85`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_path: String,
}

fn default_endpoint_listen_port() -> u16 {
    DEFAULT_ENDPOINT_LISTEN_PORT
}

fn default_admin_port() -> u16 {
    DEFAULT_ADMIN_PORT
}

fn default_true() -> bool {
    true
}

/// Каноническая конфигурация модуля `telegram` (схема v1, `BEHAVIOR.md`).
///
/// Реализация `Debug` скрывает все секреты (`secret`, `legacy_secret`,
/// секреты пользователей и пароли SOCKS5).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TelegramConfig {
    /// Версия схемы данных (`1`).
    pub schema: u32,
    /// Постоянный 32-байтный ключ подписи токенов `tproxy` в base64url без дополнения (`B31`).
    /// Хранится в `AWGM_DATA_FILE`, в публичные ответы и журнал не попадает.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_key: Option<String>,
    /// Включён ли прокси Telegram.
    pub enabled: bool,
    /// Активный сценарий работы (`B1`).
    #[serde(default)]
    pub scenario: Scenario,
    /// Сетевой профиль верхнего уровня (`B3`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_preset: Option<NetworkPreset>,
    /// Порт веб-прокси / мультиплексора (`8085`).
    #[serde(default = "default_listen_port")]
    pub listen_port: u16,
    /// Служебный порт (`8086`, см. `Q14`).
    #[serde(default = "default_admin_port")]
    pub admin_port: u16,
    /// Публичный домен (или список доменов через запятую).
    #[serde(default)]
    pub public_hostname: String,
    /// Прямой адрес MTProto (IP или домен, `B9`).
    #[serde(default)]
    pub direct_host: String,
    /// Прямой TCP-порт MTProto (`8443`, `B5`).
    #[serde(default = "default_direct_port")]
    pub direct_port: u16,
    /// Основной MTProto-секрет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<MtProtoSecret>,
    /// Прежний секрет на период плавной ротации (`B20`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_secret: Option<MtProtoSecret>,
    /// Срок истечения `legacy_secret` в RFC3339 UTC (`B20`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_expires_at: Option<String>,
    /// Локальный адрес сырого MTProto-бэкенда (`127.0.0.1:2398`).
    #[serde(default = "default_backend")]
    pub backend: String,
    /// Способ передачи веб-прокси по умолчанию (`websocket`).
    #[serde(default)]
    pub carrier_mode: CarrierMode,
    /// Имя исходящего интерфейса (когда список `upstreams` пуст, `B32`).
    #[serde(default)]
    pub upstream_device: String,
    /// Список взвешенных исходящих каналов (`B32`, `B33`).
    #[serde(default)]
    pub upstreams: Vec<UpstreamSpec>,
    /// Опциональный loopback HTTP-адрес сервера прикрытия (`B8`, `Q7`).
    #[serde(default)]
    pub cover_upstream: String,
    /// Домен маскировки Fake-TLS SNI (пустое значение → `ya.ru`, `B25`).
    #[serde(default)]
    pub tls_domain: String,
    /// Канонический список эндпоинтов веб-прокси (`B80`).
    #[serde(default)]
    pub endpoints: Vec<WebProxyEndpoint>,
    /// Канонический список пользователей (`B16`–`B19`).
    #[serde(default)]
    pub users: Vec<TelegramUser>,
}

fn default_listen_port() -> u16 {
    DEFAULT_LISTEN_PORT
}

fn default_direct_port() -> u16 {
    DEFAULT_DIRECT_PORT
}

fn default_backend() -> String {
    DEFAULT_BACKEND.to_owned()
}

impl Default for TelegramConfig {
    fn default() -> Self {
        Self {
            schema: CURRENT_SCHEMA_VERSION,
            token_key: None,
            enabled: false,
            scenario: Scenario::Dual,
            network_preset: None,
            listen_port: DEFAULT_LISTEN_PORT,
            admin_port: DEFAULT_ADMIN_PORT,
            public_hostname: String::new(),
            direct_host: String::new(),
            direct_port: DEFAULT_DIRECT_PORT,
            secret: None,
            legacy_secret: None,
            legacy_expires_at: None,
            backend: DEFAULT_BACKEND.to_owned(),
            carrier_mode: CarrierMode::WebSocket,
            upstream_device: String::new(),
            upstreams: Vec::new(),
            cover_upstream: String::new(),
            tls_domain: String::new(),
            endpoints: Vec::new(),
            users: Vec::new(),
        }
    }
}

impl fmt::Debug for TelegramConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelegramConfig")
            .field("schema", &self.schema)
            .field("token_key", &self.token_key.as_ref().map(|_| "[REDACTED]"))
            .field("enabled", &self.enabled)
            .field("scenario", &self.scenario)
            .field("network_preset", &self.network_preset)
            .field("listen_port", &self.listen_port)
            .field("admin_port", &self.admin_port)
            .field("public_hostname", &self.public_hostname)
            .field("direct_host", &self.direct_host)
            .field("direct_port", &self.direct_port)
            .field("secret", &self.secret.as_ref().map(|_| "[REDACTED]"))
            .field(
                "legacy_secret",
                &self.legacy_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("legacy_expires_at", &self.legacy_expires_at)
            .field("backend", &self.backend)
            .field("carrier_mode", &self.carrier_mode)
            .field("upstream_device", &self.upstream_device)
            .field("upstreams", &self.upstreams)
            .field("cover_upstream", &self.cover_upstream)
            .field("tls_domain", &self.tls_domain)
            .field("endpoints", &self.endpoints)
            .field("users", &self.users)
            .finish()
    }
}

impl TelegramConfig {
    /// Разбирает канонический JSON конфигурации с запретом неизвестных полей и хвостовых байт (`B112`).
    pub fn from_strict_json(raw: &str) -> Result<Self, ConfigError> {
        let cfg: Self = parse_strict_json(raw)?;
        if cfg.schema > CURRENT_SCHEMA_VERSION {
            return Err(ConfigError::UnsupportedSchema {
                found: cfg.schema,
                expected: CURRENT_SCHEMA_VERSION,
            });
        }
        Ok(cfg)
    }

    /// Включён ли прямой слушатель MTProto Fake-TLS (`B1`).
    pub fn is_direct_enabled(&self) -> bool {
        self.enabled && self.scenario.includes_direct()
    }

    /// Включён ли локальный сырой MTProto-бэкенд (`B1`).
    pub fn is_raw_enabled(&self) -> bool {
        self.enabled && self.scenario.includes_raw()
    }

    /// Включён ли веб-прокси (`B1`).
    pub fn is_web_enabled(&self) -> bool {
        self.enabled && self.scenario.includes_web()
    }

    /// Первый домен обслуживается внешним бэкендом: встроенный первичный `tproxy` не запускается (`#1489`).
    pub fn primary_is_external(&self) -> bool {
        self.endpoints.first().is_some_and(|ep| ep.external_backend)
    }

    /// Нужно ли открывать прямой TCP-порт на WAN-файрволе (`B44`).
    pub fn opens_direct_wan(&self) -> bool {
        self.is_direct_enabled() && !self.direct_host.trim().is_empty()
    }

    /// Эффективный прямой порт (по умолчанию `8443`).
    pub fn effective_direct_port(&self) -> u16 {
        if self.direct_port == 0 {
            DEFAULT_DIRECT_PORT
        } else {
            self.direct_port
        }
    }

    /// Возвращает эффективный список исходящих каналов (`B32`).
    ///
    /// Если `upstreams` пуст, строится один `direct`-канал из `upstream_device`.
    pub fn effective_upstreams(&self) -> Vec<UpstreamSpec> {
        if !self.upstreams.is_empty() {
            return normalize_upstreams(&self.upstreams);
        }
        let mut dev = self.upstream_device.trim().to_owned();
        if dev == "direct" {
            dev.clear();
        }
        vec![UpstreamSpec {
            id: "up-1".to_owned(),
            kind: UpstreamKind::Direct,
            device: dev,
            address: String::new(),
            username: String::new(),
            password: None,
            weight: 1,
            enabled: true,
        }]
    }

    /// Возвращает только включённые исходящие каналы (`B32`).
    pub fn enabled_upstreams(&self) -> Vec<UpstreamSpec> {
        self.effective_upstreams()
            .into_iter()
            .filter(|u| u.enabled)
            .collect()
    }

    /// Возвращает имя первичного исходящего устройства для обратной синхронизации поля `upstream_device`.
    pub fn primary_upstream_device(&self) -> String {
        let enabled = self.enabled_upstreams();
        let Some(first) = enabled.first() else {
            return String::new();
        };
        if first.kind != UpstreamKind::Direct {
            return String::new();
        }
        if first.device.is_empty() {
            "direct".to_owned()
        } else {
            first.device.clone()
        }
    }

    /// Возвращает дедуплицированный список активных секретов (включённые пользователи
    /// либо корневой `secret` при пустом списке пользователей + непросроченный `legacy_secret`,
    /// `B19`, `B20`, `B30`, `B38`).
    pub fn active_secrets(&self, now_unix_secs: i64) -> Vec<MtProtoSecret> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        let mut push_unique = |sec: &MtProtoSecret| {
            if seen.insert(sec.expose_hex().to_owned()) {
                out.push(sec.clone());
            }
        };

        if self.users.is_empty() {
            if let Some(secret) = &self.secret {
                push_unique(secret);
            }
        } else {
            for user in &self.users {
                if user.enabled {
                    push_unique(&user.secret);
                }
            }
        }
        if let Some(legacy) = &self.legacy_secret
            && !is_legacy_expired(self.legacy_expires_at.as_deref(), now_unix_secs)
        {
            push_unique(legacy);
        }
        out
    }

    /// Возвращает эндпоинты, для которых формируются клиентские ссылки и статусы (`B23`, `B26`).
    ///
    /// Пропускает эндпоинты с пустым `hostname`, а при наличии нескольких эндпоинтов — выключенные.
    pub fn linkable_endpoints(&self) -> Vec<WebProxyEndpoint> {
        let multi = self.endpoints.len() > 1;
        self.endpoints
            .iter()
            .filter(|ep| (!multi || ep.enabled) && !ep.hostname.trim().is_empty())
            .cloned()
            .collect()
    }

    /// Возвращает изолированную копию конфигурации (`B10`).
    pub fn snapshot_copy(&self) -> Self {
        self.clone()
    }
}

/// Выводит эффективный сетевой профиль эндпоинта по правилам Go `InferEndpointPreset` (`B3`).
pub fn infer_endpoint_preset(ep: &WebProxyEndpoint, cfg: &TelegramConfig) -> NetworkPreset {
    if let Some(preset) = ep.preset {
        return preset;
    }
    if let Some(np) = cfg.network_preset {
        return match np {
            NetworkPreset::CdnKeenDns | NetworkPreset::KeenDns => {
                if ep.is_cdn {
                    NetworkPreset::CdnKeenDns
                } else {
                    NetworkPreset::KeenDns
                }
            }
            NetworkPreset::CdnStatic | NetworkPreset::StaticIp => {
                if ep.is_cdn {
                    NetworkPreset::CdnStatic
                } else {
                    NetworkPreset::StaticIp
                }
            }
        };
    }

    let has_keen_cloud = is_keendns_cloud_hostname(&ep.hostname)
        || is_keendns_cloud_hostname(&cfg.direct_host)
        || is_keendns_cloud_hostname(&cfg.public_hostname)
        || cfg
            .endpoints
            .iter()
            .any(|other| is_keendns_cloud_hostname(&other.hostname));

    match (ep.is_cdn, has_keen_cloud) {
        (true, true) => NetworkPreset::CdnKeenDns,
        (true, false) => NetworkPreset::CdnStatic,
        (false, true) => NetworkPreset::KeenDns,
        (false, false) => NetworkPreset::StaticIp,
    }
}

/// Выводит эффективный `carrier_mode` для эндпоинта (`B3`).
pub fn effective_endpoint_carrier_mode(ep: &WebProxyEndpoint, cfg: &TelegramConfig) -> CarrierMode {
    if let Some(mode) = ep.carrier_mode {
        return mode;
    }
    if let Some(preset) = ep.preset {
        return resolve_preset_spec(preset).carrier_mode;
    }
    if cfg.network_preset.is_some() {
        let inferred = infer_endpoint_preset(ep, cfg);
        return resolve_preset_spec(inferred).carrier_mode;
    }
    cfg.carrier_mode
}

/// Разбирает патч-поле `networkPreset`: отсутствие поля → `None` (не менять),
/// `""` или `null` → `Some(None)` (очистить), валидное имя профиля → `Some(Some(preset))`.
fn deserialize_network_preset_patch<'de, D>(
    deserializer: D,
) -> Result<Option<Option<NetworkPreset>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    match raw {
        None => Ok(Some(None)),
        Some(s) if s.trim().is_empty() => Ok(Some(None)),
        Some(s) => NetworkPreset::parse(&s)
            .map(|p| Some(Some(p)))
            .map_err(serde::de::Error::custom),
    }
}

/// Патч обновления конфигурации (`PUT /api/m/telegram/config`) с запретом неизвестных полей (`B9`, `B112`).
///
/// Отсутствие поля `directHost` сохраняет прежний адрес; передача `Some("")` очищает `directHost`.
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigPatch {
    /// Включить или выключить сервис.
    pub enabled: Option<bool>,
    /// Новый сценарий.
    pub scenario: Option<Scenario>,
    /// Новый сетевой профиль (`None` — не менять, `Some(None)` — очистить пустой строкой `""`/`null`, `Some(Some(p))` — задать).
    #[serde(default, deserialize_with = "deserialize_network_preset_patch")]
    pub network_preset: Option<Option<NetworkPreset>>,
    /// Новый порт веб-прокси / мультиплексора.
    pub listen_port: Option<u16>,
    /// Новый служебный порт.
    pub admin_port: Option<u16>,
    /// Новый публичный домен.
    pub public_hostname: Option<String>,
    /// Обновление `directHost`: `None` — сохранить прежний, `Some("")` — очистить (`B9`).
    pub direct_host: Option<String>,
    /// Новый прямой TCP-порт MTProto.
    pub direct_port: Option<u16>,
    /// Новый основной секрет (вручную, с переносом старого в `legacy_secret` на 7 суток, `B20`).
    pub secret: Option<String>,
    /// Новый локальный адрес сырого MTProto-бэкенда.
    pub backend: Option<String>,
    /// Новый способ передачи веб-прокси.
    pub carrier_mode: Option<CarrierMode>,
    /// Новое исходящее устройство (если `upstreams` не передан).
    pub upstream_device: Option<String>,
    /// Новый список исходящих каналов (`B32`, `B33`).
    pub upstreams: Option<Vec<UpstreamSpec>>,
    /// Новый `coverUpstream` (`B8`, `Q7`).
    pub cover_upstream: Option<String>,
    /// Новый домен маскировки Fake-TLS.
    pub tls_domain: Option<String>,
    /// Новый список эндпоинтов веб-прокси (`B80`).
    pub endpoints: Option<Vec<WebProxyEndpoint>>,
}

impl fmt::Debug for ConfigPatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfigPatch")
            .field("enabled", &self.enabled)
            .field("scenario", &self.scenario)
            .field("network_preset", &self.network_preset)
            .field("listen_port", &self.listen_port)
            .field("admin_port", &self.admin_port)
            .field("public_hostname", &self.public_hostname)
            .field("direct_host", &self.direct_host)
            .field("direct_port", &self.direct_port)
            .field("secret", &self.secret.as_ref().map(|_| "[REDACTED]"))
            .field("backend", &self.backend)
            .field("carrier_mode", &self.carrier_mode)
            .field("upstream_device", &self.upstream_device)
            .field("upstreams", &self.upstreams)
            .field("cover_upstream", &self.cover_upstream)
            .field("tls_domain", &self.tls_domain)
            .field("endpoints", &self.endpoints)
            .finish()
    }
}

impl ConfigPatch {
    /// Разбирает патч из строгого JSON с отказом на неизвестных полях и хвостовых данных (`B112`).
    pub fn from_strict_json(raw: &str) -> Result<Self, ConfigError> {
        parse_strict_json(raw)
    }
}

/// Применяет патч к конфигурации с полной предварительной проверкой до возврата результата (`B6`–`B9`, `B20`, `B32`–`B33`).
///
/// Исходная конфигурация не мутируется; при любой ошибке возвращается `Err`.
pub fn apply_config_patch(
    current: &TelegramConfig,
    patch: ConfigPatch,
    port_policy: &PortPolicy,
    now_unix_secs: i64,
) -> Result<TelegramConfig, ConfigError> {
    let mut next = current.clone();

    if let Some(enabled) = patch.enabled {
        next.enabled = enabled;
    }
    if let Some(scenario) = patch.scenario {
        next.scenario = scenario;
    }
    if let Some(preset_opt) = patch.network_preset {
        next.network_preset = preset_opt;
    }
    if let Some(endpoints) = patch.endpoints {
        // #1489: проверяем новые/изменённые включённые домены до записи и запуска;
        // пустое имя допустимо у первого эндпоинта, а уже сохранённое имя другим правкам не мешает.
        for (idx, ep) in endpoints.iter().enumerate() {
            let trimmed = ep.hostname.trim();
            let already_saved = if current.endpoints.is_empty() {
                !current.public_hostname.trim().is_empty()
                    && current.public_hostname.trim().eq_ignore_ascii_case(trimmed)
            } else {
                current
                    .endpoints
                    .iter()
                    .any(|old| old.enabled && old.hostname.trim().eq_ignore_ascii_case(trimmed))
            };
            if !ep.enabled || (idx == 0 && trimmed.is_empty()) || already_saved {
                continue;
            }
            validate_tproxy_hostname(&trimmed.to_ascii_lowercase())?;
        }
        next.endpoints = normalize_endpoints(endpoints, &next);
        if let Some(first) = next.endpoints.first() {
            if !first.hostname.trim().is_empty() {
                next.public_hostname = first.hostname.clone();
            }
            if patch.network_preset.is_none() && first.preset.is_some() {
                next.network_preset = first.preset;
            }
        }
    }
    if let Some(pub_host) = patch.public_hostname {
        let trimmed = pub_host.trim();
        if !trimmed.is_empty() {
            next.public_hostname = trimmed.to_owned();
        }
    }
    if let Some(direct_host) = patch.direct_host {
        // B9: явная передача "" очищает direct_host и отключает открытие прямого порта на WAN.
        next.direct_host = direct_host.trim().to_owned();
    }
    if let Some(direct_port) = patch.direct_port
        && direct_port > 0
    {
        next.direct_port = direct_port;
    }

    validate_direct_port_transition(current, &next, port_policy)?;

    if let Some(raw_secret) = patch.secret.as_deref().map(str::trim)
        && !raw_secret.is_empty()
    {
        let normalized = MtProtoSecret::normalize(raw_secret)?;
        if current.secret.as_ref() != Some(&normalized) {
            let mut target_prev = None;
            if !next.users.is_empty() {
                let target_idx = next
                    .users
                    .iter()
                    .position(|u| u.id == "default" || current.secret.as_ref() == Some(&u.secret))
                    .unwrap_or(0);
                if next
                    .users
                    .iter()
                    .enumerate()
                    .any(|(idx, u)| idx != target_idx && u.secret == normalized)
                {
                    return Err(ConfigError::InvalidTproxyConfig {
                        reason: "новый основной секрет уже используется другим пользователем"
                            .to_owned(),
                    });
                }
                if next.users[target_idx].secret != normalized {
                    target_prev = Some(next.users[target_idx].secret.clone());
                    next.users[target_idx].secret = normalized.clone();
                }
            }
            let effective_legacy = current
                .secret
                .clone()
                .or(target_prev)
                .filter(|prev| prev != &normalized);
            if let Some(legacy) = effective_legacy {
                next.legacy_secret = Some(legacy);
                next.legacy_expires_at = Some(format_rfc3339_utc(
                    now_unix_secs.saturating_add(DEFAULT_LEGACY_GRACE_SECS),
                ));
            }
            next.secret = Some(normalized);
        }
    }

    if let Some(listen_port) = patch.listen_port
        && listen_port > 0
    {
        next.listen_port = listen_port;
    }
    if let Some(admin_port) = patch.admin_port
        && admin_port > 0
    {
        next.admin_port = admin_port;
    }
    if let Some(backend) = patch.backend {
        let trimmed = backend.trim();
        if !trimmed.is_empty() {
            parse_loopback_socket_addr(trimmed)?;
            next.backend = trimmed.to_owned();
        }
    }
    if let Some(carrier) = patch.carrier_mode {
        next.carrier_mode = carrier;
    } else if let Some(Some(preset)) = patch.network_preset {
        next.carrier_mode = resolve_preset_spec(preset).carrier_mode;
    }

    if let Some(upstreams) = patch.upstreams {
        if !upstreams.is_empty() {
            let norm =
                preserve_upstream_passwords(normalize_upstreams(&upstreams), &current.upstreams);
            validate_upstreams(&norm)?;
            next.upstreams = norm;
            next.upstream_device = next.primary_upstream_device();
        } else {
            next.upstreams.clear();
            if let Some(upstream_device) = patch.upstream_device {
                let trimmed = upstream_device.trim().to_owned();
                if !trimmed.is_empty()
                    && trimmed != "direct"
                    && !is_valid_upstream_device_name(&trimmed)
                {
                    return Err(ConfigError::Egress(EgressError::InvalidDeviceName {
                        device: trimmed,
                    }));
                }
                next.upstream_device = trimmed;
            } else {
                next.upstream_device = next.primary_upstream_device();
            }
        }
    } else if let Some(upstream_device) = patch.upstream_device {
        let trimmed = upstream_device.trim().to_owned();
        if !trimmed.is_empty()
            && trimmed != "direct"
            && !is_valid_upstream_device_name(&trimmed)
        {
            return Err(ConfigError::Egress(EgressError::InvalidDeviceName {
                device: trimmed,
            }));
        }
        next.upstream_device = trimmed.clone();
        if !next.upstreams.is_empty() && trimmed != current.upstream_device {
            next.upstreams.clear();
        }
    }

    if let Some(cover) = patch.cover_upstream {
        next.cover_upstream = cover.trim().to_owned();
    }
    if let Some(tls_domain) = patch.tls_domain {
        let trimmed = tls_domain.trim();
        if !trimmed.is_empty() {
            next.tls_domain = trimmed.to_owned();
        }
    }

    reconcile_expired_legacy(&mut next, now_unix_secs);
    validate_ports_and_upstreams(&next)?;

    Ok(next)
}

fn normalize_endpoints(
    mut endpoints: Vec<WebProxyEndpoint>,
    cfg: &TelegramConfig,
) -> Vec<WebProxyEndpoint> {
    for (idx, ep) in endpoints.iter_mut().enumerate() {
        if ep.id.trim().is_empty() {
            ep.id = format!("ep-{}", idx + 1);
        } else {
            ep.id = ep.id.trim().to_owned();
        }
        ep.hostname = ep.hostname.trim().to_owned();
        ep.public_upstream = ep.public_upstream.trim().to_owned();
        ep.base_path = ep.base_path.trim().to_owned();
        if ep.preset.is_none() && cfg.network_preset.is_some() {
            ep.preset = Some(infer_endpoint_preset(ep, cfg));
        }
        if let Some(preset) = ep.preset {
            let spec = resolve_preset_spec(preset);
            ep.is_cdn = spec.is_cdn;
            if ep.carrier_mode.is_none() {
                ep.carrier_mode = Some(spec.carrier_mode);
            }
        }
        if ep.listen_port == 0
            || (!ep.external_backend && idx > 0 && (8080..9000).contains(&ep.listen_port))
        {
            ep.listen_port = if idx == 0 {
                DEFAULT_ENDPOINT_LISTEN_PORT
            } else {
                18084u16.saturating_add(((idx - 1) as u16).saturating_mul(3))
            };
        }
        if !ep.external_backend
            && (ep.admin_port == 0 || (idx > 0 && (8080..9000).contains(&ep.admin_port)))
        {
            ep.admin_port = if idx == 0 {
                DEFAULT_ADMIN_PORT
            } else {
                18086u16.saturating_add(((idx - 1) as u16).saturating_mul(3))
            };
        }
    }
    endpoints
}

/// Отрисованная спецификация локального исполнителя MTProto (`B1`, `B2`, `B30`, `B38`).
///
/// Реализация `Debug` скрывает все секреты.
#[derive(Clone, PartialEq, Eq)]
pub struct RenderedMtProtoConfig {
    /// Включён ли прямой слушатель Fake-TLS.
    pub direct_enabled: bool,
    /// Адрес прямого слушателя (`0.0.0.0:<direct_port>`).
    pub direct_listen: Option<String>,
    /// Включён ли локальный сырой слушатель для веб-прокси.
    pub raw_enabled: bool,
    /// Адрес локального сырого слушателя (`127.0.0.1:2398` или `backend`).
    pub raw_listen: Option<String>,
    /// Эффективный домен маскировки Fake-TLS (`ya.ru` по умолчанию).
    pub effective_tls_domain: String,
    /// Список принимаемых секретов (если пользователей нет или все выключены — содержит `dummy_secret`).
    pub secrets: Vec<MtProtoSecret>,
    /// Признак использования секрета-заглушки вместо пользовательских секретов (`B30`).
    pub using_dummy_secret: bool,
    /// Активные исходящие каналы.
    pub enabled_upstreams: Vec<UpstreamSpec>,
}

impl fmt::Debug for RenderedMtProtoConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenderedMtProtoConfig")
            .field("direct_enabled", &self.direct_enabled)
            .field("direct_listen", &self.direct_listen)
            .field("raw_enabled", &self.raw_enabled)
            .field("raw_listen", &self.raw_listen)
            .field("effective_tls_domain", &self.effective_tls_domain)
            .field("secrets_count", &self.secrets.len())
            .field("using_dummy_secret", &self.using_dummy_secret)
            .field("enabled_upstreams", &self.enabled_upstreams)
            .finish()
    }
}

/// Строит конфигурацию локального исполнителя MTProto по канонической конфигурации (`B1`, `B2`, `B30`, `B38`).
pub fn render_mtproto_config(
    cfg: &TelegramConfig,
    dummy_secret: &MtProtoSecret,
    now_unix_secs: i64,
) -> Result<RenderedMtProtoConfig, ConfigError> {
    let direct_enabled = cfg.is_direct_enabled();
    let raw_enabled = cfg.is_raw_enabled();
    let raw_addr = if cfg.backend.trim().is_empty() {
        DEFAULT_BACKEND.to_owned()
    } else {
        cfg.backend.trim().to_owned()
    };
    if raw_enabled {
        parse_loopback_socket_addr(&raw_addr)?;
    }

    let active = cfg.active_secrets(now_unix_secs);
    let (secrets, using_dummy_secret) = if active.is_empty() {
        let user_refs: Vec<&MtProtoSecret> = cfg.users.iter().map(|u| &u.secret).collect();
        validate_dummy_secret(dummy_secret, &user_refs)?;
        (vec![dummy_secret.clone()], true)
    } else {
        (active, false)
    };

    Ok(RenderedMtProtoConfig {
        direct_enabled,
        direct_listen: direct_enabled.then(|| format!("0.0.0.0:{}", cfg.effective_direct_port())),
        raw_enabled,
        raw_listen: raw_enabled.then_some(raw_addr),
        effective_tls_domain: effective_tls_domain(&cfg.tls_domain),
        secrets,
        using_dummy_secret,
        enabled_upstreams: cfg.enabled_upstreams(),
    })
}

/// Глобальные лимиты конфигурации `tproxy` (`B4`, `B56`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TproxyLimits {
    #[serde(default = "default_max_header_bytes")]
    pub max_header_bytes: u32,
    #[serde(default = "default_max_body_bytes")]
    pub max_body_bytes: u32,
    #[serde(default = "default_max_frame_payload")]
    pub max_frame_payload: u32,
    #[serde(default = "default_carrier_batch_bytes")]
    pub carrier_batch_bytes: u32,
    #[serde(default = "default_max_streams_per_session")]
    pub max_streams_per_session: u32,
    #[serde(default = "default_max_closed_stream_ids")]
    pub max_closed_stream_ids: u32,
    #[serde(default = "default_max_pending_per_session")]
    pub max_pending_per_session: u32,
    #[serde(default = "default_max_pending_global")]
    pub max_pending_global: u32,
    #[serde(default = "default_max_pending_items_per_session")]
    pub max_pending_items_per_session: u32,
    #[serde(default = "default_max_pending_items_global")]
    pub max_pending_items_global: u32,
    #[serde(default)]
    pub max_sessions_per_ip: u32,
    #[serde(default = "default_max_sessions_global")]
    pub max_sessions_global: u32,
    #[serde(default = "default_max_streams_global")]
    pub max_streams_global: u32,
    #[serde(default = "default_max_backend_dials")]
    pub max_backend_dials_in_flight: u32,
    #[serde(default = "default_new_sessions_per_min")]
    pub new_sessions_per_minute: u32,
    #[serde(default = "default_new_sessions_burst")]
    pub new_sessions_burst: u32,
    #[serde(default = "default_new_streams_per_min")]
    pub new_streams_per_minute: u32,
    #[serde(default = "default_new_streams_burst")]
    pub new_streams_burst: u32,
    #[serde(default)]
    pub max_bootstraps_per_ip: u32,
    #[serde(default = "default_max_bootstraps_global")]
    pub max_bootstraps_global: u32,
    #[serde(default = "default_new_bootstraps_per_min")]
    pub new_bootstraps_per_minute: u32,
    #[serde(default = "default_new_bootstraps_burst")]
    pub new_bootstraps_burst: u32,
    #[serde(default = "default_max_profiles")]
    pub max_profiles: u32,
}

fn default_max_header_bytes() -> u32 {
    16 * 1024
}
fn default_max_body_bytes() -> u32 {
    2 * 1024 * 1024
}
fn default_max_frame_payload() -> u32 {
    1024 * 1024
}
fn default_carrier_batch_bytes() -> u32 {
    2 * 1024 * 1024
}
fn default_max_streams_per_session() -> u32 {
    128
}
fn default_max_closed_stream_ids() -> u32 {
    4096
}
fn default_max_pending_per_session() -> u32 {
    32 * 1024 * 1024
}
fn default_max_pending_global() -> u32 {
    512 * 1024 * 1024
}
fn default_max_pending_items_per_session() -> u32 {
    16 * 1024
}
fn default_max_pending_items_global() -> u32 {
    256 * 1024
}
fn default_max_sessions_global() -> u32 {
    128
}
fn default_max_streams_global() -> u32 {
    4096
}
fn default_max_backend_dials() -> u32 {
    256
}
fn default_new_sessions_per_min() -> u32 {
    600
}
fn default_new_sessions_burst() -> u32 {
    128
}
fn default_new_streams_per_min() -> u32 {
    6000
}
fn default_new_streams_burst() -> u32 {
    512
}
fn default_max_bootstraps_global() -> u32 {
    512
}
fn default_new_bootstraps_per_min() -> u32 {
    1200
}
fn default_new_bootstraps_burst() -> u32 {
    256
}
fn default_max_profiles() -> u32 {
    32
}

impl Default for TproxyLimits {
    fn default() -> Self {
        Self {
            max_header_bytes: default_max_header_bytes(),
            max_body_bytes: default_max_body_bytes(),
            max_frame_payload: default_max_frame_payload(),
            carrier_batch_bytes: default_carrier_batch_bytes(),
            max_streams_per_session: default_max_streams_per_session(),
            max_closed_stream_ids: default_max_closed_stream_ids(),
            max_pending_per_session: default_max_pending_per_session(),
            max_pending_global: default_max_pending_global(),
            max_pending_items_per_session: default_max_pending_items_per_session(),
            max_pending_items_global: default_max_pending_items_global(),
            max_sessions_per_ip: 0,
            max_sessions_global: default_max_sessions_global(),
            max_streams_global: default_max_streams_global(),
            max_backend_dials_in_flight: default_max_backend_dials(),
            new_sessions_per_minute: default_new_sessions_per_min(),
            new_sessions_burst: default_new_sessions_burst(),
            new_streams_per_minute: default_new_streams_per_min(),
            new_streams_burst: default_new_streams_burst(),
            max_bootstraps_per_ip: 0,
            max_bootstraps_global: default_max_bootstraps_global(),
            new_bootstraps_per_minute: default_new_bootstraps_per_min(),
            new_bootstraps_burst: default_new_bootstraps_burst(),
            max_profiles: default_max_profiles(),
        }
    }
}

/// Ограничения отдельного профиля веб-прокси (`B56`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileLimits {
    #[serde(default)]
    pub max_sessions: u32,
    #[serde(default)]
    pub max_streams: u32,
    #[serde(default)]
    pub max_backend_dials_in_flight: u32,
    #[serde(default)]
    pub new_sessions_per_minute: u32,
    #[serde(default)]
    pub new_sessions_burst: u32,
    #[serde(default)]
    pub new_streams_per_minute: u32,
    #[serde(default)]
    pub new_streams_burst: u32,
    #[serde(default)]
    pub max_streams_per_session: u32,
    #[serde(default)]
    pub max_pending_per_session: u32,
}

impl ProfileLimits {
    /// Заполняет нулевые лимиты профиля глобальными пределами с учётом потолка `max_streams` (`B56`).
    pub fn with_defaults(&self, global: &TproxyLimits) -> Self {
        let max_sessions = if self.max_sessions == 0 {
            global.max_sessions_global
        } else {
            self.max_sessions
        };
        let max_streams = if self.max_streams == 0 {
            global.max_streams_global
        } else {
            self.max_streams
        };
        let max_backend_dials_in_flight = if self.max_backend_dials_in_flight == 0 {
            global.max_backend_dials_in_flight.min(max_streams)
        } else {
            self.max_backend_dials_in_flight
        };
        let new_sessions_per_minute = if self.new_sessions_per_minute == 0 {
            global.new_sessions_per_minute
        } else {
            self.new_sessions_per_minute
        };
        let new_sessions_burst = if self.new_sessions_burst == 0 {
            global.new_sessions_burst
        } else {
            self.new_sessions_burst
        };
        let new_streams_per_minute = if self.new_streams_per_minute == 0 {
            global.new_streams_per_minute
        } else {
            self.new_streams_per_minute
        };
        let new_streams_burst = if self.new_streams_burst == 0 {
            global.new_streams_burst
        } else {
            self.new_streams_burst
        };
        let max_streams_per_session = if self.max_streams_per_session == 0 {
            global.max_streams_per_session.min(max_streams)
        } else {
            self.max_streams_per_session
        };
        let max_pending_per_session = if self.max_pending_per_session == 0 {
            global.max_pending_per_session
        } else {
            self.max_pending_per_session
        };
        Self {
            max_sessions,
            max_streams,
            max_backend_dials_in_flight,
            new_sessions_per_minute,
            new_sessions_burst,
            new_streams_per_minute,
            new_streams_burst,
            max_streams_per_session,
            max_pending_per_session,
        }
    }

    /// Проверяет, что лимиты профиля не превышают глобальные потолки и собственный `max_streams` (`B56`).
    pub fn validate_against_global(&self, global: &TproxyLimits) -> Result<(), ConfigError> {
        let checks = [
            ("max_sessions", self.max_sessions, global.max_sessions_global),
            ("max_streams", self.max_streams, global.max_streams_global),
            (
                "max_backend_dials_in_flight",
                self.max_backend_dials_in_flight,
                global.max_backend_dials_in_flight,
            ),
            (
                "new_sessions_per_minute",
                self.new_sessions_per_minute,
                global.new_sessions_per_minute,
            ),
            (
                "new_sessions_burst",
                self.new_sessions_burst,
                global.new_sessions_burst,
            ),
            (
                "new_streams_per_minute",
                self.new_streams_per_minute,
                global.new_streams_per_minute,
            ),
            (
                "new_streams_burst",
                self.new_streams_burst,
                global.new_streams_burst,
            ),
            (
                "max_streams_per_session",
                self.max_streams_per_session,
                global.max_streams_per_session,
            ),
            (
                "max_pending_per_session",
                self.max_pending_per_session,
                global.max_pending_per_session,
            ),
        ];
        for (name, val, ceiling) in checks {
            if val > ceiling {
                return Err(ConfigError::InvalidTproxyConfig {
                    reason: format!("{name} ({val}) превышает глобальный предел {ceiling}"),
                });
            }
        }
        let resolved = self.with_defaults(global);
        if resolved.max_streams_per_session > resolved.max_streams {
            return Err(ConfigError::InvalidTproxyConfig {
                reason: "max_streams_per_session не может превышать max_streams".to_owned(),
            });
        }
        if resolved.max_backend_dials_in_flight > resolved.max_streams {
            return Err(ConfigError::InvalidTproxyConfig {
                reason: "max_backend_dials_in_flight не может превышать max_streams".to_owned(),
            });
        }
        Ok(())
    }
}

/// Таймауты конфигурации `tproxy` (`B53`, `B56`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TproxyTimeouts {
    #[serde(default = "default_backend_dial_timeout")]
    pub backend_dial: String,
    #[serde(default = "default_long_poll_timeout")]
    pub long_poll: String,
    #[serde(default = "default_reconnect_grace_timeout")]
    pub reconnect_grace: String,
    #[serde(default = "default_bootstrap_lifetime_timeout")]
    pub bootstrap_lifetime: String,
    #[serde(default = "default_read_header_timeout")]
    pub read_header: String,
    #[serde(default = "default_idle_timeout")]
    pub idle: String,
    #[serde(default = "default_shutdown_timeout")]
    pub shutdown: String,
}

fn default_backend_dial_timeout() -> String {
    "5s".to_owned()
}
fn default_long_poll_timeout() -> String {
    "25s".to_owned()
}
fn default_reconnect_grace_timeout() -> String {
    "2m".to_owned()
}
fn default_bootstrap_lifetime_timeout() -> String {
    "2m".to_owned()
}
fn default_read_header_timeout() -> String {
    "10s".to_owned()
}
fn default_idle_timeout() -> String {
    "75s".to_owned()
}
fn default_shutdown_timeout() -> String {
    "15s".to_owned()
}

impl Default for TproxyTimeouts {
    fn default() -> Self {
        Self {
            backend_dial: default_backend_dial_timeout(),
            long_poll: default_long_poll_timeout(),
            reconnect_grace: default_reconnect_grace_timeout(),
            bootstrap_lifetime: default_bootstrap_lifetime_timeout(),
            read_header: default_read_header_timeout(),
            idle: default_idle_timeout(),
            shutdown: default_shutdown_timeout(),
        }
    }
}

/// Урезанный блок лимитов, записываемый при генерации конфига эндпоинта (`B3`, `B4`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RenderedLimitsOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub carrier_batch_bytes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_pending_per_session: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_streams_per_session: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_pending_global: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_sessions_global: Option<u32>,
}

impl RenderedLimitsOverride {
    /// Возвращает `true`, если ни одно переопределение не задано.
    pub fn is_empty(&self) -> bool {
        self.carrier_batch_bytes.is_none()
            && self.max_pending_per_session.is_none()
            && self.max_streams_per_session.is_none()
            && self.max_pending_global.is_none()
            && self.max_sessions_global.is_none()
    }
}

/// Ограничивает лимиты веб-прокси для роутеров с ОЗУ `<= 350 МБ` (`B4`).
///
/// При `total_ram_mb == 0` или `total_ram_mb > 350` лимиты не меняются.
pub fn constrain_tproxy_limits_for_ram_mb(
    mut limits: RenderedLimitsOverride,
    total_ram_mb: u32,
) -> RenderedLimitsOverride {
    if total_ram_mb == 0 || total_ram_mb > LOW_RAM_THRESHOLD_MB {
        return limits;
    }
    let cap = |slot: &mut Option<u32>, ceiling: u32| match *slot {
        Some(v) if v > 0 && v <= ceiling => {}
        _ => *slot = Some(ceiling),
    };
    cap(&mut limits.carrier_batch_bytes, 512 * 1024);
    cap(&mut limits.max_pending_per_session, 4 * 1024 * 1024);
    cap(&mut limits.max_streams_per_session, 64);
    limits.max_pending_global = Some(16 * 1024 * 1024);
    limits.max_sessions_global = Some(16);
    limits
}

/// Отрисованный блок таймаутов конфига эндпоинта `tproxy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderedTimeouts {
    pub idle: String,
    pub reconnect_grace: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub long_poll: Option<String>,
}

/// Отрисованный JSON-документ `config.json` для одного эндпоинта `tproxy` (`B3`, `B4`, `B53`–`B56`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderedTproxyConfig {
    pub public_hostname: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_path: Option<String>,
    pub listen: String,
    pub admin_listen: String,
    pub token_key_file: String,
    pub static_routes: String,
    pub profiles_file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_upstream: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_fallback: Option<String>,
    pub timeouts: RenderedTimeouts,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<RenderedLimitsOverride>,
}

/// Генерирует конфигурацию `tproxy` для одного управляемого эндпоинта (`B3`, `B4`, `B80`).
///
/// Возвращает `Ok(None)` для эндпоинтов с `external_backend == true` (`B80`).
pub fn render_endpoint_tproxy_config(
    ep: &WebProxyEndpoint,
    profiles_path: &str,
    token_key_path: &str,
    total_ram_mb: u32,
) -> Result<Option<RenderedTproxyConfig>, ConfigError> {
    if ep.external_backend {
        return Ok(None);
    }

    let listen_port = if ep.listen_port == 0 {
        DEFAULT_ENDPOINT_LISTEN_PORT
    } else {
        ep.listen_port
    };
    let public_hostname = {
        let h = ep.hostname.trim().to_ascii_lowercase();
        if h.is_empty() {
            "direct-only.invalid".to_owned()
        } else {
            h
        }
    };

    let base_path = ep.base_path.trim();
    validate_base_path(base_path)?;

    let mut timeouts = RenderedTimeouts {
        idle: "300s".to_owned(),
        reconnect_grace: "120s".to_owned(),
        long_poll: None,
    };
    let mut limits = RenderedLimitsOverride::default();

    if let Some(preset) = ep.preset {
        let spec = resolve_preset_spec(preset);
        timeouts.idle = spec.idle_timeout.to_owned();
        timeouts.reconnect_grace = spec.reconnect_grace.to_owned();
        timeouts.long_poll = Some(spec.long_poll_timeout.to_owned());
        limits.carrier_batch_bytes = Some(spec.carrier_batch_bytes);
        limits.max_pending_per_session = Some(spec.max_pending_per_session);
        limits.max_streams_per_session = Some(spec.max_streams_per_session);
    }

    let constrained = constrain_tproxy_limits_for_ram_mb(limits, total_ram_mb);
    let cover = ep.public_upstream.trim();
    let (public_upstream, public_fallback) =
        if !cover.is_empty() && !cover.eq_ignore_ascii_case("none") {
            (Some(cover.to_owned()), None)
        } else {
            (None, Some("builtin".to_owned()))
        };

    Ok(Some(RenderedTproxyConfig {
        public_hostname,
        base_path: (!base_path.is_empty()).then(|| base_path.to_owned()),
        listen: format!("127.0.0.1:{listen_port}"),
        // Q14 (а): в 3.0 отдельный TCP admin_listen (:8086) не открывается — метрики отдаются в GET /state.
        admin_listen: String::new(),
        token_key_file: token_key_path.to_owned(),
        static_routes: "exact".to_owned(),
        profiles_file: profiles_path.to_owned(),
        public_upstream,
        public_fallback,
        timeouts,
        limits: (!constrained.is_empty()).then_some(constrained),
    }))
}

/// Генерирует JSON-текст `config.json` для управляемого эндпоинта `tproxy` (`B3`, `B4`, `B80`).
pub fn render_endpoint_tproxy_config_json(
    ep: &WebProxyEndpoint,
    profiles_path: &str,
    token_key_path: &str,
    total_ram_mb: u32,
) -> Result<Option<String>, ConfigError> {
    let Some(doc) = render_endpoint_tproxy_config(ep, profiles_path, token_key_path, total_ram_mb)?
    else {
        return Ok(None);
    };
    serde_json::to_string_pretty(&doc)
        .map(Some)
        .map_err(|e| ConfigError::InvalidJson {
            reason: e.to_string(),
        })
}

/// Запись одного профиля в файле `profiles.json` веб-прокси (`B30`, `B56`).
///
/// Реализация `Debug` скрывает `secret`.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct RenderedProfileEntry {
    pub name: String,
    pub secret: MtProtoSecret,
    pub backend: String,
    pub carrier_mode: CarrierMode,
}

impl fmt::Debug for RenderedProfileEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenderedProfileEntry")
            .field("name", &self.name)
            .field("secret", &"[REDACTED]")
            .field("backend", &self.backend)
            .field("carrier_mode", &self.carrier_mode)
            .finish()
    }
}

/// Отрисованный документ `profiles.json` для одного эндпоинта (`B30`, `B56`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RenderedProfilesDocument {
    pub profiles: Vec<RenderedProfileEntry>,
}

/// Генерирует структуру `profiles.json` для эндпоинта (`B30`, `B56`).
///
/// Если все пользователи выключены или список пуст, подставляется `dummy_secret`
/// (постоянный на время процесса, не нулевой и не совпадающий с секретами выключенных пользователей).
pub fn render_endpoint_profiles(
    ep: &WebProxyEndpoint,
    cfg: &TelegramConfig,
    dummy_secret: &MtProtoSecret,
    now_unix_secs: i64,
) -> Result<RenderedProfilesDocument, ConfigError> {
    let backend = if cfg.backend.trim().is_empty() {
        DEFAULT_BACKEND.to_owned()
    } else {
        cfg.backend.trim().to_owned()
    };
    parse_loopback_socket_addr(&backend)?;
    let mode = effective_endpoint_carrier_mode(ep, cfg);

    let mut profiles = Vec::new();
    for (idx, user) in cfg.users.iter().enumerate() {
        if !user.enabled {
            continue;
        }
        let prof_name = if profiles.is_empty() || user.id.trim().is_empty() {
            "default".to_owned()
        } else if user.id == "default" {
            format!("user_{}", idx + 1)
        } else {
            user.id.clone()
        };
        profiles.push(RenderedProfileEntry {
            name: prof_name,
            secret: user.secret.clone(),
            backend: backend.clone(),
            carrier_mode: mode,
        });
    }

    if profiles.is_empty() {
        if cfg.users.is_empty()
            && let Some(secret) = &cfg.secret
        {
            profiles.push(RenderedProfileEntry {
                name: "default".to_owned(),
                secret: secret.clone(),
                backend: backend.clone(),
                carrier_mode: mode,
            });
        } else {
            let user_refs: Vec<&MtProtoSecret> = cfg.users.iter().map(|u| &u.secret).collect();
            validate_dummy_secret(dummy_secret, &user_refs)?;
            profiles.push(RenderedProfileEntry {
                name: "default".to_owned(),
                secret: dummy_secret.clone(),
                backend: backend.clone(),
                carrier_mode: mode,
            });
        }
    }

    if let Some(legacy) = &cfg.legacy_secret
        && !is_legacy_expired(cfg.legacy_expires_at.as_deref(), now_unix_secs)
        && !profiles.iter().any(|p| p.secret == *legacy)
    {
        profiles.push(RenderedProfileEntry {
            name: "legacy".to_owned(),
            secret: legacy.clone(),
            backend,
            carrier_mode: mode,
        });
    }

    Ok(RenderedProfilesDocument { profiles })
}

/// Сериализует `profiles.json` эндпоинта в форматированный JSON (`B30`, `B56`).
pub fn render_endpoint_profiles_json(
    ep: &WebProxyEndpoint,
    cfg: &TelegramConfig,
    dummy_secret: &MtProtoSecret,
    now_unix_secs: i64,
) -> Result<String, ConfigError> {
    let doc = render_endpoint_profiles(ep, cfg, dummy_secret, now_unix_secs)?;
    serde_json::to_string_pretty(&doc).map_err(|e| ConfigError::InvalidJson {
        reason: e.to_string(),
    })
}

/// Валидированная конфигурация `tproxy` после строгого разбора JSON (`B53`–`B56`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidatedTproxyConfig {
    #[serde(default)]
    pub public_hostname: String,
    #[serde(default)]
    pub base_path: String,
    #[serde(default = "default_tproxy_listen")]
    pub listen: String,
    #[serde(default = "default_tproxy_admin_listen")]
    pub admin_listen: String,
    #[serde(default)]
    pub public_dir: String,
    #[serde(default)]
    pub public_upstream: String,
    #[serde(default)]
    pub public_fallback: String,
    #[serde(default = "default_tproxy_static_routes")]
    pub static_routes: String,
    #[serde(default = "default_tproxy_token_key_file")]
    pub token_key_file: String,
    #[serde(default)]
    pub profiles_file: String,
    #[serde(default)]
    pub enable_pprof: bool,
    #[serde(default)]
    pub limits: TproxyLimits,
    #[serde(default)]
    pub timeouts: TproxyTimeouts,
}

fn default_tproxy_listen() -> String {
    "127.0.0.1:8080".to_owned()
}
fn default_tproxy_admin_listen() -> String {
    "127.0.0.1:8081".to_owned()
}
fn default_tproxy_static_routes() -> String {
    "legacy".to_owned()
}
fn default_tproxy_token_key_file() -> String {
    "token.key".to_owned()
}

/// Строго разбирает и проверяет JSON-конфигурацию веб-прокси (`B53`–`B56`, `B112`).
///
/// Проверяется отсутствие неизвестных полей и хвостовых данных, `public_hostname`,
/// `base_path`, `listen`/`admin_listen`, ровно один публичный источник (`public_dir`
/// с `index.html`, `public_upstream` или `public_fallback`), `static_routes`,
/// бюджет лимитов (`256 KiB <= carrier_batch_bytes <= min(max_body_bytes, 2 MiB)`) и таймауты.
pub fn validate_tproxy_config_json(
    raw: &str,
    check_public_dir_has_index: Option<&dyn Fn(&str) -> bool>,
) -> Result<ValidatedTproxyConfig, ConfigError> {
    let cfg: ValidatedTproxyConfig = parse_strict_json(raw)?;

    if cfg.static_routes != "exact" && cfg.static_routes != "legacy" {
        return Err(ConfigError::InvalidTproxyConfig {
            reason: "static_routes должен быть 'exact' или 'legacy'".to_owned(),
        });
    }
    validate_tproxy_hostname(&cfg.public_hostname)?;
    validate_base_path(&cfg.base_path)?;

    if cfg.listen != cfg.listen.trim() {
        return Err(ConfigError::Address(AddressError::InvalidLoopbackAddress));
    }
    if cfg.admin_listen != cfg.admin_listen.trim() {
        return Err(ConfigError::Address(AddressError::InvalidLoopbackAddress));
    }
    let listen_addr = parse_loopback_socket_addr(&cfg.listen)?;
    if !cfg.admin_listen.is_empty() {
        let admin_addr = parse_loopback_socket_addr(&cfg.admin_listen)?;
        if listen_addr == admin_addr {
            return Err(ConfigError::InvalidTproxyConfig {
                reason: "listen и admin_listen должны различаться".to_owned(),
            });
        }
    }

    let source_count = usize::from(!cfg.public_dir.is_empty())
        + usize::from(!cfg.public_upstream.is_empty())
        + usize::from(!cfg.public_fallback.is_empty());
    if source_count != 1 {
        return Err(ConfigError::InvalidTproxyConfig {
            reason: "должен быть задан ровно один публичный источник: public_dir, public_upstream или public_fallback".to_owned(),
        });
    }

    if !cfg.public_dir.is_empty() {
        if let Some(check_dir) = check_public_dir_has_index
            && !check_dir(&cfg.public_dir)
        {
            return Err(ConfigError::InvalidTproxyConfig {
                reason: format!(
                    "каталог public_dir '{}' не существует или не содержит index.html",
                    cfg.public_dir
                ),
            });
        }
    } else if !cfg.public_upstream.is_empty() {
        if cfg.public_upstream != cfg.public_upstream.trim() {
            return Err(ConfigError::Address(
                AddressError::InvalidLoopbackHttpUpstream,
            ));
        }
        parse_loopback_http_upstream(&cfg.public_upstream)?;
        if is_same_loopback_upstream(&cfg.public_upstream, &cfg.listen)
            || (!cfg.admin_listen.is_empty()
                && is_same_loopback_upstream(&cfg.public_upstream, &cfg.admin_listen))
        {
            return Err(ConfigError::InvalidTproxyConfig {
                reason: "public_upstream не может указывать на собственный listen или admin_listen"
                    .to_owned(),
            });
        }
    } else if cfg.public_fallback != "builtin" && cfg.public_fallback != "not_found" {
        return Err(ConfigError::InvalidTproxyConfig {
            reason: format!("неподдерживаемый public_fallback '{}'", cfg.public_fallback),
        });
    }

    if cfg.token_key_file.trim().is_empty() {
        return Err(ConfigError::InvalidTproxyConfig {
            reason: "поле token_key_file не может быть пустым".to_owned(),
        });
    }
    if cfg.profiles_file.trim().is_empty() {
        return Err(ConfigError::InvalidTproxyConfig {
            reason: "поле profiles_file обязательно".to_owned(),
        });
    }

    validate_tproxy_limits(&cfg.limits)?;
    validate_tproxy_timeouts(&cfg.timeouts)?;
    Ok(cfg)
}

fn validate_tproxy_limits(l: &TproxyLimits) -> Result<(), ConfigError> {
    if l.max_header_bytes < 4096
        || l.max_body_bytes < 1024
        || l.max_frame_payload == 0
        || l.max_frame_payload > MAX_FRAME_PAYLOAD_BYTES
        || l.carrier_batch_bytes < MIN_CARRIER_BATCH_BYTES
        || l.carrier_batch_bytes > l.max_body_bytes
    {
        return Err(ConfigError::InvalidTproxyConfig {
            reason: "недопустимые HTTP- или кадровые лимиты".to_owned(),
        });
    }
    if l.carrier_batch_bytes > MAX_CARRIER_BATCH_BYTES {
        return Err(ConfigError::InvalidTproxyConfig {
            reason: "carrier_batch_bytes не может превышать 2 MiB (предел loopback WebSocket Desktop)"
                .to_owned(),
        });
    }

    let positive_required = [
        l.max_streams_per_session,
        l.max_closed_stream_ids,
        l.max_pending_per_session,
        l.max_pending_global,
        l.max_pending_items_per_session,
        l.max_pending_items_global,
        l.max_sessions_global,
        l.max_streams_global,
        l.max_backend_dials_in_flight,
        l.new_sessions_per_minute,
        l.new_sessions_burst,
        l.new_streams_per_minute,
        l.new_streams_burst,
        l.max_bootstraps_global,
        l.new_bootstraps_per_minute,
        l.new_bootstraps_burst,
        l.max_profiles,
    ];
    if positive_required.contains(&0) {
        return Err(ConfigError::InvalidTproxyConfig {
            reason: "все ресурсные лимиты должны быть строго положительными".to_owned(),
        });
    }

    if l.max_pending_global < l.max_pending_per_session
        || l.max_pending_items_global < l.max_pending_items_per_session
        || l.max_sessions_global < l.max_sessions_per_ip
        || l.max_streams_global < l.max_streams_per_session
        || l.max_streams_global < l.max_backend_dials_in_flight
        || l.max_bootstraps_global < l.max_bootstraps_per_ip
    {
        return Err(ConfigError::InvalidTproxyConfig {
            reason: "глобальные лимиты не могут быть меньше лимитов на сессию или IP".to_owned(),
        });
    }

    Ok(())
}

fn validate_tproxy_timeouts(t: &TproxyTimeouts) -> Result<(), ConfigError> {
    for (name, raw) in [
        ("backend_dial", &t.backend_dial),
        ("long_poll", &t.long_poll),
        ("reconnect_grace", &t.reconnect_grace),
        ("bootstrap_lifetime", &t.bootstrap_lifetime),
        ("read_header", &t.read_header),
        ("idle", &t.idle),
        ("shutdown", &t.shutdown),
    ] {
        if parse_go_positive_duration_ns(raw).is_none() {
            return Err(ConfigError::InvalidTproxyConfig {
                reason: format!("таймаут '{name}' должен быть положительной длительностью"),
            });
        }
    }
    Ok(())
}

/// Валидированный профиль `tproxy` без хранения исходного секрета (`B56`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedTproxyProfile {
    /// Имя профиля (1..=64 символов).
    pub name: String,
    /// Loopback-адрес MTProto-бэкенда.
    pub backend: String,
    /// Способ передачи данных (по умолчанию `https`).
    pub carrier_mode: CarrierMode,
    /// Длина декодированного секрета (16 или 17 байт).
    pub secret_len_bytes: usize,
    /// Итоговые лимиты профиля с подстановкой глобальных значений.
    pub limits: ProfileLimits,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProfilesFile {
    profiles: Vec<RawProfileEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProfileEntry {
    name: String,
    secret: String,
    backend: String,
    #[serde(default)]
    carrier_mode: Option<String>,
    #[serde(default)]
    limits: ProfileLimits,
}

/// Строго разбирает и проверяет JSON-файл `profiles.json` (`B56`, `B112`).
///
/// Не сохраняет исходные секреты в возвращаемой структуре и не включает их в ошибки.
pub fn validate_tproxy_profiles_json(
    raw: &str,
    global_limits: &TproxyLimits,
) -> Result<Vec<ValidatedTproxyProfile>, ConfigError> {
    let parsed: RawProfilesFile = parse_strict_json(raw)?;
    let max_profiles = global_limits.max_profiles as usize;
    if parsed.profiles.is_empty() || parsed.profiles.len() > max_profiles {
        return Err(ConfigError::InvalidTproxyConfig {
            reason: format!("число профилей должно быть от 1 до {max_profiles}"),
        });
    }

    let mut names = BTreeSet::new();
    let mut seen_secrets = BTreeSet::new();
    let mut out = Vec::with_capacity(parsed.profiles.len());

    for entry in parsed.profiles {
        if entry.name.is_empty() || entry.name.len() > 64 {
            return Err(ConfigError::InvalidTproxyConfig {
                reason: "имя профиля должно содержать от 1 до 64 символов".to_owned(),
            });
        }
        if !names.insert(entry.name.clone()) {
            return Err(ConfigError::InvalidTproxyConfig {
                reason: format!("дублирующееся имя профиля '{}'", entry.name),
            });
        }
        if entry.backend != entry.backend.trim() {
            return Err(ConfigError::Address(AddressError::InvalidLoopbackAddress));
        }
        parse_loopback_socket_addr(&entry.backend)?;
        let carrier_mode = match entry.carrier_mode.as_deref() {
            None | Some("") | Some("https") => CarrierMode::Https,
            Some("https-lanes") => CarrierMode::HttpsLanes,
            Some("websocket") => CarrierMode::WebSocket,
            Some("websocket-lanes") => CarrierMode::WebSocketLanes,
            Some(other) => {
                return Err(ConfigError::InvalidTproxyConfig {
                    reason: format!(
                        "неподдерживаемый carrier_mode '{other}' (допустимы https, https-lanes, websocket, websocket-lanes)"
                    ),
                });
            }
        };
        entry.limits.validate_against_global(global_limits)?;
        let resolved_limits = entry.limits.with_defaults(global_limits);
        let decoded_secret = decode_tproxy_profile_secret(&entry.secret)?;
        let secret_len_bytes = decoded_secret.len();
        if !seen_secrets.insert(decoded_secret) {
            return Err(ConfigError::InvalidTproxyConfig {
                reason: format!(
                    "дублирующийся секрет (маркер доступа) для профиля '{}'",
                    entry.name
                ),
            });
        }

        out.push(ValidatedTproxyProfile {
            name: entry.name,
            backend: entry.backend,
            carrier_mode,
            secret_len_bytes,
            limits: resolved_limits,
        });
    }

    Ok(out)
}

/// Разбирает ровно один JSON-объект без хвостовых данных (`B53`, `B112`).
pub(crate) fn parse_strict_json<T: for<'de> Deserialize<'de>>(raw: &str) -> Result<T, ConfigError> {
    let mut deserializer = serde_json::Deserializer::from_str(raw);
    let value = T::deserialize(&mut deserializer).map_err(|e| ConfigError::InvalidJson {
        reason: e.to_string(),
    })?;
    deserializer.end().map_err(|_| ConfigError::InvalidJson {
        reason: "обнаружены хвостовые данные после JSON".to_owned(),
    })?;
    Ok(value)
}

/// Проверяет положительную Go-длительность (`"5s"`, `"2m"`, `"1.5s"`, `"1m30s"`, `"500ms"`, `"100us"`).
fn parse_go_positive_duration_ns(raw: &str) -> Option<u128> {
    let mut rest = raw.strip_prefix('+').unwrap_or(raw);
    if rest.is_empty() || rest.starts_with('-') {
        return None;
    }
    let mut total_ns: u128 = 0;
    let max_ns = i64::MAX as u128;

    while !rest.is_empty() {
        let int_len = rest.bytes().take_while(u8::is_ascii_digit).count();
        let int_str = &rest[..int_len];
        rest = &rest[int_len..];

        let frac_str = if let Some(after_dot) = rest.strip_prefix('.') {
            let frac_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
            let f = &after_dot[..frac_len];
            rest = &after_dot[frac_len..];
            f
        } else {
            ""
        };

        if int_str.is_empty() && frac_str.is_empty() {
            return None;
        }

        let int_val: u128 = if int_str.is_empty() {
            0
        } else {
            int_str.parse().ok()?
        };

        let unit_len = rest
            .char_indices()
            .find(|&(_, ch)| ch.is_ascii_digit() || ch == '.')
            .map_or(rest.len(), |(idx, _)| idx);
        let unit = &rest[..unit_len];
        rest = &rest[unit_len..];

        let mult: u128 = match unit {
            "ns" => 1,
            "us" | "µs" | "μs" => 1_000,
            "ms" => 1_000_000,
            "s" => 1_000_000_000,
            "m" => 60_000_000_000,
            "h" => 3_600_000_000_000,
            _ => return None,
        };

        let int_ns = int_val.checked_mul(mult)?;
        let mut frac_ns: u128 = 0;
        let mut scale = mult;
        for b in frac_str.bytes() {
            if scale == 0 {
                break;
            }
            scale /= 10;
            frac_ns = frac_ns.checked_add(u128::from(b - b'0').checked_mul(scale)?)?;
        }
        total_ns = total_ns.checked_add(int_ns)?.checked_add(frac_ns)?;
        if total_ns > max_ns {
            return None;
        }
    }

    (total_ns > 0).then_some(total_ns)
}
