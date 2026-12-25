//! Разделение прав, публичные представления статуса/конфигурации (без секретов),
//! модель статистики и явная выдача клиентских ссылок (`reveal`).
//!
//! Покрывает пункты `B10`, `B23`–`B29`, `B41`, `B79`, `B85`, `B93`.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::address::split_public_hostnames;
use crate::config::{
    CarrierMode, NetworkPreset, Scenario, TelegramConfig, WebProxyEndpoint,
    effective_endpoint_carrier_mode, infer_endpoint_preset,
};
use crate::egress::{PublicUpstreamSpec, UpstreamHealthStatus};
use crate::secret::{MtProtoSecret, mask_secret};
use crate::users::{PublicTelegramUser, TelegramUser, is_legacy_expired};

/// Обязательный заголовок `Cache-Control` для ответа явной выдачи ссылки (`B27`).
pub const REVEAL_CACHE_CONTROL: &str = "no-store, no-cache, must-revalidate";
/// Обязательный заголовок `Pragma` для ответа явной выдачи ссылки (`B27`).
pub const REVEAL_PRAGMA: &str = "no-cache";

/// Права модуля `telegram` в ядре (`BEHAVIOR.md`, `MODULES.md §3`, `B85`).
///
/// Право `ndms.write` намеренно отсутствует: публикациями KeenDNS и общим
/// входящим портом владеет ядро. Право `publications` из `MODULES.md §9`
/// тоже пока не объявляется: в `awgm-proto::manifest::Capability` и текущем ядре
/// оно отсутствует, а маппинг доменов/SNI Telegram не определён.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ModuleCapability {
    /// Чтение списка туннелей (`GET /tunnels`) для каталога и проверки выходов.
    #[serde(rename = "tunnels.read")]
    TunnelsRead,
    /// Чтение карты интерфейсов (`GET /ndms/interfaces`) для разрешения системных туннелей и WAN IP.
    #[serde(rename = "ndms.read")]
    NdmsRead,
}

/// Возвращает минимальный набор подтверждённых прав модуля `telegram` в ядре (`B85`).
pub const fn required_core_capabilities() -> &'static [ModuleCapability] {
    &[ModuleCapability::TunnelsRead, ModuleCapability::NdmsRead]
}

/// Внутренняя доменная заявка на публичный HTTP-маршрут модуля (`B85`, `B93`).
///
/// Не является проволочным форматом IPC: точная форма реестра публикаций —
/// `MODULES.md §9` (`GET/PUT/DELETE /publications`), но её ручки и право
/// `publications` в `awgm-proto`/текущем ядре отсутствуют, а отображение
/// FQDN/своих доменов/SNI Telegram на `имя` из одной DNS-метки не определено.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IngressRouteClaim {
    /// Публичное доменное имя маршрута.
    pub host: String,
    /// Нормализованный префикс пути (`"/"` или `"/<base_path>/"`).
    pub path_prefix: String,
    /// Признак маршрута за CDN.
    pub is_cdn: bool,
}

/// Формирует список желаемых внутренних доменных заявок для публикаций модуля (`B85`).
///
/// Не проволочный IPC: см. [`IngressRouteClaim`] и `MODULES.md §9`.
/// В сценарии `direct_fake_tls` либо при `enabled == false` список пуст.
pub fn desired_ingress_route_claims(cfg: &TelegramConfig) -> Vec<IngressRouteClaim> {
    if !cfg.is_web_enabled() {
        return Vec::new();
    }
    cfg.linkable_endpoints()
        .into_iter()
        .map(|ep| {
            let prefix = crate::address::wire_base(ep.base_path.trim());
            IngressRouteClaim {
                host: ep.hostname.trim().to_ascii_lowercase(),
                path_prefix: prefix,
                is_cdn: ep.is_cdn,
            }
        })
        .collect()
}

/// Категория операции модуля для разграничения обычного чтения и выдачи секрета (`B23`, `B27`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationKind {
    /// Чтение публичной конфигурации (`GET /config`) — без секретов.
    ReadConfig,
    /// Чтение статуса и статистики (`GET /status`) — без секретов.
    ReadStatus,
    /// Изменение настроек или пользователей — возвращает публичный статус/конфиг без секретов.
    AdminMutation,
    /// Явное раскрытие ссылки и секрета одного пользователя (`POST /reveal`).
    ExplicitReveal,
}

