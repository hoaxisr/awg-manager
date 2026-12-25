//! Сервис модуля `telegram`: настройки и пользователи через библиотеку, единый
//! `AWGM_DATA_FILE` через `awgm-store`, живые события и чтения `core.sock`,
//! локальный веб-прокси TProxy, исполнитель `awgm-mtproto` (конфиг `0600` в
//! `AWGM_RUN_DIR`) и жизненный цикл WAN-файрвола прямого MTProto (`B44`–`B52`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::convert::Infallible;
use std::fmt;
use std::fs;
use std::net::SocketAddr;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex as StdMutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command as TokioCommand;
use tokio::sync::{Mutex, MutexGuard};

use awgm_proto::core::Core;
use awgm_proto::events::Publish;
use awgm_proto::fetch::{HttpRequest as FetchHttpRequest, exit as fetch_exit};
use awgm_proto::ndms::IfaceOut;
use awgm_proto::tunnel::{Backend as CoreTunnelBackend, Tunnel as CoreTunnel, TunnelState};
use awgm_store::{Changed, StoreHandle, UpdateError};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{KeyInit, Mac, SimpleHmac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::candidate::{
    OrchestratorOptions, default_reset_config, redact_secrets_from_message,
    render_web_artifacts_for_config,
};
use crate::config::{
    CarrierMode, ConfigError, ConfigPatch, LOW_RAM_THRESHOLD_MB, ProfileLimits, TelegramConfig,
    TproxyLimits, TproxyTimeouts, apply_config_patch, validate_tproxy_config_json,
    validate_tproxy_profiles_json,
};
use crate::egress::{
    EgressOption, TunnelSnapshot, UpstreamHealthStatus, UpstreamKind, UpstreamProbeOutcome,
    UpstreamSpec, classify_upstream_health, list_egress_options,
    should_validate_egress_on_transition, validate_enabled_upstreams_reachability,
};
use crate::events::{
    CoreEvent, CoreInterfaceSnapshot, CoreTunnelView, FetchValidationContext, FetchedCoreState,
    IfaceHookKind, LocalFetchToken, StaleFetchReason, TelegramResourceKey,
    validate_fetched_core_state,
};
use crate::executor::MtprotoExecutor;
use crate::log;
use crate::mtproto_spec::{
    MTPROTO_CONFIG_FILE, MTPROTO_STATS_SOCK, MtprotoWorkerSpec, is_explicit_external_direct_host,
};
use crate::network::{HealthProbes, SystemProbes, TELEGRAM_DC_ADDR, parse_literal_endpoint};
use crate::ports::{PortError, PortPolicy};
use crate::procport::ProcfsPortProbe;
use crate::relay_manager::Manager;
use crate::relay_service::RelayService;
use crate::secret::{MtProtoSecret, SecretError};
use crate::tproxy_files::{LoadedTproxyFiles, load_tproxy_files};
use crate::tproxy_runtime::{PRIMARY_ENDPOINT_ID, TproxyListenerRole};
use crate::users::{
    EntropySource, PublicTelegramUser, UpdateUserOptions, UserError, create_user, delete_user,
    revoke_legacy_secret, rotate_secret, update_user,
};
use crate::views::{
    BridgeCapabilityProvider, ExplicitRevealGrant, MtProtoStats, PublicConfig, RevealError,
    RevealResponse, RuntimeSnapshot, TelegramStatus, TproxyMetricsSnapshot, TrafficStats,
    reveal_user_links,
};
use crate::wan_firewall::{
    DirectWanFirewallState, WanCommandRunner, WanFirewallError, WanFirewallLayout,
    WanFirewallManager, WanFirewallSyncOutcome,
};
use crate::wizard::{
    VerificationCheck, VerificationStatus, WizardDesiredRequest, WizardPreflightContext,
    WizardPreflightReport, evaluate_direct_host_verify_checks, evaluate_wan_firewall_verify_check,
    evaluate_wizard_preflight, overall_verification_status,
};

/// Причина ограничения прямого MTProto на `127.0.0.1` при отсутствии `netfilter.d` (`B38`).
const WAN_NOT_APPLICABLE_REASON: &str =
    "каталог /opt/etc/ndm/netfilter.d отсутствует: правило WAN-файрвола не установлено, прямой MTProto ограничен 127.0.0.1";

/// Имя модуля в контракте `MODULES.md`.
pub const MODULE_NAME: &str = "telegram";
/// Версия схемы файла данных (совпадает с `TelegramConfig::schema` и манифестом).
pub const DATA_SCHEMA: u32 = 1;
/// Ключ ресурса статуса.
pub const RESOURCE_STATUS: &str = "telegram.status";
/// Ключ ресурса конфигурации.
pub const RESOURCE_CONFIG: &str = "telegram.config";

/// Ошибка API в едином формате `MODULES.md §0`.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub details: Option<Value>,
}

impl ApiError {
    pub fn new(status: u16, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    fn invalid_body(message: impl Into<String>) -> Self {
        Self::new(400, "invalid_body", message)
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self::new(409, "conflict", message)
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, "not_found", message)
    }

    fn internal(message: String) -> Self {
        Self::new(500, "internal", message)
    }

    fn runtime(message: impl Into<String>) -> Self {
        Self::new(500, "telegram.runtime_error", message)
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ApiError {}

fn map_port_error(err: PortError) -> ApiError {
    match &err {
        PortError::OutOfRange { .. }
        | PortError::Reserved { .. }
        | PortError::StoredInvalidDirectPort { .. } => {
            ApiError::new(400, "telegram.invalid_direct_port", err.to_string())
        }
        PortError::Conflict { port, .. } => {
            ApiError::new(400, "telegram.port_conflict", err.to_string())
                .with_details(serde_json::json!({ "port": port }))
        }
        PortError::ExternalBackendSelfLoop { .. }
        | PortError::CoverUpstreamLoop { .. }
        | PortError::CoverUpstreamConflict { .. } => {
            ApiError::new(400, "telegram.port_conflict", err.to_string())
        }
        PortError::InvalidCoverUpstream { .. } => {
            ApiError::new(400, "telegram.invalid_upstream", err.to_string())
        }
    }
}

fn map_secret_error(err: SecretError) -> ApiError {
    ApiError::new(400, "telegram.invalid_secret", err.to_string())
}

fn map_config_error(err: ConfigError) -> ApiError {
    let text = err.to_string();
    match err {
        ConfigError::InvalidJson { reason } => ApiError::invalid_body(reason),
        ConfigError::UnsupportedSchema { .. } => ApiError::invalid_body(text),
        ConfigError::UnsupportedPreset { .. } => {
            ApiError::new(400, "telegram.invalid_config", text)
        }
        ConfigError::Port(port) => map_port_error(port),
        ConfigError::Egress(egress) => {
            ApiError::new(400, "telegram.invalid_upstream", egress.to_string())
        }
        ConfigError::Address(address) => {
            ApiError::new(400, "telegram.invalid_config", address.to_string())
        }
        ConfigError::Secret(secret) => map_secret_error(secret),
        ConfigError::InvalidTproxyConfig { reason } => {
            ApiError::new(400, "telegram.invalid_tproxy_config", reason)
        }
    }
}

fn map_user_error(err: UserError) -> ApiError {
    match err {
        UserError::InvalidUserId { reason } => {
            ApiError::new(400, "telegram.invalid_user_id", reason)
        }
        UserError::DuplicateUserId { user_id } => ApiError::new(
            409,
            "telegram.duplicate_user_id",
            format!("пользователь с идентификатором '{user_id}' уже существует"),
        )
        .with_details(serde_json::json!({ "userId": user_id })),
        UserError::InvalidSecret(secret) => map_secret_error(secret),
        UserError::DuplicateSecret { existing_remark } => ApiError::new(
            400,
            "telegram.duplicate_secret",
            format!("секрет уже используется пользователем '{existing_remark}'"),
        ),
        UserError::NotFound { user_id } => {
            let message = if user_id.is_empty() {
                "пользователи не настроены".to_owned()
            } else {
                "пользователь не найден".to_owned()
            };
            let mut error = ApiError::not_found(message);
            if !user_id.is_empty() {
                error = error.with_details(serde_json::json!({ "userId": user_id }));
            }
            error
        }
        UserError::EntropyFailed { reason } => {
            ApiError::internal(format!("не удалось сгенерировать секрет: {reason}"))
        }
    }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0u8; N];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("генератор случайных чисел: {e}"))?;
    Ok(bytes)
}

fn random_secret() -> Result<MtProtoSecret, String> {
    loop {
        let bytes = random_bytes::<16>()?;
        let secret = MtProtoSecret::from_bytes(bytes);
        if !secret.is_all_zero() {
            return Ok(secret);
        }
    }
}

struct OsEntropy;

impl EntropySource for OsEntropy {
    fn next_secret_bytes(&mut self) -> Result<[u8; 16], String> {
        random_bytes::<16>()
    }
}

pub(crate) fn read_total_ram_mb() -> u32 {
    let Ok(raw) = fs::read_to_string("/proc/meminfo") else {
        return 0;
    };
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let Some(kb) = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
            else {
                return 0;
            };
            return u32::try_from(kb / 1024).unwrap_or(u32::MAX);
        }
    }
    0
}

/// Снимок открытого loopback-слушателя TProxy (без секретов).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenerInfo {
    pub id: String,
    pub listen: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admin: Option<String>,
}

/// Честное описание транспортов, реально подключённых в этом бинаре.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransportInfo {
    /// `listening`, `stopped` или `error` — фактическое состояние loopback TProxy.
    pub web_tproxy: &'static str,
    /// `listening`, `stopped` или `not_implemented` — состояние прямого MTProto Fake-TLS.
    pub direct_mtproto: &'static str,
    /// `listening`, `stopped` или `not_implemented` — состояние локального сырого MTProto.
    pub raw_mtproto: &'static str,
    /// `untouched`, `wan_open` или `wan_error` — состояние WAN-файрвола прямого MTProto.
    pub host_network: &'static str,
}

/// Публичное состояние модуля (`GET /api/m/telegram/state`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StateResponse {
    pub module: &'static str,
    pub ready: bool,
    pub status: TelegramStatus,
    pub transport: TransportInfo,
    pub listeners: Vec<ListenerInfo>,
    pub runtime_error: Option<String>,
    pub tproxy_generation: u64,
}

/// Лимиты одного профиля TProxy (без секрета).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileLimitInfo {
    pub name: String,
    pub backend: String,
    pub carrier_mode: CarrierMode,
    pub secret_len_bytes: usize,
    pub limits: ProfileLimits,
}

/// Итоговые лимиты одного веб-эндпоинта после проверки библиотекой.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointLimitInfo {
    pub endpoint_id: String,
    pub config_file: String,
    pub profiles_file: String,
    pub public_hostname: String,
    pub listen: String,
    pub admin_listen: String,
    pub limits: TproxyLimits,
    pub timeouts: TproxyTimeouts,
    pub profiles: Vec<ProfileLimitInfo>,
}

/// Ответ `GET /api/m/telegram/limits`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitsResponse {
    pub total_ram_mb: u32,
    pub low_ram: bool,
    pub web_enabled: bool,
    pub endpoints: Vec<EndpointLimitInfo>,
}

/// Тело `POST /api/m/telegram/action`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionRequest {
    pub action: String,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub remark: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub secret: Option<String>,
    #[serde(default)]
    pub regenerate_secret: bool,
}

/// Ответ `POST /api/m/telegram/reset`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetResponse {
    pub server: &'static str,
    pub reset: bool,
    pub warnings: Vec<String>,
}

/// Ответ `POST /api/m/telegram/wizard/verify`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WizardVerifyResponse {
    pub overall_status: VerificationStatus,
    pub checks: Vec<VerificationCheck>,
}

/// Абстракция контроллера WAN-файрвола для внедрения изолированной среды в тестах.
pub trait WanFirewallController: Send + Sync {
    fn sync_direct_wan(
        &self,
        desired_port: Option<u16>,
    ) -> Result<WanFirewallSyncOutcome, WanFirewallError>;
    fn inspect(&self, port: u16) -> Result<DirectWanFirewallState, WanFirewallError>;
}

impl<R: WanCommandRunner + Send + Sync> WanFirewallController for WanFirewallManager<R> {
    fn sync_direct_wan(
        &self,
        desired_port: Option<u16>,
    ) -> Result<WanFirewallSyncOutcome, WanFirewallError> {
        match desired_port {
            Some(port) => self.sync(port, true),
            None => self.sync(0, false),
        }
    }

    fn inspect(&self, port: u16) -> Result<DirectWanFirewallState, WanFirewallError> {
        self.probe_port(port)
    }
}

/// Абстракция активной диагностики исходящих каналов `B36` (TCP до DC Telegram, включая SOCKS5).
pub trait UpstreamHealthProber: Send + Sync {
    fn probe_upstream_health(
        &self,
        cfg: &TelegramConfig,
        tunnels: &[CoreTunnelView],
        ifaces: Option<&[CoreInterfaceSnapshot]>,
    ) -> UpstreamHealthStatus;
}

/// Штатная реализация B36-диагностики поверх [`SystemProbes`] (таймаут 2 с на шаг).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemUpstreamHealthProber {
    dc_target: SocketAddr,
}

impl Default for SystemUpstreamHealthProber {
    fn default() -> Self {
        Self {
            dc_target: TELEGRAM_DC_ADDR,
        }
    }
}

impl SystemUpstreamHealthProber {
    /// Создаёт пробер с заданным литеральным адресом DC (для loopback-тестов без внешней сети).
    pub fn with_target(dc_target: SocketAddr) -> Self {
        Self { dc_target }
    }
}