/// Политика безопасности ответа по виду операции (`B23`, `B27`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperationSecurityPolicy {
    /// Допускается ли наличие секретов/ссылок в ответе.
    pub may_disclose_secret: bool,
    /// Требуется ли `Cache-Control: no-store` и ограничение частоты.
    pub require_no_store_and_rate_limit: bool,
}

/// Возвращает политику раскрытия секретов для вида операции (`B23`, `B27`).
pub const fn security_policy_for(kind: OperationKind) -> OperationSecurityPolicy {
    match kind {
        OperationKind::ReadConfig | OperationKind::ReadStatus | OperationKind::AdminMutation => {
            OperationSecurityPolicy {
                may_disclose_secret: false,
                require_no_store_and_rate_limit: false,
            }
        }
        OperationKind::ExplicitReveal => OperationSecurityPolicy {
            may_disclose_secret: true,
            require_no_store_and_rate_limit: true,
        },
    }
}

/// Счётчик активных соединений MTProto в памяти (`B41`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MtProtoStats {
    /// Число активных соединений с Telegram DC (не опускается ниже 0).
    pub connected_count: u64,
}

impl MtProtoStats {
    /// Фиксирует новое соединение с DC.
    pub fn on_connect(&mut self) {
        self.connected_count = self.connected_count.saturating_add(1);
    }

    /// Фиксирует закрытие соединения (с защитой от ухода ниже 0).
    pub fn on_disconnect(&mut self) {
        self.connected_count = self.connected_count.saturating_sub(1);
    }

    /// Сбрасывает счётчик при остановке исполнителя (`B41`).
    pub fn reset_on_stop(&mut self) {
        self.connected_count = 0;
    }
}

/// 13 счётчиков трафика и нагрузки веб-прокси `tproxy` (`B79`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TproxyMetricsSnapshot {
    pub sessions_live: u64,
    pub streams_live: u64,
    pub backend_dials_in_flight: u64,
    pub pending_bytes: u64,
    pub pending_items: u64,
    pub sessions_created_total: u64,
    pub sessions_closed_total: u64,
    pub streams_opened_total: u64,
    pub streams_rejected_total: u64,
    pub backend_dial_failures_total: u64,
    pub bytes_up_total: u64,
    pub bytes_down_total: u64,
    pub limit_hits_total: u64,
}

impl TproxyMetricsSnapshot {
    /// Форматирует все 13 счётчиков в текстовый формат метрик, совпадающий с Go (`B79`).
    pub fn render_metrics_text(&self) -> String {
        format!(
            "tproxy_sessions_live {}\n\
             tproxy_streams_live {}\n\
             tproxy_backend_dials_in_flight {}\n\
             tproxy_pending_bytes {}\n\
             tproxy_pending_items {}\n\
             tproxy_sessions_created_total {}\n\
             tproxy_sessions_closed_total {}\n\
             tproxy_streams_opened_total {}\n\
             tproxy_streams_rejected_total {}\n\
             tproxy_backend_dial_failures_total {}\n\
             tproxy_bytes_up_total {}\n\
             tproxy_bytes_down_total {}\n\
             tproxy_limit_hits_total {}\n",
            self.sessions_live,
            self.streams_live,
            self.backend_dials_in_flight,
            self.pending_bytes,
            self.pending_items,
            self.sessions_created_total,
            self.sessions_closed_total,
            self.streams_opened_total,
            self.streams_rejected_total,
            self.backend_dial_failures_total,
            self.bytes_up_total,
            self.bytes_down_total,
            self.limit_hits_total,
        )
    }
}

/// Сводная статистика модуля в памяти (без секретов, `B41`, `B79`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrafficStats {
    /// Статистика прямого и локального MTProto.
    pub mtproto: MtProtoStats,
    /// Счётчики веб-прокси `tproxy`.
    pub tproxy: TproxyMetricsSnapshot,
}

/// Наблюдаемое состояние локальных исполнителей в памяти для сборки `TelegramStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuntimeSnapshot {
    /// Поднят ли прямой слушатель MTProto Fake-TLS.
    pub direct_online: bool,
    /// Поднят ли локальный сырой слушатель MTProto.
    pub raw_online: bool,
    /// Поднят ли веб-прокси.
    pub web_proxy_online: bool,
    /// Итоговый статус диагностики исходящих каналов (`B36`).
    pub upstream_status: UpstreamHealthStatus,
    /// Ошибка синхронизации WAN-файрвола (если есть, `B51`).
    pub direct_wan_error: String,
    /// Сводные счётчики трафика и соединений (`B41`, `B79`).
    pub stats: TrafficStats,
}

/// Секретонезависимое представление эндпоинта веб-прокси в `TelegramStatus` (`B23`).
///
/// На уровне типов не содержит `tg_url`, `tme_url`, `bridge_url` и секретов.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebProxyStatusLink {
    pub id: String,
    pub hostname: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub preset: NetworkPreset,
    pub carrier_mode: CarrierMode,
    pub is_cdn: bool,
}

/// Публичное представление конфигурации (`GET /api/m/telegram/config`, `B10`, `B23`, `B24`).
///
/// Не содержит сырых секретов, `legacy_secret`, паролей SOCKS5 и клиентских ссылок.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicConfig {
    pub schema: u32,
    pub enabled: bool,
    pub scenario: Scenario,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_preset: Option<NetworkPreset>,
    pub listen_port: u16,
    pub admin_port: u16,
    pub public_hostname: String,
    pub direct_host: String,
    pub direct_port: u16,
    pub secret_masked: String,
    pub backend: String,
    pub carrier_mode: CarrierMode,
    pub upstream_device: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upstreams: Vec<PublicUpstreamSpec>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover_upstream: String,
    pub tls_domain: String,
    pub legacy_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub legacy_secret_masked: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<WebProxyEndpoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<PublicTelegramUser>,
}

impl PublicConfig {
    /// Строит изолированное публичное представление из внутренней конфигурации (`B10`, `B23`, `B24`).
    pub fn from_config(cfg: &TelegramConfig) -> Self {
        let secret_masked = cfg
            .secret
            .as_ref()
            .map(|s| s.masked())
            .unwrap_or_default();
        let legacy_secret_masked = cfg
            .legacy_secret
            .as_ref()
            .map(|s| s.masked())
            .unwrap_or_default();
        Self {
            schema: cfg.schema,
            enabled: cfg.enabled,
            scenario: cfg.scenario,
            network_preset: cfg.network_preset,
            listen_port: cfg.listen_port,
            admin_port: cfg.admin_port,
            public_hostname: cfg.public_hostname.clone(),
            direct_host: cfg.direct_host.clone(),
            direct_port: cfg.direct_port,
            secret_masked,
            backend: cfg.backend.clone(),
            carrier_mode: cfg.carrier_mode,
            upstream_device: cfg.upstream_device.clone(),
            upstreams: cfg.upstreams.iter().map(crate::egress::UpstreamSpec::to_public).collect(),
            cover_upstream: cfg.cover_upstream.clone(),
            tls_domain: cfg.tls_domain.clone(),
            legacy_active: cfg.legacy_secret.is_some(),
            legacy_expires_at: cfg.legacy_expires_at.clone(),
            legacy_secret_masked,
            endpoints: cfg.endpoints.clone(),
            users: cfg.users.iter().map(TelegramUser::to_public).collect(),
        }
    }

    /// Возвращает, открывает ли эта конфигурация прямой порт на WAN (`B44`).
    pub fn opens_direct_wan(&self) -> bool {
        self.enabled && self.scenario.includes_direct() && !self.direct_host.trim().is_empty()
    }
}