impl UpstreamHealthProber for SystemUpstreamHealthProber {
    fn probe_upstream_health(
        &self,
        cfg: &TelegramConfig,
        tunnels: &[CoreTunnelView],
        ifaces: Option<&[CoreInterfaceSnapshot]>,
    ) -> UpstreamHealthStatus {
        let enabled = cfg.enabled_upstreams();
        if enabled.is_empty() {
            return UpstreamHealthStatus::Ok;
        }
        let mut probes = SystemProbes::with_target(self.dc_target);
        let mut outcomes = Vec::with_capacity(enabled.len());
        for up in &enabled {
            outcomes.push(probe_single_upstream_b36(up, tunnels, ifaces, &mut probes));
        }
        classify_upstream_health(&outcomes)
    }
}

/// Вид живого события ядра для `converge_live` (`MODULES.md §2`, `B110`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveEventKind {
    Connected {
        core_version: String,
        instance_id: String,
    },
    TunnelChanged {
        id: String,
    },
    TunnelDeleted {
        id: String,
    },
    IfaceChanged {
        id: String,
        hook: IfaceHookKind,
    },
}

impl LiveEventKind {
    fn to_core_event(&self) -> CoreEvent {
        match self {
            Self::Connected {
                core_version,
                instance_id,
            } => CoreEvent::Connected {
                core_version: core_version.clone(),
                instance_id: instance_id.clone(),
            },
            Self::TunnelChanged { id } => CoreEvent::TunnelChanged { id: id.clone() },
            Self::TunnelDeleted { id } => CoreEvent::TunnelDeleted { id: id.clone() },
            Self::IfaceChanged { id, hook } => CoreEvent::IfaceChanged {
                id: id.clone(),
                hook: *hook,
            },
        }
    }
}

#[derive(Debug, Default)]
struct CoreConnectionState {
    instance_id: Option<String>,
    connection_epoch: u64,
    local_fetch_generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoreFetchScope {
    Lifecycle,
    ReadOnly,
}

struct ValidatedCoreState {
    tunnels: Vec<CoreTunnelView>,
    tunnel_snapshots: Vec<TunnelSnapshot>,
    interfaces: Vec<CoreInterfaceSnapshot>,
}

#[derive(Debug)]
enum CoreFetchError {
    Unavailable(String),
    Stale(StaleFetchReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum WanRuntimeState {
    #[default]
    Untouched,
    Opened(u16),
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct RuntimeInfo {
    web_online: bool,
    listeners: Vec<ListenerInfo>,
    generation: u64,
    last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct ObservedRuntime {
    runtime: RuntimeInfo,
    wan_state: WanRuntimeState,
    direct_wan_error: String,
    upstream_status: UpstreamHealthStatus,
}

struct ServiceInner {
    worker: RelayWorker,
    runtime: RuntimeInfo,
    token_key: Zeroizing<[u8; 32]>,
    applied_mtproto: Option<MtprotoWorkerSpec>,
    wan_state: WanRuntimeState,
    direct_wan_error: String,
    upstream_status: UpstreamHealthStatus,
}

/// Сервис модуля; разделяется между HTTP-обработчиками через `Arc`.
pub struct TelegramService {
    engines: MtprotoExecutor,
    store: StoreHandle<TelegramConfig>,
    core: Core,
    run_dir: PathBuf,
    fetch_bin: Option<PathBuf>,
    port_policy: PortPolicy,
    dummy_secret: MtProtoSecret,
    total_ram_mb: u32,
    wan_firewall: Arc<dyn WanFirewallController>,
    health_prober: Arc<dyn UpstreamHealthProber>,
    active_managers: Arc<StdMutex<Vec<Arc<Manager>>>>,
    core_conn: StdMutex<CoreConnectionState>,
    observed: StdMutex<ObservedRuntime>,
    fetch_gate: Mutex<()>,
    inner: Mutex<ServiceInner>,
    reveal_limiter: StdMutex<HashMap<String, i64>>,
    ready: AtomicBool,
}

impl TelegramService {
    /// Создаёт сервис со штатным контроллером WAN-файрвола роутера.
    pub fn new(
        store: StoreHandle<TelegramConfig>,
        core: Core,
        run_dir: PathBuf,
        total_ram_mb: u32,
        port_policy: PortPolicy,
        engines: MtprotoExecutor,
    ) -> Result<Self, String> {
        let wan: Arc<dyn WanFirewallController> = Arc::new(WanFirewallManager::with_system_runner(
            WanFirewallLayout::router_default(),
            port_policy.clone(),
        ));
        Self::with_wan_firewall(store, core, run_dir, total_ram_mb, port_policy, engines, wan)
    }

    /// Создаёт сервис с заданным контроллером WAN-файрвола (для изолированных тестов).
    pub fn with_wan_firewall(
        store: StoreHandle<TelegramConfig>,
        core: Core,
        run_dir: PathBuf,
        total_ram_mb: u32,
        port_policy: PortPolicy,
        engines: MtprotoExecutor,
        wan_firewall: Arc<dyn WanFirewallController>,
    ) -> Result<Self, String> {
        Self::with_deps(
            store,
            core,
            run_dir,
            total_ram_mb,
            port_policy,
            engines,
            wan_firewall,
            Arc::new(SystemUpstreamHealthProber::default()),
        )
    }

    /// Создаёт сервис с внедряемыми контроллером WAN-файрвола и B36-пробером.
    #[allow(clippy::too_many_arguments)]
    pub fn with_deps(
        store: StoreHandle<TelegramConfig>,
        core: Core,
        run_dir: PathBuf,
        total_ram_mb: u32,
        port_policy: PortPolicy,
        engines: MtprotoExecutor,
        wan_firewall: Arc<dyn WanFirewallController>,
        health_prober: Arc<dyn UpstreamHealthProber>,
    ) -> Result<Self, String> {
        ensure_private_dir(&run_dir)?;
        let dummy_secret = random_secret()?;
        let token_key = match store.get().token_key.as_deref() {
            Some(raw) => Zeroizing::new(decode_token_key(raw)?),
            None => Zeroizing::new(random_bytes::<32>()?),
        };
        let active_managers = Arc::new(StdMutex::new(Vec::new()));
        let worker = RelayWorker::new(Arc::clone(&active_managers))?;
        Ok(Self {
            engines,
            store,
            core,
            run_dir,
            fetch_bin: None,
            port_policy,
            dummy_secret,
            total_ram_mb,
            wan_firewall,
            health_prober,
            active_managers,
            core_conn: StdMutex::new(CoreConnectionState::default()),
            observed: StdMutex::new(ObservedRuntime::default()),
            fetch_gate: Mutex::new(()),
            inner: Mutex::new(ServiceInner {
                worker,
                runtime: RuntimeInfo::default(),
                token_key,
                applied_mtproto: None,
                wan_state: WanRuntimeState::Untouched,
                direct_wan_error: String::new(),
                upstream_status: UpstreamHealthStatus::Ok,
            }),
            reveal_limiter: StdMutex::new(HashMap::new()),
            ready: AtomicBool::new(false),
        })
    }

    /// Задаёт путь к `awgm-fetch` из `AWGM_FETCH` для проверки TLS-сертификатов (`Q13`, `MODULES.md §8`).
    pub fn with_fetch_bin(mut self, fetch_bin: Option<PathBuf>) -> Self {
        self.fetch_bin = fetch_bin;
        self
    }

    fn snapshot_observed(&self) -> ObservedRuntime {
        self.observed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn publish_observed(&self, inner: &ServiceInner) {
        let mut obs = self
            .observed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        obs.runtime = inner.runtime.clone();
        obs.wan_state = inner.wan_state;
        obs.direct_wan_error = inner.direct_wan_error.clone();
        obs.upstream_status = inner.upstream_status;
    }

    /// Фиксирует `instance_id` нового подключения `connected`, продвигает эпоху подключения
    /// и локальное поколение запросов, немедленно инвалидируя все незавершённые чтения.
    pub fn record_core_connected(&self, instance_id: String) -> Result<u64, StaleFetchReason> {
        let trimmed = instance_id.trim();
        if trimmed.is_empty() {
            return Err(StaleFetchReason::UnconfirmedConnectionInstance);
        }
        let mut conn = self
            .core_conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(prev) = conn.instance_id.as_deref()
            && prev != trimmed
        {
            log::info(format_args!(
                "новое подключение к ядру (instance_id сменился: {prev} -> {trimmed})"
            ));
        }
        conn.connection_epoch = conn.connection_epoch.saturating_add(1);
        conn.local_fetch_generation = conn.local_fetch_generation.saturating_add(1);
        conn.instance_id = Some(trimmed.to_owned());
        Ok(conn.connection_epoch)
    }

    /// Фиксирует `instance_id` активного подключения к ядру (`MODULES.md §2`).
    pub async fn set_core_instance_id(&self, instance_id: String) {
        let _ = self.record_core_connected(instance_id);
    }

    /// Готовность модуля для `GET /api/m/telegram/status` (выставляется после `POST /ready`).
    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }

    pub(crate) fn set_ready(&self, ready: bool) {
        self.ready.store(ready, Ordering::SeqCst);
    }

    async fn lock_inner(&self) -> MutexGuard<'_, ServiceInner> {
        self.inner.lock().await
    }

    fn try_lock_inner(&self) -> Result<MutexGuard<'_, ServiceInner>, ApiError> {
        self.inner
            .try_lock()
            .map_err(|_| ApiError::conflict("изменяющая операция уже выполняется"))
    }

    fn redact(&self, cfg: &TelegramConfig, message: String) -> String {
        redact_secrets_from_message(&message, &[cfg], Some(&self.dummy_secret))
    }

    fn orchestrator_options(&self) -> OrchestratorOptions {
        OrchestratorOptions::new(self.dummy_secret.clone())
            .with_total_ram_mb(self.total_ram_mb)
    }

    fn desired_artifacts(
        &self,
        cfg: &TelegramConfig,
    ) -> Result<crate::candidate::StagedWebArtifacts, String> {
        if !cfg.is_web_enabled() {
            return Ok(crate::candidate::StagedWebArtifacts::default());
        }
        let options = self.orchestrator_options();
        render_web_artifacts_for_config(cfg, None, &options, now_unix())
            .map_err(|e| self.redact(cfg, e.to_string()))
    }

    fn validate_artifacts(
        &self,
        cfg: &TelegramConfig,
        artifacts: &crate::candidate::StagedWebArtifacts,
    ) -> Result<(), String> {
        for ep in &artifacts.endpoints {
            let validated = validate_tproxy_config_json(&ep.config_json, None)
                .map_err(|e| self.redact(cfg, e.to_string()))?;
            validate_tproxy_profiles_json(&ep.profiles_json, &validated.limits)
                .map_err(|e| self.redact(cfg, e.to_string()))?;
        }
        Ok(())
    }

    fn validate_for_client(&self, cfg: &TelegramConfig) -> Result<(), ApiError> {
        let artifacts = self
            .desired_artifacts(cfg)
            .map_err(|e| ApiError::new(400, "telegram.invalid_config", e))?;
        self.validate_artifacts(cfg, &artifacts)
            .map_err(|e| ApiError::new(400, "telegram.invalid_tproxy_config", e))?;
        if cfg.enabled && (cfg.is_direct_enabled() || cfg.is_raw_enabled()) {
            MtprotoWorkerSpec::from_config(cfg, &self.dummy_secret, false, now_unix())
                .map_err(|e| ApiError::new(400, "telegram.invalid_config", self.redact(cfg, e)))?;
        }
        Ok(())
    }

    /// Применяет конфигурацию к файлам в `AWGM_RUN_DIR` и loopback-реле TProxy.
    fn apply_runtime_locked(
        &self,
        inner: &mut ServiceInner,
        cfg: &TelegramConfig,
    ) -> Result<(), String> {
        self.apply_runtime_locked_mode(inner, cfg, false)
    }

    fn apply_runtime_locked_mode(
        &self,
        inner: &mut ServiceInner,
        cfg: &TelegramConfig,
        restart: bool,
    ) -> Result<(), String> {
        let artifacts = match self.desired_artifacts(cfg) {
            Ok(a) => a,
            Err(e) => {
                inner.runtime.last_error = Some(e.clone());
                return Err(e);
            }
        };
        if let Err(e) = self.validate_artifacts(cfg, &artifacts) {
            inner.runtime.last_error = Some(e.clone());
            return Err(e);
        }

        let mut writes: Vec<(String, Vec<u8>)> = Vec::new();
        writes.push(("token.key".to_owned(), inner.token_key.to_vec()));
        for ep in &artifacts.endpoints {
            writes.push((
                ep.config_file_name.clone(),
                ep.config_json.as_bytes().to_vec(),
            ));
            writes.push((
                ep.profiles_file_name.clone(),
                ep.profiles_json.as_bytes().to_vec(),
            ));
        }
        let desired_names: BTreeSet<String> = writes.iter().map(|(name, _)| name.clone()).collect();
        let existing = match list_managed_files(&self.run_dir) {
            Ok(names) => names,
            Err(e) => {
                inner.runtime.last_error = Some(e.clone());
                return Err(e);
            }
        };

        let mut snapshot: Vec<(String, Option<Vec<u8>>)> = Vec::new();
        for name in &existing {
            let path = self.run_dir.join(name);
            match fs::read(&path) {
                Ok(bytes) => snapshot.push((name.clone(), Some(bytes))),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    snapshot.push((name.clone(), None));
                }
                Err(e) => {
                    let msg = format!("чтение {}: {e}", path.display());
                    inner.runtime.last_error = Some(msg.clone());
                    return Err(msg);
                }
            }
        }
        for name in &desired_names {
            if !existing.contains(name) {
                snapshot.push((name.clone(), None));
            }
        }
        let rollback = |snapshot: &[(String, Option<Vec<u8>>)]| {
            for (name, bytes) in snapshot {
                let path = self.run_dir.join(name);
                match bytes {
                    Some(bytes) => {
                        if let Err(e) = write_atomic_0600(&path, bytes) {
                            log::warn(format_args!("откат {}: {e}", path.display()));
                        }
                    }
                    None => {
                        if let Err(e) = fs::remove_file(&path)
                            && e.kind() != std::io::ErrorKind::NotFound
                        {
                            log::warn(format_args!("откат {}: {e}", path.display()));
                        }
                    }
                }
            }
        };

        let write_result = (|| -> Result<(), String> {
            for (name, bytes) in &writes {
                let path = self.run_dir.join(name);
                if file_matches(&path, bytes) {
                    continue;
                }
                write_atomic_0600(&path, bytes)
                    .map_err(|e| format!("запись файла tproxy {name}: {e}"))?;
            }
            for name in &existing {
                if desired_names.contains(name) {
                    continue;
                }
                let path = self.run_dir.join(name);
                match fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("удаление файла tproxy {name}: {e}")),
                }
            }
            Ok(())
        })();
        if let Err(e) = write_result {
            rollback(&snapshot);
            inner.runtime.last_error = Some(e.clone());
            return Err(e);
        }

        let mut ordered: Vec<_> = artifacts.endpoints.iter().collect();
        ordered.sort_by_key(|ep| if ep.is_primary { 0 } else { 1 });
        let mut loaded = Vec::with_capacity(ordered.len());
        for ep in ordered {
            let path = self.run_dir.join(&ep.config_file_name);
            match load_tproxy_files(&path, None, None) {
                Ok(files) => loaded.push(files),
                Err(e) => {
                    rollback(&snapshot);
                    let msg = format!("проверка файлов tproxy {}: {e}", ep.config_file_name);
                    inner.runtime.last_error = Some(msg.clone());
                    return Err(msg);
                }
            }
        }

        let reply = match if restart {
            inner.worker.restart(loaded)
        } else {
            inner.worker.apply(loaded)
        } {
            Ok(reply) => reply,
            Err(e) => {
                rollback(&snapshot);
                inner.runtime.last_error = Some(e.clone());
                return Err(e);
            }
        };
        let error = reply.result.as_ref().err().cloned();
        let web_online = if cfg.is_web_enabled() && cfg.primary_is_external() {
            error.is_none()
                && artifacts
                    .endpoints
                    .iter()
                    .all(|ep| reply.listeners.iter().any(|l| l.id == ep.endpoint_id))
        } else {
            reply
                .listeners
                .iter()
                .any(|listener| listener.id == PRIMARY_ENDPOINT_ID)
        };
        inner.runtime = RuntimeInfo {
            web_online,
            listeners: reply.listeners,
            generation: reply.generation,
            last_error: error.clone(),
        };
        if let Some(e) = error {
            rollback(&snapshot);
            return Err(format!("веб-прокси TProxy: {e}"));
        }
        Ok(())
    }

    async fn sync_mtproto_locked(
        &self,
        inner: &mut ServiceInner,
        cfg: &TelegramConfig,
        allow_public_direct: bool,
        force: bool,
    ) -> Result<(), ApiError> {
        let wanted = cfg.enabled && (cfg.is_direct_enabled() || cfg.is_raw_enabled());
        if !wanted {
            self.engines.stop().await;
            remove_mtproto_runtime_files(&self.run_dir);
            inner.applied_mtproto = None;
            return Ok(());
        }
        if !self.engines.available() {
            self.engines.stop().await;
            remove_mtproto_runtime_files(&self.run_dir);
            inner.applied_mtproto = None;
            return refuse_absent_transport(cfg);
        }

        let spec = MtprotoWorkerSpec::from_config(
            cfg,
            &self.dummy_secret,
            allow_public_direct,
            now_unix(),
        )
        .map_err(|e| ApiError::new(400, "telegram.invalid_config", self.redact(cfg, e)))?;

        // B40: при неизменной эффективной конфигурации и работающем исполнителе перезапуска нет.
        if !force
            && inner.applied_mtproto.as_ref() == Some(&spec)
            && self.engines.is_running().await
        {
            return Ok(());
        }

        self.engines.stop().await;
        let payload = Zeroizing::new(
            serde_json::to_vec(&spec)
                .map_err(|e| ApiError::internal(format!("сериализация конфига MTProto: {e}")))?,
        );
        let cfg_path = self.run_dir.join(MTPROTO_CONFIG_FILE);
        let stats_sock_path = self.run_dir.join(MTPROTO_STATS_SOCK);
        write_atomic_0600(&cfg_path, &payload)
            .map_err(|e| ApiError::internal(format!("запись конфига MTProto: {e}")))?;

        let secrets_to_redact = spec.secrets_for_redaction();
        match self
            .engines
            .start(
                &cfg_path,
                &stats_sock_path,
                spec.direct_listen.clone(),
                spec.raw_listen.clone(),
                secrets_to_redact,
            )
            .await
        {
            Ok(()) => {
                inner.applied_mtproto = Some(spec);
                Ok(())
            }
            Err(err) => {
                remove_mtproto_runtime_files(&self.run_dir);
                inner.applied_mtproto = None;
                let code = err.code;
                Err(ApiError::new(
                    if err.status.as_u16() == 503 { 503 } else { 500 },
                    "telegram.runtime_error",
                    format!("MTProto не запущен ({code})"),
                )
                .with_details(serde_json::json!({ "engineCode": code })))
            }
        }
    }

    async fn fetch_core_egress_validated(
        &self,
        cfg: &TelegramConfig,
        event: Option<&CoreEvent>,
        scope: CoreFetchScope,
    ) -> Result<ValidatedCoreState, CoreFetchError> {
        let token = {
            let mut conn = self
                .core_conn
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if scope == CoreFetchScope::Lifecycle {
                conn.local_fetch_generation = conn.local_fetch_generation.saturating_add(1);
            }
            LocalFetchToken {
                request_generation: conn.local_fetch_generation.max(1),
                connection_epoch: conn.connection_epoch,
                connection_instance: conn.instance_id.clone(),
            }
        };

        let Some(expected_before) = token.connection_instance.as_deref() else {
            return Err(CoreFetchError::Stale(
                StaleFetchReason::UnconfirmedConnectionInstance,
            ));
        };

        let raw_tunnels = self
            .core
            .tunnels()
            .await
            .map_err(|e| CoreFetchError::Unavailable(format!("GET /tunnels: {e}")))?;

        // Промежуточная проверка `instance_id`, эпохи и поколения между двумя неатомарными GET.
        {
            let conn = self
                .core_conn
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if conn.connection_epoch != token.connection_epoch {
                return Err(CoreFetchError::Stale(
                    StaleFetchReason::StaleConnectionEpoch {
                        received: token.connection_epoch,
                        current: conn.connection_epoch,
                    },
                ));
            }
            match conn.instance_id.as_deref() {
                None => {
                    return Err(CoreFetchError::Stale(
                        StaleFetchReason::UnconfirmedConnectionInstance,
                    ));
                }
                Some(mid) if mid != expected_before => {
                    return Err(CoreFetchError::Stale(
                        StaleFetchReason::ConnectionInstanceMismatch {
                            expected: expected_before.to_owned(),
                            observed: mid.to_owned(),
                        },
                    ));
                }
                Some(_) => {}
            }
            if scope == CoreFetchScope::Lifecycle
                && conn.local_fetch_generation != token.request_generation
            {
                return Err(CoreFetchError::Stale(
                    StaleFetchReason::SupersededRequestGeneration {
                        received: token.request_generation,
                        current: conn.local_fetch_generation,
                    },
                ));
            }
        }

        let raw_ifaces = self
            .core
            .ndms_interfaces()
            .await
            .map_err(|e| CoreFetchError::Unavailable(format!("GET /ndms/interfaces: {e}")))?;

        let (current_gen, current_epoch, observed_after) = {
            let conn = self
                .core_conn
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let current_gen = if scope == CoreFetchScope::Lifecycle {
                conn.local_fetch_generation
            } else {
                token.request_generation
            };
            (
                current_gen,
                conn.connection_epoch,
                conn.instance_id.clone(),
            )
        };

        let core_ifaces: Vec<CoreInterfaceSnapshot> =
            raw_ifaces.into_iter().map(convert_core_iface).collect();
        let core_tunnels: Vec<CoreTunnelView> = raw_tunnels
            .into_iter()
            .map(|t| convert_core_tunnel_view(t, &core_ifaces))
            .collect();

        let fetched = FetchedCoreState {
            token,
            tunnels: core_tunnels,
            interfaces: core_ifaces,
            observed_instance_after: observed_after.clone(),
        };

        validate_fetched_core_state(
            &fetched,
            cfg,
            FetchValidationContext {
                current_fetch_generation: current_gen,
                current_connection_epoch: current_epoch,
                expected_instance: observed_after.as_deref(),
                event,
            },
        )
        .map_err(CoreFetchError::Stale)?;

        let tunnel_snapshots: Vec<TunnelSnapshot> =
            fetched.tunnels.iter().map(|v| v.tunnel.clone()).collect();
        Ok(ValidatedCoreState {
            tunnels: fetched.tunnels,
            tunnel_snapshots,
            interfaces: fetched.interfaces,
        })
    }

    async fn probe_upstream_health_async(
        &self,
        cfg: &TelegramConfig,
        tunnels: Vec<CoreTunnelView>,
        ifaces: Option<Vec<CoreInterfaceSnapshot>>,
    ) -> UpstreamHealthStatus {
        let prober = Arc::clone(&self.health_prober);
        let cfg = cfg.clone();
        tokio::task::spawn_blocking(move || {
            prober.probe_upstream_health(&cfg, &tunnels, ifaces.as_deref())
        })
        .await
        .unwrap_or(UpstreamHealthStatus::Degraded)
    }

    async fn refresh_upstream_health_locked(
        &self,
        inner: &mut ServiceInner,
        cfg: &TelegramConfig,
        event: Option<&CoreEvent>,
        scope: CoreFetchScope,
    ) -> Result<(), StaleFetchReason> {
        if !cfg.enabled {
            inner.upstream_status = UpstreamHealthStatus::Ok;
            self.publish_observed(inner);
            return Ok(());
        }
        match self.fetch_core_egress_validated(cfg, event, scope).await {
            Ok(validated) => {
                inner.upstream_status =
                    compute_upstream_health(cfg, &validated.tunnels, &validated.interfaces);
                self.publish_observed(inner);
                Ok(())
            }
            Err(CoreFetchError::Stale(reason)) => Err(reason),
            Err(CoreFetchError::Unavailable(_)) => {
                inner.upstream_status = passive_unavailable_upstream_health(cfg);
                self.publish_observed(inner);
                Ok(())
            }
        }
    }

    fn tproxy_metrics_snapshot(&self) -> TproxyMetricsSnapshot {
        let managers = self
            .active_managers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let mut out = TproxyMetricsSnapshot::default();
        for manager in managers {
            let m = manager.metrics();
            let c = manager.capacity();
            out.sessions_live = out.sessions_live.saturating_add(c.sessions);
            out.streams_live = out.streams_live.saturating_add(c.streams);
            out.backend_dials_in_flight = out
                .backend_dials_in_flight
                .saturating_add(c.backend_dials_in_flight);
            out.pending_bytes = out.pending_bytes.saturating_add(c.pending_bytes);
            out.pending_items = out.pending_items.saturating_add(c.pending_items);
            out.sessions_created_total = out
                .sessions_created_total
                .saturating_add(m.sessions_created);
            out.sessions_closed_total =
                out.sessions_closed_total.saturating_add(m.sessions_closed);
            out.streams_opened_total = out.streams_opened_total.saturating_add(m.streams_opened);
            out.streams_rejected_total = out
                .streams_rejected_total
                .saturating_add(m.streams_rejected);
            out.backend_dial_failures_total = out
                .backend_dial_failures_total
                .saturating_add(m.backend_dial_failures);
            out.bytes_up_total = out.bytes_up_total.saturating_add(m.bytes_up);
            out.bytes_down_total = out.bytes_down_total.saturating_add(m.bytes_down);
            out.limit_hits_total = out.limit_hits_total.saturating_add(m.limit_hits);
        }
        out
    }

    async fn read_mtproto_stats(&self, running: bool) -> MtProtoStats {
        if !running {
            return MtProtoStats { connected_count: 0 };
        }
        let path = self.run_dir.join(MTPROTO_STATS_SOCK);
        let fut = async {
            let mut stream = tokio::net::UnixStream::connect(&path).await.ok()?;
            let mut buf = Vec::with_capacity(64);
            let mut limited = (&mut stream).take(256);
            limited.read_to_end(&mut buf).await.ok()?;
            let v: Value = serde_json::from_slice(&buf).ok()?;
            v.get("connectedCount").and_then(Value::as_u64)
        };
        let connected_count = tokio::time::timeout(Duration::from_millis(200), fut)
            .await
            .ok()
            .flatten()
            .unwrap_or(0);
        MtProtoStats { connected_count }
    }

    async fn runtime_snapshot_from_observed(
        &self,
        cfg: &TelegramConfig,
        obs: &ObservedRuntime,
    ) -> RuntimeSnapshot {
        let state = self.engines.status().await;
        let mt = &state["mtproto"];
        let running = mt["running"] == true;
        let info = &mt["info"];
        let mtproto_stats = self.read_mtproto_stats(running).await;
        let tproxy_stats = self.tproxy_metrics_snapshot();
        RuntimeSnapshot {
            direct_online: running && !info["direct"].is_null(),
            raw_online: running && !info["raw"].is_null(),
            web_proxy_online: cfg.is_web_enabled() && obs.runtime.web_online,
            upstream_status: obs.upstream_status,
            direct_wan_error: obs.direct_wan_error.clone(),
            stats: TrafficStats {
                mtproto: mtproto_stats,
                tproxy: tproxy_stats,
            },
        }
    }

    async fn runtime_snapshot(&self, cfg: &TelegramConfig, inner: &ServiceInner) -> RuntimeSnapshot {
        self.publish_observed(inner);
        let obs = ObservedRuntime {
            runtime: inner.runtime.clone(),
            wan_state: inner.wan_state,
            direct_wan_error: inner.direct_wan_error.clone(),
            upstream_status: inner.upstream_status,
        };
        self.runtime_snapshot_from_observed(cfg, &obs).await
    }

    async fn status_from_locked(&self, cfg: &TelegramConfig, inner: &ServiceInner) -> TelegramStatus {
        let runtime = self.runtime_snapshot(cfg, inner).await;
        TelegramStatus::from_snapshot(cfg, &runtime, now_unix())
    }