/// Публичное представление статуса модуля (`GET /api/m/telegram/status`, `B23`, `B24`, `B41`, `B79`).
///
/// Компилятор гарантирует отсутствие секретов и клиентских ссылок.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramStatus {
    pub running: bool,
    pub scenario: Scenario,
    pub port: u16,
    pub direct_online: bool,
    pub raw_online: bool,
    pub web_proxy_online: bool,
    pub backend_online: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub backend_addr: String,
    pub upstream_status: UpstreamHealthStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upstreams: Vec<PublicUpstreamSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_preset: Option<NetworkPreset>,
    pub carrier_mode: CarrierMode,
    pub public_host: String,
    pub direct_host: String,
    pub direct_port: u16,
    pub tls_domain: String,
    pub secret_masked: String,
    pub legacy_secret_masked: String,
    pub legacy_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_expires_at: Option<String>,
    pub legacy_expired_pending_reconcile: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub direct_wan_error: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub web_proxies: Vec<WebProxyStatusLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<PublicTelegramUser>,
    pub stats: TrafficStats,
}

impl TelegramStatus {
    /// Строит публичный статус из канонической конфигурации и снимка памяти (`B1`, `B23`, `B24`).
    pub fn from_snapshot(
        cfg: &TelegramConfig,
        runtime: &RuntimeSnapshot,
        now_unix_secs: i64,
    ) -> Self {
        let running = match cfg.scenario {
            Scenario::Dual => runtime.direct_online && runtime.web_proxy_online && runtime.raw_online,
            Scenario::DirectFakeTls => runtime.direct_online,
            Scenario::CdnHttp => runtime.web_proxy_online && runtime.raw_online,
        };
        let web_proxies = build_status_web_proxy_links(cfg);
        let legacy_expired_pending_reconcile =
            is_legacy_expired(cfg.legacy_expires_at.as_deref(), now_unix_secs);

        Self {
            running,
            scenario: cfg.scenario,
            port: cfg.listen_port,
            direct_online: runtime.direct_online,
            raw_online: runtime.raw_online,
            web_proxy_online: runtime.web_proxy_online,
            backend_online: runtime.raw_online,
            backend_addr: cfg.backend.clone(),
            upstream_status: runtime.upstream_status,
            upstreams: cfg
                .upstreams
                .iter()
                .map(crate::egress::UpstreamSpec::to_public)
                .collect(),
            network_preset: cfg.network_preset,
            carrier_mode: cfg.carrier_mode,
            public_host: cfg.public_hostname.clone(),
            direct_host: cfg.direct_host.clone(),
            direct_port: cfg.direct_port,
            tls_domain: cfg.tls_domain.clone(),
            secret_masked: cfg
                .secret
                .as_ref()
                .map(|s| mask_secret(s.expose_hex()))
                .unwrap_or_default(),
            legacy_secret_masked: cfg
                .legacy_secret
                .as_ref()
                .map(|s| mask_secret(s.expose_hex()))
                .unwrap_or_default(),
            legacy_active: cfg.legacy_secret.is_some(),
            legacy_expires_at: cfg.legacy_expires_at.clone(),
            legacy_expired_pending_reconcile,
            direct_wan_error: runtime.direct_wan_error.clone(),
            web_proxies,
            users: cfg.users.iter().map(TelegramUser::to_public).collect(),
            stats: runtime.stats,
        }
    }
}

/// Строит секретонезависимый список веб-эндпоинтов для `TelegramStatus` (`B23`).
pub fn build_status_web_proxy_links(cfg: &TelegramConfig) -> Vec<WebProxyStatusLink> {
    if cfg.scenario == Scenario::DirectFakeTls {
        return Vec::new();
    }
    cfg.linkable_endpoints()
        .into_iter()
        .map(|ep| WebProxyStatusLink {
            preset: infer_endpoint_preset(&ep, cfg),
            carrier_mode: effective_endpoint_carrier_mode(&ep, cfg),
            id: ep.id,
            hostname: ep.hostname,
            description: ep.description,
            is_cdn: ep.is_cdn,
        })
        .collect()
}

/// Внешний поставщик маркера моста (`?bridge=<capability>`) и непрозрачной ревизии секрета.
///
/// Криптографические примитивы (HMAC-SHA256 / SHA-256) намеренно вынесены за границу
/// библиотеки P2 и подставляются вызывающим кодом или тестовым fake.
pub trait BridgeCapabilityProvider {
    /// Вычисляет строковый маркер моста для пары `(host, base_path, secret)`.
    fn derive_bridge_capability(
        &self,
        host: &str,
        base_path: &str,
        secret: &MtProtoSecret,
    ) -> String;