    async fn state_response(&self) -> StateResponse {
        // Снимок состояния читается без ожидания мутационного мьютекса,
        // поэтому конкурентные GET /state не блокируются на WAN-файрволе и старте движков.
        let obs = self.snapshot_observed();
        let cfg = (*self.store.get()).clone();
        let runtime = self.runtime_snapshot_from_observed(&cfg, &obs).await;
        let status = TelegramStatus::from_snapshot(&cfg, &runtime, now_unix());
        let web_tproxy = if !cfg.is_web_enabled() {
            "stopped"
        } else if obs.runtime.web_online {
            "listening"
        } else if obs.runtime.last_error.is_some() {
            "error"
        } else {
            "stopped"
        };
        let state = self.engines.status().await;
        let running = state["mtproto"]["running"] == true;
        let transport = |role: &str| {
            if running && !state["mtproto"]["info"][role].is_null() {
                "listening"
            } else if self.engines.available() {
                "stopped"
            } else {
                "not_implemented"
            }
        };
        let host_network = match obs.wan_state {
            WanRuntimeState::Opened(_) => "wan_open",
            WanRuntimeState::Error => "wan_error",
            WanRuntimeState::Untouched => "untouched",
        };
        StateResponse {
            module: MODULE_NAME,
            ready: self.is_ready(),
            status,
            transport: TransportInfo {
                web_tproxy,
                direct_mtproto: transport("direct"),
                raw_mtproto: transport("raw"),
                host_network,
            },
            listeners: obs.runtime.listeners,
            runtime_error: obs.runtime.last_error,
            tproxy_generation: obs.runtime.generation,
        }
    }

    async fn sync_direct_wan_async(
        &self,
        port: Option<u16>,
    ) -> Result<WanFirewallSyncOutcome, WanFirewallError> {
        let wan = Arc::clone(&self.wan_firewall);
        tokio::task::spawn_blocking(move || wan.sync_direct_wan(port))
            .await
            .map_err(|e| WanFirewallError::HookExecFailed {
                reason: format!("задача WAN-файрвола прервана: {e}"),
                rollback_error: None,
            })?
    }

    async fn rollback_wan_async(
        &self,
        inner: &mut ServiceInner,
        wan_changed_pre: bool,
        old_wan: Option<u16>,
        prev_wan_state: WanRuntimeState,
        prev_wan_error: &str,
    ) {
        if wan_changed_pre {
            let _ = self.sync_direct_wan_async(old_wan).await;
            inner.wan_state = prev_wan_state;
            inner.direct_wan_error = prev_wan_error.to_owned();
        }
    }

    /// Стартовая сходимость (`B42`, `B43`, `B31`, `B44`–`B51`, `MODULES.md §4`):
    /// при включённом сервисе сначала MTProto (и WAN-файрвол), затем TProxy;
    /// при отказе обязательного слушателя возвращает ошибку (код `78`), не посылая `/ready`.
    pub async fn converge_startup(&self) -> Result<(), String> {
        let mut inner = self.lock_inner().await;
        let mut cfg = (*self.store.get()).clone();

        if !cfg.enabled {
            let _ = inner.worker.apply(Vec::new());
            inner.runtime = RuntimeInfo::default();
            self.engines.stop().await;
            inner.applied_mtproto = None;
            let _ = remove_all_managed_files(&self.run_dir);
            match self.sync_direct_wan_async(None).await {
                Ok(_) => {
                    inner.wan_state = WanRuntimeState::Untouched;
                    inner.direct_wan_error.clear();
                }
                Err(err) => {
                    let msg = self.redact(&cfg, err.to_string());
                    log::warn(format_args!("снятие WAN-файрвола на старте: {msg}"));
                    inner.wan_state = WanRuntimeState::Error;
                    inner.direct_wan_error = msg;
                }
            }
            inner.upstream_status = UpstreamHealthStatus::Ok;
            self.publish_observed(&inner);
            return Ok(());
        }

        // B31: если включённый веб-режим загружен без сохранённого tokenKey,
        // сохраняем сгенерированный ключ в AWGM_DATA_FILE до /ready.
        if cfg.is_web_enabled() && cfg.token_key.is_none() {
            let encoded = URL_SAFE_NO_PAD.encode(*inner.token_key);
            cfg.token_key = Some(encoded.clone());
            self.store
                .update(move |data| {
                    data.token_key = Some(encoded);
                    Ok::<(), Infallible>(())
                })
                .await
                .map_err(|e| format!("сохранение tokenKey на старте: {e}"))?;
        }

        self.validate_for_client(&cfg)
            .map_err(|e| e.message)?;

        if let Err(reason) = self
            .refresh_upstream_health_locked(&mut inner, &cfg, None, CoreFetchScope::Lifecycle)
            .await
        {
            return Err(format!("несогласованное состояние ядра на старте: {reason}"));
        }

        let desired_wan = desired_public_wan_port(&cfg);
        let mut allow_public_direct = false;
        let mut wan_opened_now = false;
        match desired_wan {
            Some(port) => match self.sync_direct_wan_async(Some(port)).await {
                Ok(WanFirewallSyncOutcome::Opened { port }) => {
                    inner.wan_state = WanRuntimeState::Opened(port);
                    inner.direct_wan_error.clear();
                    allow_public_direct = true;
                    wan_opened_now = true;
                }
                Ok(WanFirewallSyncOutcome::NotApplicable) => {
                    // B38: без подтверждённого правила WAN-файрвола 0.0.0.0 не открывается.
                    inner.wan_state = WanRuntimeState::Untouched;
                    inner.direct_wan_error = WAN_NOT_APPLICABLE_REASON.to_owned();
                    allow_public_direct = false;
                }
                Ok(WanFirewallSyncOutcome::Closed) => {
                    inner.wan_state = WanRuntimeState::Untouched;
                    inner.direct_wan_error.clear();
                }
                Err(err) => {
                    // Fail-closed по экспозиции: при сбое WAN-файрвола 0.0.0.0 не открывается.
                    let msg = self.redact(&cfg, err.to_string());
                    log::warn(format_args!("WAN-файрвол на старте: {msg}"));
                    inner.wan_state = WanRuntimeState::Error;
                    inner.direct_wan_error = msg;
                    allow_public_direct = false;
                }
            },
            None => match self.sync_direct_wan_async(None).await {
                Ok(_) => {
                    inner.wan_state = WanRuntimeState::Untouched;
                    inner.direct_wan_error.clear();
                }
                Err(err) => {
                    let msg = self.redact(&cfg, err.to_string());
                    log::warn(format_args!("снятие WAN-файрвола на старте: {msg}"));
                    inner.wan_state = WanRuntimeState::Error;
                    inner.direct_wan_error = msg;
                }
            },
        }

        // B42 + B43: при включении сначала MTProto, ошибка обязательного слушателя — отказ старта (код 78).
        if let Err(e) = self
            .sync_mtproto_locked(&mut inner, &cfg, allow_public_direct, false)
            .await
        {
            if wan_opened_now {
                let _ = self.sync_direct_wan_async(None).await;
                inner.wan_state = WanRuntimeState::Untouched;
            }
            let _ = remove_all_managed_files(&self.run_dir);
            return Err(e.message);
        }

        // B42: после готовности MTProto запускаем веб-прокси TProxy.
        if let Err(e) = self.apply_runtime_locked(&mut inner, &cfg) {
            let _ = inner.worker.apply(Vec::new());
            inner.runtime = RuntimeInfo::default();
            self.engines.stop().await;
            inner.applied_mtproto = None;
            if wan_opened_now {
                let _ = self.sync_direct_wan_async(None).await;
                inner.wan_state = WanRuntimeState::Untouched;
            }
            let _ = remove_all_managed_files(&self.run_dir);
            self.publish_observed(&inner);
            return Err(e);
        }
        self.publish_observed(&inner);
        Ok(())
    }

    /// Перепроверка по живому событию ядра (`connected`, `tunnel.*`, `iface.changed`):
    /// перечитывает туннели/интерфейсы с проверкой `instance_id`/`stale`/связок,
    /// сверяет WAN-файрвол (включая `tunnel.changed`/`tunnel.deleted`, `B110`)
    /// и сходится к сохранённым настройкам.
    pub async fn converge_live(&self, kind: LiveEventKind) {
        let core_event = kind.to_core_event();
        let changed = {
            let mut inner = self.lock_inner().await;
            let before_runtime = inner.runtime.clone();
            let before_wan_err = inner.direct_wan_error.clone();
            let before_wan_state = inner.wan_state;
            let before_upstream = inner.upstream_status;
            let cfg = (*self.store.get()).clone();

            if let Err(reason) = self
                .refresh_upstream_health_locked(
                    &mut inner,
                    &cfg,
                    Some(&core_event),
                    CoreFetchScope::Lifecycle,
                )
                .await
            {
                // PreservedLastGoodOnStaleFetch: при устаревшем/разорванном чтении ядра
                // сохраняем last-good состояние, WAN-правила и запущенных исполнителей.
                log::warn(format_args!(
                    "отклонён устаревший или противоречивый снимок ядра по событию: {reason}"
                ));
                return;
            }

            let desired_wan = desired_public_wan_port(&cfg);
            // B110: WAN-файрвол сверяется на всех событиях `connected`, `iface.changed`,
            // `tunnel.changed` и `tunnel.deleted`.
            let allow_public_direct = match desired_wan {
                Some(port) => match self.sync_direct_wan_async(Some(port)).await {
                    Ok(WanFirewallSyncOutcome::Opened { port }) => {
                        inner.wan_state = WanRuntimeState::Opened(port);
                        inner.direct_wan_error.clear();
                        true
                    }
                    Ok(WanFirewallSyncOutcome::NotApplicable) => {
                        inner.wan_state = WanRuntimeState::Untouched;
                        inner.direct_wan_error = WAN_NOT_APPLICABLE_REASON.to_owned();
                        false
                    }
                    Ok(WanFirewallSyncOutcome::Closed) => {
                        inner.wan_state = WanRuntimeState::Untouched;
                        inner.direct_wan_error.clear();
                        false
                    }
                    Err(err) => {
                        let msg = self.redact(&cfg, err.to_string());
                        log::warn(format_args!("сверка WAN-файрвола по событию: {msg}"));
                        inner.wan_state = WanRuntimeState::Error;
                        inner.direct_wan_error = msg;
                        false
                    }
                },
                None => {
                    if matches!(
                        inner.wan_state,
                        WanRuntimeState::Opened(_) | WanRuntimeState::Error
                    ) {
                        match self.sync_direct_wan_async(None).await {
                            Ok(_) => {
                                inner.wan_state = WanRuntimeState::Untouched;
                                inner.direct_wan_error.clear();
                            }
                            Err(err) => {
                                let msg = self.redact(&cfg, err.to_string());
                                log::warn(format_args!("снятие WAN-файрвола по событию: {msg}"));
                                inner.wan_state = WanRuntimeState::Error;
                                inner.direct_wan_error = msg;
                            }
                        }
                    }
                    false
                }
            };

            if cfg.enabled {
                if let Err(e) = self
                    .sync_mtproto_locked(&mut inner, &cfg, allow_public_direct, false)
                    .await
                {
                    log::warn(format_args!("сверка MTProto по событию: {}", e.message));
                }
                if let Err(e) = self.apply_runtime_locked(&mut inner, &cfg) {
                    log::warn(format_args!("веб-прокси TProxy не применён: {e}"));
                }
            } else {
                if let Err(e) = self.apply_runtime_locked(&mut inner, &cfg) {
                    log::warn(format_args!("остановка TProxy по событию: {e}"));
                }
                let _ = self.sync_mtproto_locked(&mut inner, &cfg, false, false).await;
            }

            self.publish_observed(&inner);
            inner.runtime != before_runtime
                || inner.direct_wan_error != before_wan_err
                || inner.wan_state != before_wan_state
                || inner.upstream_status != before_upstream
        };
        if changed {
            self.publish_status("reconcile").await;
        }
    }

    /// Штатная остановка (`B42`): сначала TProxy, затем MTProto, затем очистка `AWGM_RUN_DIR`.
    pub async fn shutdown(&self) {
        self.ready.store(false, Ordering::SeqCst);
        let mut inner = self.lock_inner().await;
        inner.worker.shutdown();
        inner.runtime = RuntimeInfo::default();
        self.engines.shutdown().await;
        inner.applied_mtproto = None;
        self.publish_observed(&inner);
        if let Err(e) = remove_all_managed_files(&self.run_dir) {
            log::warn(format_args!("очистка AWGM_RUN_DIR: {e}"));
        }
    }

    async fn publish_invalidation(&self, resource: TelegramResourceKey, reason: &str) {
        let event = Publish::Invalidate {
            resource: resource.as_str().to_owned(),
            reason: reason.to_owned(),
        };
        if let Err(e) = self.core.publish(&event).await {
            log::warn(format_args!(
                "событие {} ({reason}) не опубликовано: {e}",
                resource.as_str()
            ));
        }
    }

    async fn publish_config(&self, reason: &str) {
        self.publish_invalidation(TelegramResourceKey::Config, reason)
            .await;
    }

    async fn publish_status(&self, reason: &str) {
        self.publish_invalidation(TelegramResourceKey::Status, reason)
            .await;
    }

    /// `GET /api/m/telegram/config`.
    pub fn public_config(&self) -> PublicConfig {
        let cfg = self.store.get();
        PublicConfig::from_config(&cfg)
    }

    /// `GET /api/m/telegram/users`.
    pub fn users(&self) -> Vec<PublicTelegramUser> {
        let cfg = self.store.get();
        cfg.users.iter().map(|u| u.to_public()).collect()
    }

    /// Единый шаг «валидация → WAN (если новое открытие) → B42 рантайм → атомарно сохранить»
    /// с откатом при сбое (`B12`, `B21`, `B22`, `B40`, `B42`, `B50`, `B51`).
    async fn commit_locked(
        &self,
        inner: &mut ServiceInner,
        old: &TelegramConfig,
        mut next: TelegramConfig,
        require_runtime: bool,
    ) -> Result<bool, ApiError> {
        self.validate_for_client(&next)?;

        // B34: проверка доступности исходящих интерфейсов при включении или смене выходов.
        if require_runtime
            && should_validate_egress_on_transition(
                old.enabled,
                next.enabled,
                &old.enabled_upstreams(),
                &next.enabled_upstreams(),
            )
        {
            match self
                .fetch_core_egress_validated(&next, None, CoreFetchScope::ReadOnly)
                .await
            {
                Ok(validated) => {
                    if !validated.tunnels.is_empty() || !validated.interfaces.is_empty() {
                        let enabled_ups = next.enabled_upstreams();
                        if enabled_ups.iter().any(|u| {
                            u.kind == UpstreamKind::Direct && !u.device.trim().is_empty()
                        }) {
                            validate_enabled_upstreams_reachability(&enabled_ups, |dev| {
                                check_device_in_core(
                                    dev,
                                    &validated.tunnels,
                                    &validated.interfaces,
                                )
                            })
                            .map_err(|e| {
                                ApiError::new(400, "telegram.invalid_upstream", e.to_string())
                            })?;
                        }
                    }
                }
                Err(CoreFetchError::Stale(reason)) => {
                    return Err(ApiError::new(
                        503,
                        "telegram.core_state_stale",
                        format!("состояние ядра устарело или противоречиво: {reason}"),
                    ));
                }
                Err(CoreFetchError::Unavailable(_)) => {}
            }
        }

        next.token_key = Some(URL_SAFE_NO_PAD.encode(*inner.token_key));

        let old_wan = desired_public_wan_port(old);
        let next_wan = desired_public_wan_port(&next);
        let opens_wan_anew = next_wan.is_some() && next_wan != old_wan;
        let prev_wan_state = inner.wan_state;
        let prev_wan_error = inner.direct_wan_error.clone();
        let prev_allow_public =
            old_wan.is_some() && !matches!(prev_wan_state, WanRuntimeState::Error);
        let mut next_allow_public =
            next_wan.is_some() && !matches!(prev_wan_state, WanRuntimeState::Error);
        let mut wan_changed_pre = false;

        // B50 + WAN safety: перед биндом 0.0.0.0 открываем и проверяем WAN-файрвол.
        if opens_wan_anew {
            let port = next_wan.expect("next_wan проверен выше");
            match self.sync_direct_wan_async(Some(port)).await {
                Ok(WanFirewallSyncOutcome::Opened { port }) => {
                    inner.wan_state = WanRuntimeState::Opened(port);
                    inner.direct_wan_error.clear();
                    next_allow_public = true;
                    wan_changed_pre = true;
                }
                Ok(WanFirewallSyncOutcome::NotApplicable) => {
                    inner.wan_state = WanRuntimeState::Untouched;
                    inner.direct_wan_error = WAN_NOT_APPLICABLE_REASON.to_owned();
                    next_allow_public = false;
                }
                Ok(WanFirewallSyncOutcome::Closed) => {
                    inner.wan_state = WanRuntimeState::Untouched;
                    inner.direct_wan_error.clear();
                    next_allow_public = false;
                }
                Err(err) => {
                    let msg = self.redact(&next, err.to_string());
                    return Err(ApiError::new(500, "telegram.wan_firewall_failed", msg));
                }
            }
        }

        let mtproto_was_running =
            inner.applied_mtproto.is_some() && self.engines.is_running().await;
        let web_was_running = inner.runtime.web_online;

        if next.enabled {
            // B42: при включении сначала MTProto, затем TProxy.
            if (require_runtime || mtproto_was_running)
                && let Err(e) = self
                    .sync_mtproto_locked(inner, &next, next_allow_public, false)
                    .await
            {
                if require_runtime {
                    self.rollback_wan_async(inner, wan_changed_pre, old_wan, prev_wan_state, &prev_wan_error).await;
                    return Err(e);
                }
                // B22: для правки пользователя остановим отклонивший исполнитель, но не блокируем сохранение.
                self.engines.stop().await;
                remove_mtproto_runtime_files(&self.run_dir);
                inner.applied_mtproto = None;
                log::warn(format_args!(
                    "исполнитель MTProto остановлен после отказа применения правки: {}",
                    e.message
                ));
            }

            if (require_runtime || web_was_running)
                && let Err(e) = self.apply_runtime_locked(inner, &next)
            {
                if require_runtime {
                    if mtproto_was_running {
                        let _ = self
                            .sync_mtproto_locked(inner, old, prev_allow_public, false)
                            .await;
                    } else {
                        self.engines.stop().await;
                        remove_mtproto_runtime_files(&self.run_dir);
                        inner.applied_mtproto = None;
                    }
                    self.rollback_wan_async(inner, wan_changed_pre, old_wan, prev_wan_state, &prev_wan_error).await;
                    return Err(ApiError::runtime(e));
                }
                // B22: останавливаем отклонивший правку веб-прокси.
                let _ = inner.worker.apply(Vec::new());
                inner.runtime.web_online = false;
                inner.runtime.listeners.clear();
                log::warn(format_args!(
                    "веб-прокси TProxy остановлен после отказа применения правки: {e}"
                ));
            }
        } else {
            // B42: при выключении сначала TProxy, затем MTProto.
            if let Err(e) = self.apply_runtime_locked(inner, &next) {
                if require_runtime {
                    let _ = self.apply_runtime_locked(inner, old);
                    self.rollback_wan_async(inner, wan_changed_pre, old_wan, prev_wan_state, &prev_wan_error).await;
                    return Err(ApiError::runtime(e));
                }
                log::warn(format_args!("настройки сохранены без применения TProxy: {e}"));
            }
            if let Err(e) = self.sync_mtproto_locked(inner, &next, false, false).await {
                if require_runtime {
                    let _ = self.apply_runtime_locked(inner, old);
                    self.rollback_wan_async(inner, wan_changed_pre, old_wan, prev_wan_state, &prev_wan_error).await;
                    return Err(e);
                }
                log::warn(format_args!(
                    "настройки сохранены без применения MTProto: {}",
                    e.message
                ));
            }
        }

        let stored = next.clone();
        let result = self
            .store
            .update(move |data| {
                *data = stored;
                Ok::<(), Infallible>(())
            })
            .await;
        let written = match result {
            Ok(changed) => matches!(changed, Changed::Written),
            Err(UpdateError::Rejected(never)) => match never {},
            Err(UpdateError::Io(e)) => {
                if old.enabled {
                    if mtproto_was_running {
                        let _ = self
                            .sync_mtproto_locked(inner, old, prev_allow_public, false)
                            .await;
                    } else {
                        self.engines.stop().await;
                        remove_mtproto_runtime_files(&self.run_dir);
                        inner.applied_mtproto = None;
                    }
                    if web_was_running {
                        let _ = self.apply_runtime_locked(inner, old);
                    }
                } else {
                    let _ = self.apply_runtime_locked(inner, old);
                    let _ = self.sync_mtproto_locked(inner, old, false, false).await;
                }
                self.rollback_wan_async(inner, wan_changed_pre, old_wan, prev_wan_state, &prev_wan_error).await;
                return Err(ApiError::internal(format!(
                    "не удалось сохранить настройки: {e}"
                )));
            }
            Err(UpdateError::Closed) => {
                if old.enabled {
                    if mtproto_was_running {
                        let _ = self
                            .sync_mtproto_locked(inner, old, prev_allow_public, false)
                            .await;
                    }
                    if web_was_running {
                        let _ = self.apply_runtime_locked(inner, old);
                    }
                } else {
                    let _ = self.apply_runtime_locked(inner, old);
                    let _ = self.sync_mtproto_locked(inner, old, false, false).await;
                }
                self.rollback_wan_async(inner, wan_changed_pre, old_wan, prev_wan_state, &prev_wan_error).await;
                return Err(ApiError::new(503, "unavailable", "хранилище закрыто"));
            }
        };

        // B51: закрытие WAN после сохранения не блокирует stop/reset/смену сценария.
        if next_wan.is_none()
            && (old_wan.is_some()
                || matches!(
                    inner.wan_state,
                    WanRuntimeState::Opened(_) | WanRuntimeState::Error
                ))
        {
            match self.sync_direct_wan_async(None).await {
                Ok(_) => {
                    inner.wan_state = WanRuntimeState::Untouched;
                    inner.direct_wan_error.clear();
                }
                Err(err) => {
                    let msg = self.redact(&next, err.to_string());
                    log::warn(format_args!("снятие WAN-файрвола: {msg}"));
                    inner.wan_state = WanRuntimeState::Error;
                    inner.direct_wan_error = msg;
                }
            }
        }

        if let Err(reason) = self
            .refresh_upstream_health_locked(inner, &next, None, CoreFetchScope::ReadOnly)
            .await
        {
            log::warn(format_args!(
                "обновление статуса выходов после сохранения пропущено (устаревший снимок ядра): {reason}"
            ));
        }
        self.publish_observed(inner);
        Ok(written)
    }

    /// `PUT /api/m/telegram/config`: строгий патч библиотеки, проверка и применение.
    pub async fn put_config(&self, patch: ConfigPatch) -> Result<PublicConfig, ApiError> {
        let mut inner = self.try_lock_inner()?;
        let old = (*self.store.get()).clone();
        let next = apply_config_patch(
            &old,
            patch,
            &self.port_policy,
            now_unix(),
        )
        .map_err(map_config_error)?;
        self.validate_for_client(&next)?;
        let changed = self
            .commit_locked(&mut inner, &old, next, true)
            .await?;
        let out = PublicConfig::from_config(&self.store.get());
        drop(inner);
        if changed {
            self.publish_config("config").await;
        }
        self.publish_status("config").await;
        Ok(out)
    }

    /// `POST /api/m/telegram/action`: операции запуска, остановки и пользователей.
    pub async fn action(&self, req: ActionRequest) -> Result<TelegramStatus, ApiError> {
        let mut inner = self.try_lock_inner()?;
        let old = (*self.store.get()).clone();
        let now = now_unix();
        let action = req.action.as_str();

        if action == "restart" {
            self.validate_for_client(&old)?;
            if old.enabled && (old.is_direct_enabled() || old.is_raw_enabled()) && !self.engines.available() {
                refuse_absent_transport(&old)?;
            }
            let desired_wan = desired_public_wan_port(&old);
            let allow_public = match desired_wan {
                Some(port) => match self.sync_direct_wan_async(Some(port)).await {
                    Ok(WanFirewallSyncOutcome::Opened { port }) => {
                        inner.wan_state = WanRuntimeState::Opened(port);
                        inner.direct_wan_error.clear();
                        true
                    }
                    Ok(WanFirewallSyncOutcome::NotApplicable) => {
                        inner.wan_state = WanRuntimeState::Untouched;
                        inner.direct_wan_error = WAN_NOT_APPLICABLE_REASON.to_owned();
                        false
                    }
                    Ok(WanFirewallSyncOutcome::Closed) => {
                        inner.wan_state = WanRuntimeState::Untouched;
                        inner.direct_wan_error.clear();
                        false
                    }
                    Err(err) => {
                        let msg = self.redact(&old, err.to_string());
                        log::warn(format_args!("WAN-файрвол при перезапуске: {msg}"));
                        inner.wan_state = WanRuntimeState::Error;
                        inner.direct_wan_error = msg;
                        false
                    }
                },
                None => false,
            };
            // B42: при перезапуске сначала MTProto, затем TProxy.
            self.sync_mtproto_locked(&mut inner, &old, allow_public, true)
                .await?;
            if let Err(e) = self.apply_runtime_locked_mode(&mut inner, &old, true) {
                return Err(ApiError::runtime(e));
            }
            if let Err(reason) = self
                .refresh_upstream_health_locked(&mut inner, &old, None, CoreFetchScope::ReadOnly)
                .await
            {
                log::warn(format_args!(
                    "обновление статуса выходов при перезапуске пропущено (устаревший снимок ядра): {reason}"
                ));
            }
            let status = self.status_from_locked(&old, &inner).await;
            drop(inner);
            self.publish_status("action.restart").await;
            return Ok(status);
        }

        if action == "check_upstreams" {
            if !old.enabled {
                inner.upstream_status = UpstreamHealthStatus::Ok;
                let status = self.status_from_locked(&old, &inner).await;
                return Ok(status);
            }
            drop(inner);
            let (tunnels, ifaces) = match self
                .fetch_core_egress_validated(&old, None, CoreFetchScope::ReadOnly)
                .await
            {
                Ok(validated) => (validated.tunnels, Some(validated.interfaces)),
                Err(CoreFetchError::Stale(reason)) => {
                    return Err(ApiError::new(
                        503,
                        "telegram.core_state_stale",
                        format!("состояние ядра устарело или противоречиво: {reason}"),
                    ));
                }
                Err(CoreFetchError::Unavailable(_)) => (Vec::new(), None),
            };
            let probed = self.probe_upstream_health_async(&old, tunnels, ifaces).await;
            let (status, changed) = {
                let mut inner = self.lock_inner().await;
                let changed = inner.upstream_status != probed;
                inner.upstream_status = probed;
                let current = (*self.store.get()).clone();
                let status = self.status_from_locked(&current, &inner).await;
                (status, changed)
            };
            if changed {
                self.publish_status("action.check_upstreams").await;
            }
            return Ok(status);
        }

        if action == "restart_web" {
            if !old.is_web_enabled() {
                return Err(ApiError::conflict(
                    "веб-прокси TProxy не включён (enabled=true и сценарий с веб-режимом)",
                ));
            }
            self.validate_for_client(&old)?;
            if let Err(e) = self.apply_runtime_locked_mode(&mut inner, &old, true) {
                return Err(ApiError::runtime(e));
            }
            let status = self.status_from_locked(&old, &inner).await;
            drop(inner);
            self.publish_status("action.restart_web").await;
            return Ok(status);
        }

        let next = match action {
            "start" => {
                let patch = ConfigPatch {
                    enabled: Some(true),
                    ..ConfigPatch::default()
                };
                let next = apply_config_patch(&old, patch, &self.port_policy, now)
                    .map_err(map_config_error)?;
                self.validate_for_client(&next)?;
                if !self.engines.available() {
                    refuse_absent_transport(&next)?;
                }
                next
            }
            "stop" => {
                let patch = ConfigPatch {
                    enabled: Some(false),
                    ..ConfigPatch::default()
                };
                apply_config_patch(&old, patch, &self.port_policy, now)
                    .map_err(map_config_error)?
            }
            "rotate_secret" => rotate_secret(&old, now, &mut OsEntropy).map_err(map_user_error)?,
            "revoke_legacy" => revoke_legacy_secret(&old),
            "create_user" => {
                let user_id = match req.user_id.as_deref().map(str::trim) {
                    Some(id) if !id.is_empty() => id.to_owned(),
                    _ => next_user_id(&old),
                };
                let remark = req.remark.as_deref().unwrap_or("");
                let mut entropy = OsEntropy;
                create_user(
                    &old,
                    user_id,
                    remark,
                    req.secret.as_deref(),
                    now,
                    &mut entropy,
                )
                .map_err(map_user_error)?
            }
            "update_user" => {
                let user_id = required_user_id(&req)?;
                let opts = UpdateUserOptions {
                    remark: req.remark.clone(),
                    enabled: req.enabled,
                    secret: req.secret.clone(),
                    regenerate_secret: req.regenerate_secret,
                };
                let mut entropy = OsEntropy;
                update_user(&old, &user_id, &opts, &mut entropy).map_err(map_user_error)?
            }
            "delete_user" => {
                let user_id = required_user_id(&req)?;
                delete_user(&old, &user_id).map_err(map_user_error)?
            }
            other => {
                return Err(ApiError::invalid_body(format!(
                    "неизвестное действие '{other}'"
                )));
            }
        };

        let require_runtime = matches!(action, "start" | "stop");
        let changed = self
            .commit_locked(&mut inner, &old, next, require_runtime)
            .await?;
        let current = (*self.store.get()).clone();
        let status = self.status_from_locked(&current, &inner).await;
        drop(inner);
        if changed {
            self.publish_config(&format!("action.{action}")).await;
        }
        self.publish_status(&format!("action.{action}")).await;
        Ok(status)
    }