    /// Возвращает непрозрачный идентификатор ревизии секрета для ключа ограничения частоты (`B29`).
    ///
    /// Не должен содержать исходный секрет.
    fn secret_revision(&self, secret: &MtProtoSecret) -> String;
}

/// Явное разрешение на выполнение операции раскрытия ссылки (`B23`, `B27`).
///
/// Нельзя создать случайно из обычного статуса — требует явного подтверждения намерения.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExplicitRevealGrant {
    _private: (),
}

impl ExplicitRevealGrant {
    /// Создаёт явное разрешение для ручки `POST /api/m/telegram/reveal`.
    pub fn for_explicit_reveal_request() -> Self {
        Self { _private: () }
    }
}

/// Ошибка операции явного раскрытия ссылок (`B27`–`B29`).
///
/// Ни один вариант не содержит секретных значений.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RevealError {
    /// Пользователь с указанным `user_id` не найден (`B28`).
    #[error("пользователь не найден")]
    UserNotFound,
    /// Превышена квота частоты раскрытия секрета (`B29`).
    #[error("превышен лимит частоты запроса секрета")]
    RateLimited,
}

/// Ссылки подключения одного веб-эндпоинта (только в `RevealResponse`, `B26`, `B27`).
///
/// `Debug` скрывает URL с секретами и маркером моста.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebProxyLink {
    pub id: String,
    pub hostname: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub preset: NetworkPreset,
    pub carrier_mode: CarrierMode,
    pub tg_url: String,
    pub tme_url: String,
    pub bridge_url: String,
    pub is_cdn: bool,
}

impl fmt::Debug for WebProxyLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebProxyLink")
            .field("id", &self.id)
            .field("hostname", &self.hostname)
            .field("preset", &self.preset)
            .field("carrier_mode", &self.carrier_mode)
            .field("tg_url", &"[REDACTED]")
            .field("tme_url", &"[REDACTED]")
            .field("bridge_url", &"[REDACTED]")
            .field("is_cdn", &self.is_cdn)
            .finish()
    }
}

/// Раскрытые учётные данные одного пользователя (`B27`).
///
/// `Debug` скрывает секрет и все ссылки.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserReveal {
    pub id: String,
    pub remark: String,
    pub enabled: bool,
    pub secret: MtProtoSecret,
    pub tg_url: String,
    pub tme_url: String,
    pub bridge_url: String,
    pub mtproxy_secret: String,
    pub mtproxy_url: String,
    pub mtproxy_tme_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub web_proxies: Vec<WebProxyLink>,
}

impl fmt::Debug for UserReveal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UserReveal")
            .field("id", &self.id)
            .field("remark", &self.remark)
            .field("enabled", &self.enabled)
            .field("secret", &"[REDACTED]")
            .field("tg_url", &"[REDACTED]")
            .field("tme_url", &"[REDACTED]")
            .field("bridge_url", &"[REDACTED]")
            .field("mtproxy_secret", &"[REDACTED]")
            .field("mtproxy_url", &"[REDACTED]")
            .field("mtproxy_tme_url", &"[REDACTED]")
            .field("web_proxies", &self.web_proxies)
            .finish()
    }
}

/// Ответ явной ручки `POST /api/m/telegram/reveal` строго для одного пользователя (`B25`–`B28`).
///
/// Никогда не содержит глобального `legacy_secret` и секретов других пользователей.
/// Реализация `Debug` скрывает секрет и все клиентские ссылки.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RevealResponse {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user_remark: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<MtProtoSecret>,
    pub direct_host: String,
    pub direct_port: u16,
    pub tls_domain: String,
    pub tg_url: String,
    pub tme_url: String,
    pub bridge_url: String,
    pub mtproxy_secret: String,
    pub mtproxy_url: String,
    pub mtproxy_tme_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub web_proxies: Vec<WebProxyLink>,
    pub users: Vec<UserReveal>,
}