    /// `POST /api/m/telegram/reset`: остановить TProxy и MTProto, снять WAN-файрвол,
    /// ротировать `tokenKey`, очистить производные файлы и записать значения по умолчанию (`B92`).
    pub async fn reset(&self) -> Result<ResetResponse, ApiError> {
        let mut inner = self.try_lock_inner()?;
        let old = (*self.store.get()).clone();
        let secret = random_secret().map_err(ApiError::internal)?;
        let new_token_key = Zeroizing::new(random_bytes::<32>().map_err(ApiError::internal)?);
        let old_token_key = std::mem::replace(&mut inner.token_key, new_token_key);
        let next = default_reset_config(Some(secret));
        let commit_res = self.commit_locked(&mut inner, &old, next, true).await;
        let changed = match commit_res {
            Ok(changed) => changed,
            Err(err) => {
                inner.token_key = old_token_key;
                return Err(err);
            }
        };
        drop(old_token_key);
        let mut warnings = Vec::new();
        if let Err(e) = remove_all_managed_files(&self.run_dir) {
            warnings.push(format!("очистка AWGM_RUN_DIR: {e}"));
        }
        if !inner.direct_wan_error.is_empty() {
            warnings.push(inner.direct_wan_error.clone());
        }
        drop(inner);
        if changed {
            self.publish_config("reset").await;
        }
        self.publish_status("reset").await;
        Ok(ResetResponse {
            server: MODULE_NAME,
            reset: true,
            warnings,
        })
    }

    /// `GET /api/m/telegram/egress`: живой каталог исходящих каналов из `core.sock` (`B37`).
    pub async fn list_egress(&self) -> Result<Vec<EgressOption>, ApiError> {
        let cfg = self.store.get();
        let validated = self
            .fetch_core_egress_validated(&cfg, None, CoreFetchScope::ReadOnly)
            .await
            .map_err(|e| match e {
                CoreFetchError::Unavailable(msg) => ApiError::new(503, "unavailable", msg),
                CoreFetchError::Stale(reason) => ApiError::new(
                    503,
                    "telegram.core_state_stale",
                    format!("состояние ядра устарело или противоречиво: {reason}"),
                ),
            })?;
        let mut current: Vec<&str> = Vec::new();
        let dev = cfg.upstream_device.trim();
        if !dev.is_empty() {
            current.push(dev);
        } else {
            current.push("direct");
        }
        Ok(list_egress_options(&validated.tunnel_snapshots, &current, 1))
    }

    /// `POST /api/m/telegram/wizard/preflight`: read-only проверка параметров и портов `/proc` (`B96`).
    pub async fn wizard_preflight(
        &self,
        req: &WizardDesiredRequest,
    ) -> Result<WizardPreflightReport, ApiError> {
        let cfg = (*self.store.get()).clone();
        let tunnels = match self
            .fetch_core_egress_validated(&cfg, None, CoreFetchScope::ReadOnly)
            .await
        {
            Ok(validated) => validated.tunnel_snapshots,
            Err(CoreFetchError::Stale(reason)) => {
                return Err(ApiError::new(
                    503,
                    "telegram.core_state_stale",
                    format!("состояние ядра устарело или противоречиво: {reason}"),
                ));
            }
            Err(CoreFetchError::Unavailable(_)) => Vec::new(),
        };
        let mut ctx = WizardPreflightContext::new(&cfg, std::process::id(), &self.port_policy);
        ctx.tunnels = &tunnels;
        let probe = ProcfsPortProbe::system_default();
        Ok(evaluate_wizard_preflight(req, &ctx, &probe))
    }

    /// `POST /api/m/telegram/wizard/verify`: read-only проверка рантайма, WAN-файрвола,
    /// политики адресов, TLS-сертификата через `awgm-fetch request` (`Q13`) и активная
    /// B36-диагностика исходящих каналов (`B36`, `B104`, `B105`).
    pub async fn wizard_verify(&self) -> WizardVerifyResponse {
        let cfg_initial = (*self.store.get()).clone();
        let mut stale_core_error: Option<String> = None;
        let probed_health = if cfg_initial.enabled {
            match self
                .fetch_core_egress_validated(&cfg_initial, None, CoreFetchScope::ReadOnly)
                .await
            {
                Ok(validated) => Some(
                    self.probe_upstream_health_async(
                        &cfg_initial,
                        validated.tunnels,
                        Some(validated.interfaces),
                    )
                    .await,
                ),
                Err(CoreFetchError::Stale(reason)) => {
                    stale_core_error = Some(reason.to_string());
                    None
                }
                Err(CoreFetchError::Unavailable(_)) => {
                    Some(self.probe_upstream_health_async(&cfg_initial, Vec::new(), None).await)
                }
            }
        } else {
            None
        };

        let mut status_changed = false;
        let obs = {
            let mut obs_guard = self
                .observed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(health) = probed_health
                && obs_guard.upstream_status != health
            {
                obs_guard.upstream_status = health;
                status_changed = true;
            }
            obs_guard.clone()
        };
        if status_changed
            && let Ok(mut inner) = self.inner.try_lock()
            && let Some(health) = probed_health
        {
            inner.upstream_status = health;
        }

        let cfg = (*self.store.get()).clone();
        let snapshot = self.runtime_snapshot_from_observed(&cfg, &obs).await;
        let mut checks = Vec::new();

        if cfg.is_direct_enabled() {
            checks.push(VerificationCheck {
                id: "direct_mtproto_listener".to_owned(),
                status: if snapshot.direct_online {
                    VerificationStatus::Ok
                } else {
                    VerificationStatus::Blocked
                },
                message: if snapshot.direct_online {
                    "прямой слушатель MTProto активен".to_owned()
                } else {
                    "прямой слушатель MTProto не запущен".to_owned()
                },
            });
            let wan = Arc::clone(&self.wan_firewall);
            let direct_port = cfg.effective_direct_port();
            let wan_state = tokio::task::spawn_blocking(move || wan.inspect(direct_port))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(DirectWanFirewallState::Unknown);
            checks.push(evaluate_wan_firewall_verify_check(
                &cfg.direct_host,
                direct_port,
                wan_state,
                &obs.direct_wan_error,
            ));
            checks.extend(evaluate_direct_host_verify_checks(&cfg.direct_host, &[], None));
        }

        if cfg.is_web_enabled() {
            checks.push(VerificationCheck {
                id: "raw_mtproto_listener".to_owned(),
                status: if snapshot.raw_online {
                    VerificationStatus::Ok
                } else {
                    VerificationStatus::Blocked
                },
                message: if snapshot.raw_online {
                    "локальный сырой MTProto-бэкенд активен".to_owned()
                } else {
                    "локальный сырой MTProto-бэкенд не запущен".to_owned()
                },
            });
            checks.push(VerificationCheck {
                id: "web_tproxy_listener".to_owned(),
                status: if snapshot.web_proxy_online {
                    VerificationStatus::Ok
                } else {
                    VerificationStatus::Blocked
                },
                message: if snapshot.web_proxy_online {
                    "веб-прокси TProxy слушает локальный порт".to_owned()
                } else {
                    "веб-прокси TProxy не запущен".to_owned()
                },
            });
            checks.push(VerificationCheck {
                id: "core_ingress_publications".to_owned(),
                status: VerificationStatus::NotApplicable,
                message: "реестр публикаций ядра (§9) отсутствует в текущей версии ядра; внешняя публикация KeenDNS недоступна".to_owned(),
            });
            checks.extend(self.verify_web_tls_certs(&cfg).await);
        }

        let upstream_check = if let Some(stale) = stale_core_error {
            VerificationCheck {
                id: "upstream_health".to_owned(),
                status: VerificationStatus::Warning,
                message: format!("состояние ядра устарело или противоречиво: {stale}"),
            }
        } else {
            match snapshot.upstream_status {
                UpstreamHealthStatus::Ok => VerificationCheck {
                    id: "upstream_health".to_owned(),
                    status: VerificationStatus::Ok,
                    message: "исходящие каналы и Telegram DC доступны".to_owned(),
                },
                UpstreamHealthStatus::Degraded => VerificationCheck {
                    id: "upstream_health".to_owned(),
                    status: VerificationStatus::Warning,
                    message: "часть исходящих каналов или Telegram DC недоступна".to_owned(),
                },
                UpstreamHealthStatus::InterfaceDown => VerificationCheck {
                    id: "upstream_health".to_owned(),
                    status: VerificationStatus::Blocked,
                    message: "ни один исходящий интерфейс или SOCKS5-прокси не доступен".to_owned(),
                },
            }
        };
        checks.push(upstream_check);

        let overall_status = overall_verification_status(&checks);
        let response = WizardVerifyResponse {
            overall_status,
            checks,
        };
        if status_changed {
            self.publish_status("wizard.verify").await;
        }
        response
    }

    /// Q13 (`MODULES.md §8`): проверяет TLS-сертификат настроенных веб-доменов через
    /// `awgm-fetch request` строго по одному процессу за раз из задачи рантайма.
    async fn verify_web_tls_certs(&self, cfg: &TelegramConfig) -> Vec<VerificationCheck> {
        let mut hosts = BTreeSet::new();
        if cfg.endpoints.is_empty() {
            for h in crate::address::split_public_hostnames(&cfg.public_hostname) {
                let lower = h.trim().to_ascii_lowercase();
                if crate::address::validate_tproxy_hostname(&lower).is_ok() {
                    hosts.insert(lower);
                }
            }
        } else {
            for ep in cfg.linkable_endpoints() {
                if ep.external_backend {
                    continue;
                }
                for h in crate::address::split_public_hostnames(&ep.hostname) {
                    let lower = h.trim().to_ascii_lowercase();
                    if crate::address::validate_tproxy_hostname(&lower).is_ok() {
                        hosts.insert(lower);
                    }
                }
            }
        }
        if hosts.is_empty() {
            return vec![VerificationCheck {
                id: "tls_cert_status".to_owned(),
                status: VerificationStatus::NotApplicable,
                message: "публичные веб-домены не настроены: проверка TLS-сертификата пропущена"
                    .to_owned(),
            }];
        }
        let Some(fetch_bin) = &self.fetch_bin else {
            return vec![VerificationCheck {
                id: "tls_cert_status".to_owned(),
                status: VerificationStatus::NotApplicable,
                message: "переменная AWGM_FETCH не задана: проверка TLS-сертификата через awgm-fetch недоступна".to_owned(),
            }];
        };

        // MODULES.md §8: модуль запускает awgm-fetch не больше одного процесса одновременно,
        // включая параллельные запросы POST /wizard/verify.
        let _fetch_guard = self.fetch_gate.lock().await;
        let mut checks = Vec::with_capacity(hosts.len());
        for host in hosts {
            let check = probe_tls_cert_via_fetch(fetch_bin, &host).await;
            checks.push(check);
        }
        checks
    }

    /// `POST /api/m/telegram/reveal`: явная выдача ссылок строго одного пользователя.
    pub fn reveal(&self, user_id: Option<&str>) -> Result<RevealResponse, ApiError> {
        let cfg = self.store.get();
        let now = now_unix();
        let mut limiter = self
            .reveal_limiter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        limiter.retain(|_, last| now < last.saturating_add(5));
        if limiter.len() >= 1024 {
            limiter.clear();
        }
        let provider = BridgeProvider;
        let result = reveal_user_links(
            ExplicitRevealGrant::for_explicit_reveal_request(),
            &cfg,
            user_id,
            &provider,
            |uid, revision| {
                let key = format!("{uid}\0{revision}");
                match limiter.get(&key).copied() {
                    Some(last) if now < last.saturating_add(5) => false,
                    _ => {
                        limiter.insert(key, now);
                        true
                    }
                }
            },
        );
        drop(limiter);
        result.map_err(|e| match e {
            RevealError::UserNotFound => ApiError::not_found("пользователь не найден"),
            RevealError::RateLimited => ApiError::new(
                429,
                "telegram.rate_limited",
                "повторная выдача секрета возможна не чаще одного раза в 5 секунд",
            ),
        })
    }