impl fmt::Debug for RevealResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RevealResponse")
            .field("user_id", &self.user_id)
            .field("user_remark", &self.user_remark)
            .field("secret", &self.secret.as_ref().map(|_| "[REDACTED]"))
            .field("direct_host", &self.direct_host)
            .field("direct_port", &self.direct_port)
            .field("tls_domain", &self.tls_domain)
            .field("tg_url", &"[REDACTED]")
            .field("tme_url", &"[REDACTED]")
            .field("bridge_url", &"[REDACTED]")
            .field("mtproxy_secret", &"[REDACTED]")
            .field("mtproxy_url", &"[REDACTED]")
            .field("mtproxy_tme_url", &"[REDACTED]")
            .field("web_proxies", &self.web_proxies)
            .field("users", &self.users)
            .finish()
    }
}

/// Выбирает строго одного пользователя для явной выдачи ссылок (`B27`, `B28`).
///
/// - Пустой список пользователей и пустой `user_id` → `Ok(None)` (чистый пустой ответ без расхода квоты).
/// - Пустой `user_id` → первый включённый пользователь; если все выключены — первый пользователь.
/// - Явный `user_id` → точное совпадение (включая выключенного); неизвестный → `Err(RevealError::UserNotFound)`.
pub fn resolve_reveal_target<'a>(
    cfg: &'a TelegramConfig,
    user_id: Option<&str>,
) -> Result<Option<&'a TelegramUser>, RevealError> {
    let requested = user_id.unwrap_or("");
    if cfg.users.is_empty() && requested.is_empty() {
        return Ok(None);
    }
    if requested.is_empty() {
        if let Some(enabled) = cfg.users.iter().find(|u| u.enabled) {
            return Ok(Some(enabled));
        }
        return Ok(cfg.users.first());
    }
    cfg.users
        .iter()
        .find(|u| u.id == requested)
        .map(Some)
        .ok_or(RevealError::UserNotFound)
}

/// Выполняет явную выдачу клиентских ссылок строго одного пользователя с проверкой
/// ограничения частоты до построения секретных ссылок (`B25`–`B29`).
pub fn reveal_user_links<P, L>(
    _grant: ExplicitRevealGrant,
    cfg: &TelegramConfig,
    user_id: Option<&str>,
    provider: &P,
    mut allow_rate_limit: L,
) -> Result<RevealResponse, RevealError>
where
    P: BridgeCapabilityProvider,
    L: FnMut(&str, &str) -> bool,
{
    let Some(target) = resolve_reveal_target(cfg, user_id)? else {
        return Ok(RevealResponse {
            user_id: String::new(),
            user_remark: String::new(),
            secret: None,
            direct_host: reveal_direct_host(cfg),
            direct_port: cfg.direct_port,
            tls_domain: cfg.tls_domain.clone(),
            tg_url: String::new(),
            tme_url: String::new(),
            bridge_url: String::new(),
            mtproxy_secret: String::new(),
            mtproxy_url: String::new(),
            mtproxy_tme_url: String::new(),
            web_proxies: Vec::new(),
            users: Vec::new(),
        });
    };

    let revision = provider.secret_revision(&target.secret);
    if !allow_rate_limit(&target.id, &revision) {
        return Err(RevealError::RateLimited);
    }

    let links = build_single_user_links(cfg, &target.secret, provider);
    let user_reveal = UserReveal {
        id: target.id.clone(),
        remark: target.remark.clone(),
        enabled: target.enabled,
        secret: target.secret.clone(),
        tg_url: links.tg_url.clone(),
        tme_url: links.tme_url.clone(),
        bridge_url: links.bridge_url.clone(),
        mtproxy_secret: links.mtproxy_secret.clone(),
        mtproxy_url: links.mtproxy_url.clone(),
        mtproxy_tme_url: links.mtproxy_tme_url.clone(),
        web_proxies: links.web_proxies.clone(),
    };

    Ok(RevealResponse {
        user_id: target.id.clone(),
        user_remark: target.remark.clone(),
        secret: Some(target.secret.clone()),
        direct_host: reveal_direct_host(cfg),
        direct_port: cfg.direct_port,
        tls_domain: cfg.tls_domain.clone(),
        tg_url: links.tg_url,
        tme_url: links.tme_url,
        bridge_url: links.bridge_url,
        mtproxy_secret: links.mtproxy_secret,
        mtproxy_url: links.mtproxy_url,
        mtproxy_tme_url: links.mtproxy_tme_url,
        web_proxies: links.web_proxies,
        users: vec![user_reveal],
    })
}