    /// `GET /api/m/telegram/limits`: реальные лимиты из проверенных конфигов TProxy.
    pub fn limits(&self) -> Result<LimitsResponse, ApiError> {
        let cfg = self.store.get();
        let web_enabled = cfg.is_web_enabled();
        let artifacts = self
            .desired_artifacts(&cfg)
            .map_err(ApiError::internal)?;
        let mut endpoints = Vec::new();
        for ep in &artifacts.endpoints {
            let validated = validate_tproxy_config_json(&ep.config_json, None)
                .map_err(|e| ApiError::internal(self.redact(&cfg, e.to_string())))?;
            let profiles = validate_tproxy_profiles_json(&ep.profiles_json, &validated.limits)
                .map_err(|e| ApiError::internal(self.redact(&cfg, e.to_string())))?;
            endpoints.push(EndpointLimitInfo {
                endpoint_id: ep.endpoint_id.clone(),
                config_file: ep.config_file_name.clone(),
                profiles_file: ep.profiles_file_name.clone(),
                public_hostname: validated.public_hostname.clone(),
                listen: validated.listen.clone(),
                admin_listen: validated.admin_listen.clone(),
                limits: validated.limits.clone(),
                timeouts: validated.timeouts.clone(),
                profiles: profiles
                    .into_iter()
                    .map(|p| ProfileLimitInfo {
                        name: p.name,
                        backend: p.backend,
                        carrier_mode: p.carrier_mode,
                        secret_len_bytes: p.secret_len_bytes,
                        limits: p.limits,
                    })
                    .collect(),
            });
        }
        Ok(LimitsResponse {
            total_ram_mb: self.total_ram_mb,
            low_ram: self.total_ram_mb > 0 && self.total_ram_mb <= LOW_RAM_THRESHOLD_MB,
            web_enabled,
            endpoints,
        })
    }

    /// `GET /api/m/telegram/state`.
    pub async fn state(&self) -> StateResponse {
        self.state_response().await
    }
}

/// Проверяет TLS-сертификат одного HTTPS-домена через `awgm-fetch request` (`Q13`, `MODULES.md §8`).
async fn probe_tls_cert_via_fetch(fetch_bin: &Path, host: &str) -> VerificationCheck {
    let id = format!("tls_cert:{host}");
    let req = FetchHttpRequest {
        method: "HEAD".to_owned(),
        url: format!("https://{host}/"),
        headers: BTreeMap::new(),
        body: String::new(),
        max: Some(64 * 1024),
        timeout_sec: Some(10),
        redirects: Some(0),
        interface: None,
        dns: None,
    };
    let Ok(mut payload) = serde_json::to_vec(&req) else {
        return VerificationCheck {
            id,
            status: VerificationStatus::Warning,
            message: format!("не удалось сформировать запрос awgm-fetch для {host}"),
        };
    };
    payload.push(b'\n');

    let mut cmd = TokioCommand::new(fetch_bin);
    cmd.arg("request")
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return VerificationCheck {
            id,
            status: VerificationStatus::Warning,
            message: format!("не удалось запустить awgm-fetch для проверки сертификата {host}"),
        };
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&payload).await;
        let _ = stdin.shutdown().await;
    }

    match tokio::time::timeout(Duration::from_secs(15), child.wait()).await {
        Ok(Ok(status)) => match status.code().map(|c| c as u8) {
            Some(fetch_exit::OK) => VerificationCheck {
                id,
                status: VerificationStatus::Ok,
                message: format!("TLS-сертификат для {host} действителен (проверено через awgm-fetch)"),
            },
            Some(fetch_exit::TLS) => VerificationCheck {
                id,
                status: VerificationStatus::Blocked,
                message: format!(
                    "TLS-сертификат для {host} не прошёл проверку (ошибка сертификата или системных часов)"
                ),
            },
            Some(fetch_exit::DOWNLOAD) => VerificationCheck {
                id,
                status: VerificationStatus::Warning,
                message: format!("HTTPS-узел {host} недоступен при проверке сертификата"),
            },
            Some(code) => VerificationCheck {
                id,
                status: VerificationStatus::Warning,
                message: format!("проверка TLS-сертификата для {host} завершилась кодом {code}"),
            },
            None => VerificationCheck {
                id,
                status: VerificationStatus::Warning,
                message: format!("процесс awgm-fetch для {host} завершён сигналом"),
            },
        },
        Ok(Err(_)) => VerificationCheck {
            id,
            status: VerificationStatus::Warning,
            message: format!("ошибка ожидания awgm-fetch для {host}"),
        },
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            VerificationCheck {
                id,
                status: VerificationStatus::Warning,
                message: format!("истёк таймаут проверки TLS-сертификата для {host}"),
            }
        }
    }
}

/// Явный отказ «Запустить»/«Перезапустить», пока требуемый MTProto-транспорт
/// отсутствует: успешный ответ не подменяет работу несуществующего движка.
fn refuse_absent_transport(cfg: &TelegramConfig) -> Result<(), ApiError> {
    if !cfg.enabled {
        return Ok(());
    }
    let absent = if cfg.is_direct_enabled() {
        Some("direct_mtproto")
    } else if cfg.is_raw_enabled() {
        Some("raw_mtproto")
    } else {
        None
    };
    match absent {
        Some(transport) => Err(ApiError::new(
            503,
            "telegram.transport_unavailable",
            format!("транспорт {transport} недоступен без исполнителя"),
        )
        .with_details(serde_json::json!({ "transport": transport }))),
        None => Ok(()),
    }
}

fn required_user_id(req: &ActionRequest) -> Result<String, ApiError> {
    match req.user_id.as_deref().map(str::trim) {
        Some(id) if !id.is_empty() => Ok(id.to_owned()),
        _ => Err(ApiError::invalid_body("поле user_id обязательно для этого действия")),
    }
}

fn next_user_id(cfg: &TelegramConfig) -> String {
    for n in 1u64.. {
        let candidate = format!("user-{n}");
        if !cfg.users.iter().any(|u| u.id == candidate) {
            return candidate;
        }
    }
    unreachable!("счётчик пользователей конечен на практике")
}

/// Провайдер маркера моста `?bridge=` и ревизии секрета (без раскрытия секрета).
struct BridgeProvider;

impl BridgeCapabilityProvider for BridgeProvider {
    fn derive_bridge_capability(
        &self,
        host: &str,
        base_path: &str,
        secret: &MtProtoSecret,
    ) -> String {
        let mut key = [0u8; 16];
        let hex = secret.expose_hex().as_bytes();
        for (idx, slot) in key.iter_mut().enumerate() {
            let pair = std::str::from_utf8(&hex[idx * 2..idx * 2 + 2]).unwrap_or("00");
            *slot = u8::from_str_radix(pair, 16).unwrap_or(0);
        }
        let host = host.trim().to_ascii_lowercase();
        let mut mac = <SimpleHmac<Sha256> as KeyInit>::new_from_slice(&key)
            .expect("HMAC принимает ключ любой длины");
        if base_path.is_empty() {
            mac.update(b"tdesktop-web-proxy-bridge-v1\n");
            mac.update(host.as_bytes());
        } else {
            mac.update(b"tdesktop-web-proxy-bridge-v2\n");
            mac.update(host.as_bytes());
            mac.update(b"\n");
            mac.update(base_path.as_bytes());
        }
        URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
    }