struct BuiltLinks {
    mtproxy_secret: String,
    mtproxy_url: String,
    mtproxy_tme_url: String,
    tg_url: String,
    tme_url: String,
    bridge_url: String,
    web_proxies: Vec<WebProxyLink>,
}

fn reveal_direct_host(cfg: &TelegramConfig) -> String {
    if cfg.scenario == Scenario::CdnHttp {
        String::new()
    } else {
        cfg.direct_host.clone()
    }
}

fn build_single_user_links<P: BridgeCapabilityProvider>(
    cfg: &TelegramConfig,
    secret: &MtProtoSecret,
    provider: &P,
) -> BuiltLinks {
    let secret_hex = secret.expose_hex();

    let mtproxy_secret = if cfg.scenario != Scenario::CdnHttp {
        secret.fake_tls_client_secret(&cfg.tls_domain)
    } else {
        String::new()
    };

    let (mtproxy_url, mtproxy_tme_url) = if cfg.scenario != Scenario::CdnHttp
        && !cfg.direct_host.trim().is_empty()
        && cfg.direct_port > 0
    {
        let host = cfg.direct_host.trim();
        (
            format!(
                "tg://proxy?server={host}&port={}&secret={mtproxy_secret}",
                cfg.direct_port
            ),
            format!(
                "https://t.me/proxy?server={host}&port={}&secret={mtproxy_secret}",
                cfg.direct_port
            ),
        )
    } else {
        (String::new(), String::new())
    };

    let mut web_proxies = Vec::new();
    let mut tg_url = String::new();
    let mut tme_url = String::new();
    let mut bridge_url = String::new();

    if cfg.scenario != Scenario::DirectFakeTls {
        for ep in cfg.linkable_endpoints() {
            let host = ep.hostname.trim();
            let base = crate::address::wire_base(ep.base_path.trim());
            let cap = provider.derive_bridge_capability(host, ep.base_path.trim(), secret);
            let ep_tg = format!("tg://webproxy?server={host}&secret={secret_hex}");
            let ep_tme = format!("https://t.me/webproxy?server={host}&secret={secret_hex}");
            let ep_bridge = format!("https://{host}{base}?bridge={cap}");
            web_proxies.push(WebProxyLink {
                preset: infer_endpoint_preset(&ep, cfg),
                carrier_mode: effective_endpoint_carrier_mode(&ep, cfg),
                id: ep.id,
                hostname: ep.hostname,
                description: ep.description,
                tg_url: ep_tg,
                tme_url: ep_tme,
                bridge_url: ep_bridge,
                is_cdn: ep.is_cdn,
            });
        }

        if let Some(first_host) = split_public_hostnames(&cfg.public_hostname)
            .into_iter()
            .next()
        {
            if let Some(matched_wp) = web_proxies
                .iter()
                .find(|wp| wp.hostname.trim().eq_ignore_ascii_case(&first_host))
            {
                tg_url = matched_wp.tg_url.clone();
                tme_url = matched_wp.tme_url.clone();
                bridge_url = matched_wp.bridge_url.clone();
            } else {
                let cap = provider.derive_bridge_capability(&first_host, "", secret);
                tg_url = format!("tg://webproxy?server={first_host}&secret={secret_hex}");
                tme_url = format!("https://t.me/webproxy?server={first_host}&secret={secret_hex}");
                bridge_url = format!("https://{first_host}/?bridge={cap}");
            }
        } else if let Some(first_wp) = web_proxies.first() {
            tg_url = first_wp.tg_url.clone();
            tme_url = first_wp.tme_url.clone();
            bridge_url = first_wp.bridge_url.clone();
        }
    }

    BuiltLinks {
        mtproxy_secret,
        mtproxy_url,
        mtproxy_tme_url,
        tg_url,
        tme_url,
        bridge_url,
        web_proxies,
    }
}