    fn secret_revision(&self, secret: &MtProtoSecret) -> String {
        let digest = Sha256::digest(secret.expose_hex().as_bytes());
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}


/// Возвращает целевой публичный WAN-порт, только если пользователь явно включил
/// прямой режим с явным внешним `direct_host` (`B38`, `B44`: не пустой, не loopback и не wildcard).
fn desired_public_wan_port(cfg: &TelegramConfig) -> Option<u16> {
    if cfg.opens_direct_wan() && is_explicit_external_direct_host(&cfg.direct_host) {
        Some(cfg.effective_direct_port())
    } else {
        None
    }
}

fn convert_core_iface(iface: IfaceOut) -> CoreInterfaceSnapshot {
    CoreInterfaceSnapshot {
        id: iface.id,
        kind: iface.r#type,
        description: iface.description,
        state: iface.state,
        link_up: iface.link_up,
        conf: iface.conf,
        address: iface.address,
        kernel: iface.kernel,
    }
}

fn convert_core_tunnel_view(t: CoreTunnel, ifaces: &[CoreInterfaceSnapshot]) -> CoreTunnelView {
    let stale = t.stale;
    let error_reason = t.reason.clone();
    let status = match t.state {
        TunnelState::Running => "running",
        TunnelState::Starting => "starting",
        TunnelState::Stopped => "stopped",
        TunnelState::External => "external",
        TunnelState::Error => "error",
    };
    let kind = match t.backend {
        CoreTunnelBackend::Kernel => "kernel",
        CoreTunnelBackend::NativeWg => "nativewg",
    };
    let (iface, kernel_iface) = match t.link {
        Some(link) => (link.ndms, Some(link.kernel)),
        None => (String::new(), None),
    };
    let kernel_link_up = kernel_iface.as_deref().and_then(|k| {
        ifaces
            .iter()
            .find(|i| i.kernel.as_deref() == Some(k) || i.id == iface)
            .map(|i| i.is_usable_egress())
    });
    CoreTunnelView {
        tunnel: TunnelSnapshot {
            id: t.id.to_string(),
            name: t.name,
            kind: kind.to_owned(),
            iface,
            kernel_iface,
            is_server: false,
            available: matches!(t.state, TunnelState::Running),
            status: status.to_owned(),
            kernel_link_up,
        },
        stale,
        error_reason,
    }
}

fn check_device_in_core(
    dev: &str,
    tunnels: &[CoreTunnelView],
    ifaces: &[CoreInterfaceSnapshot],
) -> Result<(), String> {
    let trimmed = dev.trim();
    if trimmed.is_empty() || trimmed == "direct" {
        return Ok(());
    }
    if let Some(view) = tunnels.iter().find(|v| {
        let t = &v.tunnel;
        t.id == trimmed || t.iface == trimmed || t.kernel_iface.as_deref() == Some(trimmed)
    }) {
        if view.stale {
            return Err(format!("туннель '{trimmed}' помечен ядром как устаревший"));
        }
        if view.tunnel.available && view.tunnel.kernel_link_up != Some(false) {
            return Ok(());
        }
        return Err(format!(
            "туннель '{trimmed}' недоступен (статус: {})",
            view.tunnel.status
        ));
    }
    if let Some(i) = ifaces
        .iter()
        .find(|i| i.id == trimmed || i.kernel.as_deref() == Some(trimmed))
    {
        if i.is_usable_egress() {
            return Ok(());
        }
        return Err(format!("интерфейс '{trimmed}' остановлен или без IP-адреса"));
    }
    Err(format!("интерфейс '{trimmed}' не найден в карте ядра"))
}

fn passive_unavailable_upstream_health(cfg: &TelegramConfig) -> UpstreamHealthStatus {
    let enabled = cfg.enabled_upstreams();
    if enabled.is_empty() {
        return UpstreamHealthStatus::Ok;
    }
    let has_named_or_socks = enabled.iter().any(|u| {
        u.kind == UpstreamKind::Socks5
            || (u.kind == UpstreamKind::Direct && !u.device.trim().is_empty())
    });
    if has_named_or_socks {
        UpstreamHealthStatus::Degraded
    } else {
        UpstreamHealthStatus::Ok
    }
}

fn resolve_device_for_probe(
    dev: &str,
    tunnels: &[CoreTunnelView],
    ifaces: Option<&[CoreInterfaceSnapshot]>,
) -> Result<(String, bool), ()> {
    let trimmed = dev.trim();
    if trimmed.is_empty() || trimmed == "direct" {
        return Ok((String::new(), false));
    }
    if let Some(view) = tunnels.iter().find(|v| {
        let t = &v.tunnel;
        t.id == trimmed || t.iface == trimmed || t.kernel_iface.as_deref() == Some(trimmed)
    }) {
        let iface_up = view.tunnel.kernel_link_up.unwrap_or(view.tunnel.available);
        if !view.tunnel.available || !iface_up {
            return Err(());
        }
        let kernel = view
            .tunnel
            .kernel_iface
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(trimmed)
            .to_owned();
        return Ok((kernel, view.has_error_state()));
    }
    if let Some(iface_list) = ifaces {
        if let Some(iface) = iface_list
            .iter()
            .find(|i| i.id == trimmed || i.kernel.as_deref() == Some(trimmed))
        {
            if !iface.is_usable_egress() {
                return Err(());
            }
            let kernel = iface
                .kernel
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(iface.id.as_str())
                .to_owned();
            return Ok((kernel, false));
        }
        if !tunnels.is_empty() || !iface_list.is_empty() {
            return Err(());
        }
    }
    Ok((trimmed.to_owned(), false))
}

fn probe_single_upstream_b36<P: HealthProbes>(
    up: &UpstreamSpec,
    tunnels: &[CoreTunnelView],
    ifaces: Option<&[CoreInterfaceSnapshot]>,
    probes: &mut P,
) -> UpstreamProbeOutcome {
    match up.kind {
        UpstreamKind::Socks5 => {
            if parse_literal_endpoint(&up.address).is_none() {
                return UpstreamProbeOutcome {
                    interface_up: false,
                    dc_reachable: false,
                };
            }
            let Ok((bound_dev, core_err)) = resolve_device_for_probe(&up.device, tunnels, ifaces)
            else {
                return UpstreamProbeOutcome {
                    interface_up: false,
                    dc_reachable: false,
                };
            };
            if !bound_dev.is_empty()
                && ifaces.is_none()
                && tunnels.is_empty()
                && !probes.interface_up(&bound_dev)
            {
                return UpstreamProbeOutcome {
                    interface_up: false,
                    dc_reachable: false,
                };
            }
            let mut bound_spec = up.clone();
            bound_spec.device = bound_dev;
            if !probes.socks_endpoint_up(&bound_spec) {
                return UpstreamProbeOutcome {
                    interface_up: false,
                    dc_reachable: false,
                };
            }
            let dc_reachable = !core_err && probes.dc_reachable(&bound_spec);
            UpstreamProbeOutcome {
                interface_up: true,
                dc_reachable,
            }
        }
        UpstreamKind::Direct => {
            let dev = up.device.trim();
            if dev.is_empty() || dev == "direct" {
                if let Some(iface_list) = ifaces
                    && !iface_list.iter().any(|i| i.is_usable_egress())
                {
                    return UpstreamProbeOutcome {
                        interface_up: false,
                        dc_reachable: false,
                    };
                }
                let dc_reachable = probes.dc_reachable(up);
                return UpstreamProbeOutcome {
                    interface_up: true,
                    dc_reachable,
                };
            }
            let Ok((bound_dev, core_err)) = resolve_device_for_probe(dev, tunnels, ifaces) else {
                return UpstreamProbeOutcome {
                    interface_up: false,
                    dc_reachable: false,
                };
            };
            if ifaces.is_none() && tunnels.is_empty() && !probes.interface_up(&bound_dev) {
                return UpstreamProbeOutcome {
                    interface_up: false,
                    dc_reachable: false,
                };
            }
            let mut bound_spec = up.clone();
            bound_spec.device = bound_dev;
            let dc_reachable = !core_err && probes.dc_reachable(&bound_spec);
            UpstreamProbeOutcome {
                interface_up: true,
                dc_reachable,
            }
        }
    }
}

/// Пассивная оценка здоровья исходящих каналов по свежим данным ядра (без сетевой TCP-пробы).
///
/// Для непроверенных `socks5` не выдаёт `ok` (ставит `dc_reachable = false` до активной
/// B36-пробы через `POST /wizard/verify` или `POST /action {"action":"check_upstreams"}`),
/// а пустой список интерфейсов ядра для `direct` без устройства трактует как `interface_down`.
fn compute_upstream_health(
    cfg: &TelegramConfig,
    tunnels: &[CoreTunnelView],
    ifaces: &[CoreInterfaceSnapshot],
) -> UpstreamHealthStatus {
    let enabled = cfg.enabled_upstreams();
    if enabled.is_empty() {
        return UpstreamHealthStatus::Ok;
    }
    let mut outcomes = Vec::with_capacity(enabled.len());
    for up in &enabled {
        match up.kind {
            UpstreamKind::Direct => {
                let dev = up.device.trim();
                if dev.is_empty() || dev == "direct" {
                    let any_up = ifaces.iter().any(|i| i.is_usable_egress());
                    outcomes.push(UpstreamProbeOutcome {
                        interface_up: any_up,
                        dc_reachable: any_up,
                    });
                } else if let Some(view) = tunnels.iter().find(|v| {
                    let t = &v.tunnel;
                    t.id == dev || t.iface == dev || t.kernel_iface.as_deref() == Some(dev)
                }) {
                    let iface_up = view.tunnel.kernel_link_up.unwrap_or(view.tunnel.available);
                    let dc_ok = view.tunnel.available && iface_up && !view.has_error_state();
                    outcomes.push(UpstreamProbeOutcome {
                        interface_up: iface_up,
                        dc_reachable: dc_ok,
                    });
                } else if let Some(i) = ifaces
                    .iter()
                    .find(|i| i.id == dev || i.kernel.as_deref() == Some(dev))
                {
                    let up_ok = i.is_usable_egress();
                    outcomes.push(UpstreamProbeOutcome {
                        interface_up: up_ok,
                        dc_reachable: up_ok,
                    });
                } else {
                    outcomes.push(UpstreamProbeOutcome {
                        interface_up: false,
                        dc_reachable: false,
                    });
                }
            }
            UpstreamKind::Socks5 => {
                let valid_addr = parse_literal_endpoint(&up.address).is_some();
                let dev_ok =
                    resolve_device_for_probe(&up.device, tunnels, Some(ifaces)).is_ok();
                if !valid_addr || !dev_ok {
                    outcomes.push(UpstreamProbeOutcome {
                        interface_up: false,
                        dc_reachable: false,
                    });
                } else {
                    // Без активной TCP+SOCKS5 пробы B36 не объявляем DC доступным (`ok`).
                    outcomes.push(UpstreamProbeOutcome {
                        interface_up: true,
                        dc_reachable: false,
                    });
                }
            }
        }
    }
    classify_upstream_health(&outcomes)
}

fn remove_mtproto_runtime_files(dir: &Path) {
    for name in [MTPROTO_CONFIG_FILE, MTPROTO_STATS_SOCK] {
        let _ = fs::remove_file(dir.join(name));
    }
}

/// Декодирует сохранённый `tokenKey` из `AWGM_DATA_FILE`; ошибка означает повреждённые данные (код 78).
fn decode_token_key(raw: &str) -> Result<[u8; 32], String> {
    let bytes = URL_SAFE_NO_PAD
        .decode(raw.trim())
        .map_err(|_| "некорректный tokenKey в AWGM_DATA_FILE".to_owned())?;
    let key: [u8; 32] = bytes
        .try_into()
        .map_err(|_| "некорректная длина tokenKey в AWGM_DATA_FILE".to_owned())?;
    if key == [0u8; 32] {
        return Err("нулевой tokenKey в AWGM_DATA_FILE".to_owned());
    }
    Ok(key)
}

fn ensure_private_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| format!("{}: {e}", path.display()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn is_managed_file_name(name: &str) -> bool {
    name == "token.key"
        || name == "config.json"
        || name == "profiles.json"
        || (name.starts_with("config_") && name.ends_with(".json"))
        || (name.starts_with("profiles_") && name.ends_with(".json"))
}

fn list_managed_files(dir: &Path) -> Result<BTreeSet<String>, String> {
    let mut out = BTreeSet::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if is_managed_file_name(name) {
            out.insert(name.to_owned());
        }
    }
    Ok(out)
}

fn remove_all_managed_files(dir: &Path) -> Result<(), String> {
    for name in list_managed_files(dir)? {
        let path = dir.join(&name);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    for extra in ["token.key", MTPROTO_CONFIG_FILE, MTPROTO_STATS_SOCK] {
        let path = dir.join(extra);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Ok(())
}

fn file_matches(path: &Path, bytes: &[u8]) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_file() || meta.permissions().mode() & 0o777 != 0o600 {
        return false;
    }
    fs::read(path).is_ok_and(|current| current == bytes)
}

fn write_atomic_0600(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let parent = path.parent().unwrap_or(Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("недопустимое имя файла {}", path.display()))?;
    let tmp = parent.join(format!(".{file_name}.tmp-{}", std::process::id()));
    match fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", tmp.display())),
    }
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(|e| format!("{}: {e}", path.display()))
}

// --- Фоновый поток TProxy: владеет RelayService и ждёт готовность через poll(2) ---

#[derive(Debug, Clone)]
struct WorkerReply {
    result: Result<(), String>,
    listeners: Vec<ListenerInfo>,
    generation: u64,
}

enum WorkerCmd {
    Apply {
        files: Vec<LoadedTproxyFiles>,
        reply: SyncSender<WorkerReply>,
        restart: bool,
    },
    Stop,
}

struct WakePipe {
    read: RawFd,
    write: RawFd,
}

impl WakePipe {
    fn new() -> Result<Self, String> {
        let mut fds: [RawFd; 2] = [0; 2];
        // SAFETY: pipe(2) пишет два валидных дескриптора в массив из двух элементов.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(format!("pipe: {}", std::io::Error::last_os_error()));
        }
        let pipe = Self {
            read: fds[0],
            write: fds[1],
        };
        pipe.set_flags(pipe.read)?;
        pipe.set_flags(pipe.write)?;
        Ok(pipe)
    }

    fn set_flags(&self, fd: RawFd) -> Result<(), String> {
        // SAFETY: fcntl вызывается для принадлежащего WakePipe дескриптора.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 {
            return Err(format!("fcntl F_GETFL: {}", std::io::Error::last_os_error()));
        }
        // SAFETY: устанавливаем O_NONBLOCK на том же валидном дескрипторе.
        if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(format!("fcntl F_SETFL: {}", std::io::Error::last_os_error()));
        }
        // SAFETY: FD_CLOEXEC не даёт унаследовать служебный дескриптор исполнителю.
        let _ = unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        Ok(())
    }

    fn notify(&self) {
        let byte = 1u8;
        // SAFETY: write в неблокирующий pipe собственного дескриптора; ошибки не важны.
        let _ = unsafe {
            libc::write(
                self.write,
                (&byte as *const u8).cast::<libc::c_void>(),
                1,
            )
        };
    }
}

impl Drop for WakePipe {
    fn drop(&mut self) {
        // SAFETY: дескрипторы принадлежат WakePipe и закрываются один раз.
        unsafe {
            libc::close(self.read);
            libc::close(self.write);
        }
    }
}

fn drain_fd(fd: RawFd) {
    let mut buf = [0u8; 64];
    loop {
        // SAFETY: читаем в собственный буфер из неблокирующего pipe.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast::<libc::c_void>(), buf.len()) };
        if n <= 0 {
            break;
        }
    }
}

struct RelayWorker {
    tx: Option<Sender<WorkerCmd>>,
    join: Option<JoinHandle<()>>,
    wake: WakePipe,
}

impl RelayWorker {
    fn new(active_managers: Arc<StdMutex<Vec<Arc<Manager>>>>) -> Result<Self, String> {
        let wake = WakePipe::new()?;
        let (tx, rx) = mpsc::channel();
        let wake_read = wake.read;
        let join = thread::Builder::new()
            .name("telegram-tproxy".to_owned())
            .spawn(move || relay_worker_main(rx, wake_read, active_managers))
            .map_err(|e| format!("поток TProxy: {e}"))?;
        Ok(Self {
            tx: Some(tx),
            join: Some(join),
            wake,
        })
    }

    fn apply(&self, files: Vec<LoadedTproxyFiles>) -> Result<WorkerReply, String> {
        self.send_apply(files, false)
    }

    /// Явный перезапуск веб-слушателя: сначала закрыть текущие сокеты/сессии, затем
    /// применить те же проверенные файлы заново (поколение рантайма растёт).
    fn restart(&self, files: Vec<LoadedTproxyFiles>) -> Result<WorkerReply, String> {
        self.send_apply(files, true)
    }

    fn send_apply(&self, files: Vec<LoadedTproxyFiles>, restart: bool) -> Result<WorkerReply, String> {
        let Some(tx) = &self.tx else {
            return Err("поток TProxy остановлен".to_owned());
        };
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        tx.send(WorkerCmd::Apply {
            files,
            reply: reply_tx,
            restart,
        })
        .map_err(|_| "поток TProxy недоступен".to_owned())?;
        self.wake.notify();
        reply_rx
            .recv()
            .map_err(|_| "поток TProxy завершился без ответа".to_owned())
    }

    fn shutdown(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(WorkerCmd::Stop);
            self.wake.notify();
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for RelayWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn relay_worker_main(
    rx: Receiver<WorkerCmd>,
    wake_read: RawFd,
    active_managers: Arc<StdMutex<Vec<Arc<Manager>>>>,
) {
    let mut service = RelayService::new();
    let mut listeners: Vec<(RawFd, String, TproxyListenerRole)> = Vec::new();
    let publish_managers = |svc: &RelayService| {
        *active_managers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = svc.active_managers();
    };
    'outer: loop {
        loop {
            match rx.try_recv() {
                Ok(WorkerCmd::Apply {
                    files,
                    reply,
                    restart,
                }) => {
                    let result = if restart {
                        service.stop();
                        service.apply(&files).map_err(|e| e.to_string())
                    } else {
                        service.apply(&files).map_err(|e| e.to_string())
                    };
                    publish_managers(&service);
                    let infos = listener_infos(&service);
                    let generation = service.runtime_generation();
                    let _ = reply.send(WorkerReply {
                        result,
                        listeners: infos,
                        generation,
                    });
                    listeners = listener_fds(&service);
                }
                Ok(WorkerCmd::Stop) => break 'outer,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => break 'outer,
            }
        }

        let mut pfds = Vec::with_capacity(1 + listeners.len());
        pfds.push(libc::pollfd {
            fd: wake_read,
            events: libc::POLLIN,
            revents: 0,
        });
        for (fd, _, _) in &listeners {
            pfds.push(libc::pollfd {
                fd: *fd,
                events: libc::POLLIN,
                revents: 0,
            });
        }
        // SAFETY: poll(2) получает валидный массив pollfd; таймаут -1 — ожидание события без опроса.
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, -1) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            log::error(format_args!("poll слушателей TProxy: {err}"));
            break;
        }
        if pfds[0].revents & libc::POLLIN != 0 {
            drain_fd(wake_read);
        }
        for (idx, (_, id, role)) in listeners.iter().enumerate() {
            let revents = pfds[idx + 1].revents;
            if revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP) == 0 {
                continue;
            }
            while let Ok(true) = service.dispatch(id, *role) {}
        }
    }
    service.stop();
    publish_managers(&service);
}

fn listener_infos(service: &RelayService) -> Vec<ListenerInfo> {
    let mut out: Vec<ListenerInfo> = service
        .running_handles()
        .into_iter()
        .map(|handle| ListenerInfo {
            id: handle.endpoint_id().to_owned(),
            listen: handle.listen_addr().to_string(),
            admin: handle.admin_addr().map(|addr| addr.to_string()),
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn listener_fds(service: &RelayService) -> Vec<(RawFd, String, TproxyListenerRole)> {
    let mut out = Vec::new();
    for (id, role) in service.active_listener_ids() {
        if let Some(fd) = service.listener_fd(&id, role) {
            out.push((fd.as_raw_fd(), id, role));
        }
    }
    out
}
