//! Чистая оркестрация поэтапного применения конфигурации-кандидата Telegram-прокси,
//! отката частичных эффектов, защиты от устаревших операций, правок пользователей
//! и восстановления последнего рабочего состояния (`last-good recovery`).
//!
//! Покрывает пункты `B1`–`B4`, `B6`–`B14`, `B19`–`B23`, `B30`, `B32`–`B34`,
//! `B42`–`B44`, `B50`–`B51`, `B53`–`B56`, `B80`, `B83`, `B85`–`B89`, `B92`, `B106`–`B109`.
//!
//! Особенности архитектуры 3.0 (решения автора 1–5, `AGENTS.md`, `MODULES.md`):
//! - Никаких фоновых таймеров, опросов, TTL-кэшей, прямых вызовов RCI, TLS, приватных ключей
//!   и запуска реальных процессов: все эффекты рантайма и WAN-файрвола внедряются через трейты
//!   [`TelegramRuntimeActions`] и [`WanFirewallSync`].
//! - Повторно используются существующие проверки конфигурации, портов, секретов, исходящих каналов
//!   и владения WAN-файрволом из соседних модулей крейта без дублирования.
//! - Все сообщения об ошибках, `Debug`-представления и отчёты проходят очистку от секретов
//!   (MTProto-секретов, `legacy_secret`, `dummy_secret` и паролей SOCKS5).

use std::collections::BTreeSet;
use std::fmt;

use thiserror::Error;

use crate::config::{
    CURRENT_SCHEMA_VERSION, CarrierMode, ConfigError, ConfigPatch, DEFAULT_BACKEND, NetworkPreset,
    RenderedMtProtoConfig, Scenario, TelegramConfig, WebProxyEndpoint, apply_config_patch,
    infer_endpoint_preset, render_endpoint_profiles_json, render_endpoint_tproxy_config_json,
    render_mtproto_config, resolve_preset_spec, validate_tproxy_config_json,
    validate_tproxy_profiles_json,
};
use crate::egress::{
    EgressError, UpstreamHealthStatus, UpstreamSpec, normalize_upstreams,
    preserve_upstream_passwords, should_validate_egress_on_transition,
    validate_enabled_upstreams_reachability, validate_upstreams,
};
use crate::events::CoreDependency;
use crate::ports::{
    DEFAULT_ADMIN_PORT, DEFAULT_DIRECT_PORT, DEFAULT_ENDPOINT_LISTEN_PORT, DEFAULT_LISTEN_PORT,
    PortError, PortPolicy, opens_direct_wan_anew, validate_direct_port_transition,
    validate_ports_and_upstreams,
};
use crate::secret::MtProtoSecret;
use crate::users::{EntropySource, reconcile_expired_legacy};
use crate::views::{
    IngressRouteClaim, PublicConfig, RuntimeSnapshot, TelegramStatus, TrafficStats,
    desired_ingress_route_claims,
};
use crate::wan_firewall::{
    DirectPortTransitionReport, DirectRuntimeState, WanFirewallError, WanFirewallSync,
    WanFirewallSyncOutcome, desired_direct_wan_target, reconcile_direct_wan, teardown_direct_wan,
};

/// Максимальная длина идентификатора транзакции кандидата (`service_candidate.go:24`).
pub const MAX_CANDIDATE_TX_ID_LEN: usize = 128;

/// Максимальная длина идентификатора управляемого эндпоинта в именах файлов `config_<id>.json`.
pub const MAX_ENDPOINT_ID_LEN: usize = 64;

/// Снимок фактического состояния локальных исполнителей и мультиплексора в памяти (`B13`, `B83`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RuntimeRunningState {
    /// Состояние локальных исполнителей MTProto (direct/raw) и веб-прокси (`tproxy`).
    pub workers: DirectRuntimeState,
    /// Запущен ли мультиплексор веб-прокси.
    pub mux_running: bool,
    /// Порт, на котором слушает мультиплексор (если запущен).
    pub mux_port: Option<u16>,
}

impl RuntimeRunningState {
    /// Возвращает `true`, если запущен хотя бы один исполнитель или мультиплексор.
    pub fn any_running(self) -> bool {
        self.workers.any_running() || self.mux_running
    }

    /// Возвращает `true`, если активен прямой или локальный сырой слушатель MTProto.
    pub fn mtg_running(self) -> bool {
        self.workers.direct_running || self.workers.raw_running
    }

    /// Возвращает `true`, если активен локальный веб-прокси `tproxy`.
    pub fn web_running(self) -> bool {
        self.workers.web_running
    }

    /// Проверяет, считается ли сервис работающим относительно конфигурации (`service.go:1879`).
    pub fn is_service_running_for(self, cfg: &TelegramConfig) -> bool {
        if cfg.is_web_enabled() && !self.mux_running {
            return false;
        }
        self.workers.any_running()
    }

    /// Преобразует снимок в `RuntimeSnapshot` для сборки публичного `TelegramStatus` (`B23`).
    pub fn to_runtime_snapshot(
        self,
        upstream_status: UpstreamHealthStatus,
        direct_wan_error: Option<&str>,
        stats: TrafficStats,
    ) -> RuntimeSnapshot {
        RuntimeSnapshot {
            direct_online: self.workers.direct_running,
            raw_online: self.workers.raw_running,
            web_proxy_online: self.workers.web_running,
            upstream_status,
            direct_wan_error: direct_wan_error.unwrap_or_default().to_owned(),
            stats,
        }
    }
}

/// Отрисованные производные файлы одного управляемого эндпоинта веб-прокси (`B3`, `B4`, `B80`).
///
/// Реализация `Debug` намеренно скрывает JSON-тела (профили содержат секреты).
#[derive(Clone, PartialEq, Eq)]
pub struct RenderedEndpointArtifact {
    /// Идентификатор эндпоинта (`"primary"` для первичного либо `ep.id` для дополнительных).
    pub endpoint_id: String,
    /// Признак первичного эндпоинта (`config.json` / `profiles.json`).
    pub is_primary: bool,
    /// Имя файла конфигурации (`config.json` или `config_<id>.json`).
    pub config_file_name: String,
    /// Имя файла профилей (`profiles.json` или `profiles_<id>.json`).
    pub profiles_file_name: String,
    /// Отрисованный JSON конфигурации `tproxy`.
    pub config_json: String,
    /// Отрисованный JSON профилей `tproxy` (содержит секреты — не логировать).
    pub profiles_json: String,
}

impl fmt::Debug for RenderedEndpointArtifact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenderedEndpointArtifact")
            .field("endpoint_id", &self.endpoint_id)
            .field("is_primary", &self.is_primary)
            .field("config_file_name", &self.config_file_name)
            .field("profiles_file_name", &self.profiles_file_name)
            .field("config_json", &"[REDACTED]")
            .field("profiles_json", &"[REDACTED]")
            .finish()
    }
}

/// Полный набор производных артефактов веб-прокси для управляемых эндпоинтов (`B80`).
///
/// Эндпоинты с `external_backend == true` сюда не включаются.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct StagedWebArtifacts {
    /// Артефакты всех управляемых эндпоинтов (первичный и дополнительные).
    pub endpoints: Vec<RenderedEndpointArtifact>,
    /// Имена устаревших файлов `config_*.json`/`profiles_*.json`, которые требуется удалить.
    pub obsolete_file_names: Vec<String>,
}

impl StagedWebArtifacts {
    /// Возвращает список относительных имён всех активных файлов артефактов.
    pub fn active_file_names(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.endpoints.len() * 2);
        for ep in &self.endpoints {
            out.push(ep.config_file_name.clone());
            out.push(ep.profiles_file_name.clone());
        }
        out
    }
}

impl fmt::Debug for StagedWebArtifacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StagedWebArtifacts")
            .field("endpoints", &self.endpoints)
            .field("obsolete_file_names", &self.obsolete_file_names)
            .finish()
    }
}

/// Побочные эффекты, затронутые в ходе применения кандидата (`B12`, `B13`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PartialEffects {
    /// Производные файлы веб-прокси были применены.
    pub web_artifacts_applied: bool,
    /// Исполнитель MTProto затрагивался операцией.
    pub mtg_touched: bool,
    /// Исполнитель веб-прокси `tproxy` затрагивался операцией.
    pub tproxy_touched: bool,
    /// Мультиплексор веб-прокси затрагивался операцией.
    pub mux_touched: bool,
    /// WAN-файрвол синхронизировался в ходе операции.
    pub wan_synced: bool,
    /// Каноническая конфигурация была записана в хранилище.
    pub config_persisted: bool,
}

impl PartialEffects {
    /// Возвращает `true`, если ни один эффект ещё не применялся.
    pub fn is_empty(self) -> bool {
        !self.web_artifacts_applied
            && !self.mtg_touched
            && !self.tproxy_touched
            && !self.mux_touched
            && !self.wan_synced
            && !self.config_persisted
    }
}

/// Дескриптор подготовленного кандидата с привязкой к поколению (`B11`, `B12`).
///
/// Защищает от применения, отката или финализации устаревших операций после смены поколения.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateHandle {
    /// Проверенный идентификатор транзакции.
    pub tx_id: String,
    /// Поколение конфигурации, на котором был подготовлен кандидат.
    pub base_generation: u64,
}

/// Текущая стадия подготовленного кандидата (без секретов).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateStagePhase {
    /// Кандидат проверен и подготовлен, но ещё не применён к рантайму.
    Prepared,
    /// Кандидат применён и зафиксирован, доступен явный откат или финализация.
    Committed { committed_generation: u64 },
}

/// Публичная сводка текущего подготовленного кандидата (не содержит секретов).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedCandidateSummary {
    pub tx_id: String,
    pub base_generation: u64,
    pub phase: CandidateStagePhase,
    pub web_artifacts_changed: bool,
    pub opens_wan_anew: bool,
    pub managed_artifact_files: Vec<String>,
    pub desired_ingress_routes: Vec<IngressRouteClaim>,
}

/// Параметры конфигурации оркестратора (без приватных ключей и без I/O).
#[derive(Clone, PartialEq, Eq)]
pub struct OrchestratorOptions {
    /// Политика зарезервированных портов (`B5`, `Q9`).
    pub port_policy: PortPolicy,
    /// Объём ОЗУ роутера в МБ для ограничения лимитов `tproxy` (`B4`; `0` — без ограничения).
    pub total_ram_mb: u32,
    /// Логическая ссылка на ключ подписи токенов в отрисованном `config.json` (не сам ключ).
    pub token_key_ref: String,
    /// Префикс пути для `profiles_file` в отрисованном `config.json` (пусто — относительные имена).
    pub profiles_dir_ref: String,
    /// Постоянный на время процесса ненулевой секрет-заглушка при отсутствии активных пользователей (`B30`).
    pub dummy_secret: MtProtoSecret,
}

impl OrchestratorOptions {
    /// Создаёт настройки оркестратора с политикой портов модуля по умолчанию.
    pub fn new(dummy_secret: MtProtoSecret) -> Self {
        Self {
            port_policy: PortPolicy::default(),
            total_ram_mb: 0,
            token_key_ref: "token.key".to_owned(),
            profiles_dir_ref: String::new(),
            dummy_secret,
        }
    }

    /// Задаёт политику портов.
    pub fn with_port_policy(mut self, port_policy: PortPolicy) -> Self {
        self.port_policy = port_policy;
        self
    }

    /// Задаёт объём ОЗУ роутера в МБ (`B4`).
    pub fn with_total_ram_mb(mut self, total_ram_mb: u32) -> Self {
        self.total_ram_mb = total_ram_mb;
        self
    }

    /// Задаёт логическую ссылку на `token_key_file`.
    pub fn with_token_key_ref(mut self, token_key_ref: impl Into<String>) -> Self {
        self.token_key_ref = token_key_ref.into();
        self
    }

    /// Задаёт логический каталог для `profiles_file`.
    pub fn with_profiles_dir_ref(mut self, profiles_dir_ref: impl Into<String>) -> Self {
        self.profiles_dir_ref = profiles_dir_ref.into();
        self
    }

    fn profiles_ref_for(&self, file_name: &str) -> String {
        let dir = self.profiles_dir_ref.trim_end_matches('/');
        if dir.is_empty() {
            file_name.to_owned()
        } else {
            format!("{dir}/{file_name}")
        }
    }
}

impl fmt::Debug for OrchestratorOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OrchestratorOptions")
            .field("port_policy", &self.port_policy)
            .field("total_ram_mb", &self.total_ram_mb)
            .field("token_key_ref", &self.token_key_ref)
            .field("profiles_dir_ref", &self.profiles_dir_ref)
            .field("dummy_secret", &"[REDACTED]")
            .finish()
    }
}

/// Повторно используемая граница внедрения действий рантайма модуля `telegram`.
///
/// Не выполняет реальных системных вызовов, не содержит TLS, приватных ключей и прямых RCI-вызовов.
pub trait TelegramRuntimeActions {
    /// Возвращает актуальное состояние запущенных локальных исполнителей и мультиплексора (`B13`).
    fn capture_running_state(&self) -> RuntimeRunningState;

    /// Проверяет доступность Linux-интерфейса исходящего канала (`B34`).
    fn check_egress_device(&mut self, device: &str) -> Result<(), String>;

    /// Дополнительная проверка подготовленных артефактов веб-прокси.
    ///
    /// Вызывается только при включённом веб-прокси (`is_web_enabled() == true`),
    /// в сценарии `direct_fake_tls` и при `enabled == false` пропускается (`B2`).
    fn validate_staged_web_artifacts(&mut self, artifacts: &StagedWebArtifacts) -> Result<(), String> {
        let _ = artifacts;
        Ok(())
    }

    /// Устанавливает производные артефакты веб-прокси (включая доп. эндпоинты) и удаляет устаревшие (`B80`).
    fn apply_web_artifacts(&mut self, artifacts: &StagedWebArtifacts) -> Result<(), String>;

    /// Восстанавливает прежние производные артефакты и удаляет незафиксированные (`B80`).
    fn restore_web_artifacts(&mut self, previous: &StagedWebArtifacts) -> Result<(), String>;

    /// Полностью очищает производные артефакты веб-прокси (сброс или старт без данных, `B92`, `B109`).
    fn clear_web_artifacts(&mut self) -> Result<(), String>;

    /// Применяет конфигурацию к исполнителю MTProto (прямой и/или локальный сырой слушатель, `B42`).
    fn apply_mtg(
        &mut self,
        cfg: &TelegramConfig,
        rendered: &RenderedMtProtoConfig,
    ) -> Result<(), String>;

    /// Останавливает исполнитель MTProto (`B22`, `B40`, `B42`).
    fn stop_mtg(&mut self) -> Result<(), String>;

    /// Применяет конфигурацию к исполнителю веб-прокси `tproxy` (`B42`, `B106`).
    ///
    /// Флаг `restart_required` сигнализирует о том, что производные артефакты изменились
    /// при уже работающем `tproxy` и требуется перезапуск/перезагрузка экземпляров.
    fn apply_tproxy(
        &mut self,
        cfg: &TelegramConfig,
        artifacts: &StagedWebArtifacts,
        restart_required: bool,
    ) -> Result<(), String>;

    /// Останавливает исполнитель веб-прокси `tproxy` (`B22`, `B42`).
    fn stop_tproxy(&mut self) -> Result<(), String>;

    /// Проверяет готовность первичного экземпляра веб-прокси (`B43`).
    fn check_web_readiness(&self, cfg: &TelegramConfig) -> Result<(), String>;

    /// Запускает или перепривязывает мультиплексор веб-прокси (`B83`).
    fn start_mux(
        &mut self,
        listen_port: u16,
        endpoints: &[WebProxyEndpoint],
        active_secrets: &[MtProtoSecret],
    ) -> Result<(), String>;

    /// Останавливает мультиплексор веб-прокси (`B42`, `B108`).
    fn stop_mux(&mut self) -> Result<(), String>;

    /// Атомарно сохраняет каноническую конфигурацию (`AWGM_DATA_FILE`, `B12`, `MODULES.md §5`).
    fn persist_config(&mut self, cfg: &TelegramConfig) -> Result<(), String>;

    /// Загружает последнюю сохранённую каноническую конфигурацию для старта и восстановления (`B88`, `B106`).
    fn load_last_good_config(&self) -> Result<TelegramConfig, String>;
}

/// Отчёт об успешном применении кандидата (`B12`, `B44`, `B51`, `B85`).
///
/// Не содержит секретных значений.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateApplyReport {
    /// Идентификатор транзакции.
    pub tx_id: String,
    /// Новое поколение конфигурации после применения.
    pub generation: u64,
    /// `true`, если повторный вызов `commit_staged` пришёлся на уже зафиксированного кандидата.
    pub already_committed: bool,
    /// Итог синхронизации WAN-файрвола (если завершилась без ошибки).
    pub wan_outcome: Option<WanFirewallSyncOutcome>,
    /// Неблокирующая ошибка WAN-файрвола (`B51`), `None` после успешной сверки.
    pub direct_wan_error: Option<String>,
    /// Актуальное состояние исполнителей после операции.
    pub runtime_state: RuntimeRunningState,
    /// Актуальные заявки HTTP-маршрутов для реестра ядра (`B85`).
    pub desired_ingress_routes: Vec<IngressRouteClaim>,
}

/// Отчёт о явном откате кандидата (`B12`, `B13`, `B80`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackReport {
    /// Идентификатор откатанной транзакции.
    pub tx_id: String,
    /// Актуальное поколение конфигурации после отката.
    pub generation: u64,
    /// Какие эффекты откатывались.
    pub rolled_back_effects: PartialEffects,
    /// Неблокирующая ошибка WAN-файрвола при откате (`B51`).
    pub direct_wan_error: Option<String>,
    /// Точное состояние исполнителей после отката (`B13`).
    pub runtime_state: RuntimeRunningState,
}

/// Отчёт о применении правки пользователей или секретов к работающим исполнителям (`B21`, `B22`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserEditReport {
    /// Новое поколение конфигурации.
    pub generation: u64,
    /// Имена исполнителей, остановленных из-за отказа принять обновлённые секреты (`B22`).
    pub stopped_rejecting_workers: Vec<&'static str>,
    /// Предупреждения рантайма (очищены от секретов).
    pub runtime_warnings: Vec<String>,
    /// Неблокирующая ошибка WAN-файрвола (`B51`).
    pub direct_wan_error: Option<String>,
    /// Актуальное состояние исполнителей после правки.
    pub runtime_state: RuntimeRunningState,
}

/// Отчёт о стартовой сходимости (`B106`, `B107`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartConvergenceReport {
    /// Поколение конфигурации после сходимости.
    pub generation: u64,
    /// Включён ли сервис согласно канонической конфигурации.
    pub enabled: bool,
    /// Итог синхронизации WAN-файрвола (если без ошибки).
    pub wan_outcome: Option<WanFirewallSyncOutcome>,
    /// Неблокирующая ошибка WAN-файрвола (`B51`).
    pub direct_wan_error: Option<String>,
    /// Актуальное состояние исполнителей.
    pub runtime_state: RuntimeRunningState,
    /// Актуальные заявки маршрутов для реестра ядра (`B85`).
    pub desired_ingress_routes: Vec<IngressRouteClaim>,
}

/// Отчёт о недеструктивном восстановлении последнего рабочего состояния (`B88`, `B89`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryReport {
    /// Находился ли оркестратор в состоянии восстановления до вызова.
    pub was_in_recovery: bool,
    /// Актуальное поколение конфигурации.
    pub generation: u64,
    /// Итог синхронизации WAN-файрвола (если без ошибки).
    pub wan_outcome: Option<WanFirewallSyncOutcome>,
    /// Неблокирующая ошибка WAN-файрвола (`B51`).
    pub direct_wan_error: Option<String>,
    /// Актуальное состояние исполнителей после восстановления.
    pub runtime_state: RuntimeRunningState,
}

/// Отчёт о фабричном сбросе (`B92`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactoryResetReport {
    /// Новое поколение конфигурации после сброса.
    pub generation: u64,
    /// Неблокирующие предупреждения остановки/очистки (без секретов).
    pub warnings: Vec<String>,
    /// Неблокирующая ошибка снятия WAN-файрвола (`B51`).
    pub direct_wan_error: Option<String>,
    /// Актуальное состояние исполнителей после сброса.
    pub runtime_state: RuntimeRunningState,
}

/// Ошибка оркестрации кандидата, отката или восстановления (`B6`–`B13`, `B50`, `B86`–`B89`).
///
/// Ни один вариант не содержит сырых секретов пользователей, `legacy_secret`, `dummy_secret`
/// или паролей SOCKS5.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CandidateError {
    /// Оркестратор находится в состоянии восстановления; мутации заблокированы (`B86`, `B87`).
    #[error("требуется восстановление сервиса перед изменением конфигурации: {reason}")]
    RecoveryRequired { reason: String },
    /// Параллельная или незавершённая операция уже активна (`B11`, HTTP 409).
    #[error("операция уже выполняется (активная транзакция '{active_tx_id}')")]
    OperationInProgress { active_tx_id: String },
    /// Попытка применить, откатить или завершить устаревшую либо неизвестную операцию.
    #[error("устаревшая или неизвестная операция '{tx_id}': {reason}")]
    StaleOperation { tx_id: String, reason: String },
    /// Попытка финализировать подготовленного, но ещё не применённого кандидата.
    #[error("нельзя финализировать неприменённую транзакцию '{tx_id}'")]
    NotCommitted { tx_id: String },
    /// Недопустимый идентификатор транзакции.
    #[error("недопустимый идентификатор транзакции '{tx_id}'")]
    InvalidTxId { tx_id: String },
    /// Ошибка проверки конфигурации или отрисовки `tproxy`/`mtproto`.
    #[error(transparent)]
    Config(#[from] Box<ConfigError>),
    /// Ошибка проверки портов или коллизий (`B5`–`B8`).
    #[error(transparent)]
    Port(#[from] Box<PortError>),
    /// Ошибка проверки исходящих каналов (`B32`, `B34`).
    #[error(transparent)]
    Egress(#[from] Box<EgressError>),
    /// Некорректные метаданные кандидата (например, дубликат или небезопасный `id` эндпоинта).
    #[error("некорректная конфигурация кандидата: {reason}")]
    InvalidCandidate { reason: String },
    /// Отказ проверки подготовленных артефактов веб-прокси (`B2`, `B53`–`B56`).
    #[error("проверка артефактов веб-прокси отклонила кандидата: {reason}")]
    WebValidationFailed { reason: String },
    /// Сбой применения производных артефактов веб-прокси (выполнен откат).
    #[error("ошибка применения артефактов веб-прокси: {cause}")]
    ArtifactsApply {
        cause: String,
        rollback_errors: Vec<String>,
        entered_recovery: bool,
    },
    /// Сбой применения конфигурации к исполнителям MTProto/tproxy (выполнен откат).
    #[error("ошибка запуска локальных исполнителей: {cause}")]
    WorkersApply {
        cause: String,
        rollback_errors: Vec<String>,
        entered_recovery: bool,
    },
    /// Сбой проверки готовности исполнителей (`B43`, `B107`, выполнен откат).
    #[error("локальные исполнители не прошли проверку готовности: {cause}")]
    ReadinessFailed {
        cause: String,
        rollback_errors: Vec<String>,
        entered_recovery: bool,
    },
    /// Сбой запуска или перепривязки мультиплексора веб-прокси (`B83`, выполнен откат).
    #[error("ошибка запуска мультиплексора веб-прокси: {cause}")]
    MuxApply {
        cause: String,
        rollback_errors: Vec<String>,
        entered_recovery: bool,
    },
    /// Сбой при первичном открытии или смене прямого порта MTProto на WAN (`B50`, выполнен откат).
    #[error("открыть порт MTProto на WAN (tcp/{port}): {cause}")]
    WanFirewallOpen {
        port: u16,
        #[source]
        cause: Box<WanFirewallError>,
        rollback_errors: Vec<String>,
        entered_recovery: bool,
    },
    /// Сбой атомарного сохранения канонической конфигурации (`B12`, выполнен откат).
    #[error("ошибка сохранения конфигурации: {cause}")]
    PersistFailed {
        cause: String,
        rollback_errors: Vec<String>,
        entered_recovery: bool,
    },
    /// Сбой явного отката зафиксированного кандидата (сервис переведён в `recovery_required`, `B86`).
    #[error("ошибка отката транзакции '{tx_id}': {details}")]
    RollbackFailed { tx_id: String, details: String },
    /// Сбой загрузки или проверки конфигурации на старте (сервис переведён в `recovery_required`, `B86`).
    #[error("ошибка загрузки конфигурации при старте: {reason}")]
    StartupConfigLoad { reason: String },
    /// Сбой генерации секрета через `EntropySource` при фабричном сбросе (`B17`, `B92`).
    #[error("ошибка генератора случайных чисел при сбросе: {reason}")]
    EntropyFailed { reason: String },
}

impl CandidateError {
    /// Возвращает ошибки отката, если ошибка произошла на этапе применения.
    pub fn rollback_errors(&self) -> &[String] {
        match self {
            Self::ArtifactsApply {
                rollback_errors, ..
            }
            | Self::WorkersApply {
                rollback_errors, ..
            }
            | Self::ReadinessFailed {
                rollback_errors, ..
            }
            | Self::MuxApply {
                rollback_errors, ..
            }
            | Self::WanFirewallOpen {
                rollback_errors, ..
            }
            | Self::PersistFailed {
                rollback_errors, ..
            } => rollback_errors,
            _ => &[],
        }
    }

    /// Возвращает `true`, если данная ошибка перевела оркестратор в состояние `recovery_required`.
    pub fn entered_recovery(&self) -> bool {
        match self {
            Self::ArtifactsApply {
                entered_recovery, ..
            }
            | Self::WorkersApply {
                entered_recovery, ..
            }
            | Self::ReadinessFailed {
                entered_recovery, ..
            }
            | Self::MuxApply {
                entered_recovery, ..
            }
            | Self::WanFirewallOpen {
                entered_recovery, ..
            }
            | Self::PersistFailed {
                entered_recovery, ..
            } => *entered_recovery,
            Self::RollbackFailed { .. } | Self::StartupConfigLoad { .. } => true,
            _ => false,
        }
    }
}

/// Проверяет допустимость идентификатора транзакции кандидата (`service_candidate.go:23-33`).
///
/// Допускается непустая ASCII-строка длиной `<= 128` из `[A-Za-z0-9._-]` без `.`, `..` и
/// подстроки `..`.
pub fn is_valid_candidate_tx_id(tx_id: &str) -> bool {
    if tx_id.is_empty()
        || tx_id.len() > MAX_CANDIDATE_TX_ID_LEN
        || tx_id == "."
        || tx_id == ".."
        || tx_id.contains("..")
    {
        return false;
    }
    tx_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

#[derive(Clone)]
struct StagedCandidate {
    tx_id: String,
    base_generation: u64,
    phase: CandidateStagePhase,
    old_config: TelegramConfig,
    candidate_config: TelegramConfig,
    old_artifacts: StagedWebArtifacts,
    candidate_artifacts: StagedWebArtifacts,
    mtproto_config: RenderedMtProtoConfig,
    web_artifacts_changed: bool,
    opens_wan_anew: bool,
    desired_ingress_routes: Vec<IngressRouteClaim>,
    /// Состояние исполнителей, зафиксированное непосредственно перед коммитом (`B13`).
    prior_runtime: Option<RuntimeRunningState>,
    /// Фактические эффекты, применённые на момент коммита.
    committed_effects: PartialEffects,
}

impl fmt::Debug for StagedCandidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StagedCandidate")
            .field("tx_id", &self.tx_id)
            .field("base_generation", &self.base_generation)
            .field("phase", &self.phase)
            .field("old_config", &self.old_config)
            .field("candidate_config", &self.candidate_config)
            .field("old_artifacts", &self.old_artifacts)
            .field("candidate_artifacts", &self.candidate_artifacts)
            .field("mtproto_config", &self.mtproto_config)
            .field("web_artifacts_changed", &self.web_artifacts_changed)
            .field("opens_wan_anew", &self.opens_wan_anew)
            .field("desired_ingress_routes", &self.desired_ingress_routes)
            .field("prior_runtime", &self.prior_runtime)
            .field("committed_effects", &self.committed_effects)
            .finish()
    }
}

#[derive(Clone)]
pub(crate) struct LastGoodSnapshot {
    pub(crate) config: TelegramConfig,
    pub(crate) artifacts: StagedWebArtifacts,
}

impl fmt::Debug for LastGoodSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LastGoodSnapshot")
            .field("config", &self.config)
            .field("artifacts", &self.artifacts)
            .finish()
    }
}

struct RollbackContext {
    prior_runtime: RuntimeRunningState,
    effects: PartialEffects,
    now_unix_secs: i64,
}

/// Чистый оркестратор поэтапного применения конфигурации, отката и восстановления модуля `telegram`.
///
/// Сериализует мутации в памяти через `&mut self` и отслеживание активной стадии,
/// контролирует поколение для отсечения устаревших операций, сохраняет точный наблюдаемый
/// снимок работающих исполнителей и гарантирует отсутствие утечки секретов при любых отказах.
pub struct TelegramOrchestrator {
    pub(crate) active_config: TelegramConfig,
    pub(crate) options: OrchestratorOptions,
    pub(crate) generation: u64,
    staged: Option<StagedCandidate>,
    pub(crate) recovery_required: bool,
    pub(crate) last_recovery_error: Option<String>,
    pub(crate) last_good_snapshot: Option<LastGoodSnapshot>,
    pub(crate) direct_wan_error: Option<String>,
    pub(crate) last_observed_runtime: RuntimeRunningState,
    pub(crate) core_instance_id: Option<String>,
    pub(crate) connection_epoch: u64,
    pub(crate) local_fetch_generation: u64,
    pub(crate) last_applied_fetch_generation: u64,
    pub(crate) last_upstream_status: UpstreamHealthStatus,
    pub(crate) last_bound_upstreams: Vec<UpstreamSpec>,
    pub(crate) last_bound_tunnels: BTreeSet<String>,
    pub(crate) last_bound_ifaces: BTreeSet<String>,
    pub(crate) suspended_for_egress: bool,
    pub(crate) blocked_dependency: Option<CoreDependency>,
    pub(crate) viewers_present: bool,
    pub(crate) published_ingress_routes: Vec<IngressRouteClaim>,
}

impl fmt::Debug for TelegramOrchestrator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelegramOrchestrator")
            .field("active_config", &self.active_config)
            .field("options", &self.options)
            .field("generation", &self.generation)
            .field("staged", &self.staged)
            .field("recovery_required", &self.recovery_required)
            .field("last_recovery_error", &self.last_recovery_error)
            .field("last_good_snapshot", &self.last_good_snapshot)
            .field("direct_wan_error", &self.direct_wan_error)
            .field("last_observed_runtime", &self.last_observed_runtime)
            .field("core_instance_id", &self.core_instance_id)
            .field("connection_epoch", &self.connection_epoch)
            .field("local_fetch_generation", &self.local_fetch_generation)
            .field(
                "last_applied_fetch_generation",
                &self.last_applied_fetch_generation,
            )
            .field("last_upstream_status", &self.last_upstream_status)
            .field("last_bound_upstreams", &self.last_bound_upstreams)
            .field("last_bound_tunnels", &self.last_bound_tunnels)
            .field("last_bound_ifaces", &self.last_bound_ifaces)
            .field("suspended_for_egress", &self.suspended_for_egress)
            .field("blocked_dependency", &self.blocked_dependency)
            .field("viewers_present", &self.viewers_present)
            .field("published_ingress_routes", &self.published_ingress_routes)
            .finish()
    }
}

impl TelegramOrchestrator {
    /// Создаёт оркестратор в исправном состоянии с начальной конфигурацией.
    pub fn new(initial_config: TelegramConfig, options: OrchestratorOptions) -> Self {
        Self {
            active_config: initial_config,
            options,
            generation: 0,
            staged: None,
            recovery_required: false,
            last_recovery_error: None,
            last_good_snapshot: None,
            direct_wan_error: None,
            last_observed_runtime: RuntimeRunningState::default(),
            core_instance_id: None,
            connection_epoch: 0,
            local_fetch_generation: 0,
            last_applied_fetch_generation: 0,
            last_upstream_status: UpstreamHealthStatus::Ok,
            last_bound_upstreams: Vec::new(),
            last_bound_tunnels: BTreeSet::new(),
            last_bound_ifaces: BTreeSet::new(),
            suspended_for_egress: false,
            blocked_dependency: None,
            viewers_present: false,
            published_ingress_routes: Vec::new(),
        }
    }

    /// Создаёт оркестратор в состоянии `recovery_required` (например, после сбоя чтения конфигурации).
    pub fn new_in_recovery(
        last_known_config: TelegramConfig,
        options: OrchestratorOptions,
        reason: &str,
    ) -> Self {
        let sanitized = redact_secrets_from_message(
            reason,
            &[&last_known_config],
            Some(&options.dummy_secret),
        );
        Self {
            active_config: last_known_config,
            options,
            generation: 0,
            staged: None,
            recovery_required: true,
            last_recovery_error: Some(sanitized),
            last_good_snapshot: None,
            direct_wan_error: None,
            last_observed_runtime: RuntimeRunningState::default(),
            core_instance_id: None,
            connection_epoch: 0,
            local_fetch_generation: 0,
            last_applied_fetch_generation: 0,
            last_upstream_status: UpstreamHealthStatus::Ok,
            last_bound_upstreams: Vec::new(),
            last_bound_tunnels: BTreeSet::new(),
            last_bound_ifaces: BTreeSet::new(),
            suspended_for_egress: false,
            blocked_dependency: None,
            viewers_present: false,
            published_ingress_routes: Vec::new(),
        }
    }

    /// Текущее монотонное поколение зафиксированной конфигурации.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Возвращает изолированную копию активной конфигурации (`B10`).
    pub fn active_config_copy(&self) -> TelegramConfig {
        self.active_config.snapshot_copy()
    }

    /// Возвращает публичное представление активной конфигурации без секретов (`B10`, `B23`, `B24`).
    pub fn public_config(&self) -> PublicConfig {
        PublicConfig::from_config(&self.active_config)
    }

    /// Возвращает публичный статус модуля без секретов (`B23`, `B24`, `B51`).
    pub fn status_snapshot(
        &self,
        upstream_status: UpstreamHealthStatus,
        stats: TrafficStats,
        now_unix_secs: i64,
    ) -> TelegramStatus {
        let runtime = self.last_observed_runtime.to_runtime_snapshot(
            upstream_status,
            self.direct_wan_error.as_deref(),
            stats,
        );
        TelegramStatus::from_snapshot(&self.active_config, &runtime, now_unix_secs)
    }

    /// Последнее зафиксированное фактическое состояние локальных исполнителей и мультиплексора (`B13`).
    pub fn last_observed_runtime(&self) -> RuntimeRunningState {
        self.last_observed_runtime
    }

    /// Находится ли оркестратор в режиме обязательного восстановления (`B86`, `B87`).
    pub fn recovery_required(&self) -> bool {
        self.recovery_required
    }

    /// Очищенная от секретов причина режима восстановления (если он активен).
    pub fn last_recovery_error(&self) -> Option<&str> {
        self.last_recovery_error.as_deref()
    }

    /// Последняя неблокирующая ошибка синхронизации WAN-файрвола (`B51`).
    pub fn direct_wan_error(&self) -> Option<&str> {
        self.direct_wan_error.as_deref()
    }

    /// Сводка текущего подготовленного/зафиксированного кандидата без секретов.
    pub fn staged_summary(&self) -> Option<StagedCandidateSummary> {
        self.staged.as_ref().map(|s| StagedCandidateSummary {
            tx_id: s.tx_id.clone(),
            base_generation: s.base_generation,
            phase: s.phase,
            web_artifacts_changed: s.web_artifacts_changed,
            opens_wan_anew: s.opens_wan_anew,
            managed_artifact_files: s.candidate_artifacts.active_file_names(),
            desired_ingress_routes: s.desired_ingress_routes.clone(),
        })
    }

    /// Подтверждённый `instance_id` текущего подключения к ядру (`MODULES.md §2`).
    pub fn core_instance_id(&self) -> Option<&str> {
        self.core_instance_id.as_deref()
    }

    /// Локальная эпоха подключения к ядру (увеличивается на каждом `connected`).
    pub fn connection_epoch(&self) -> u64 {
        self.connection_epoch
    }

    /// Текущее локальное поколение запроса чтения состояния ядра (ведётся только в модуле).
    pub fn local_fetch_generation(&self) -> u64 {
        self.local_fetch_generation
    }

    /// Локальное поколение последнего успешно применённого чтения состояния ядра.
    pub fn last_applied_fetch_generation(&self) -> u64 {
        self.last_applied_fetch_generation
    }

    /// Последний вычисленный статус здоровья исходящих каналов (`B36`).
    pub fn last_upstream_status(&self) -> UpstreamHealthStatus {
        self.last_upstream_status
    }

    /// Приостановлен ли рантайм из-за отсутствия доступного настроенного выхода (ожидание события ядра).
    pub fn is_suspended_for_egress(&self) -> bool {
        self.suspended_for_egress
    }

    /// Текущая недостающая зависимость для `POST /blocked` (код 69), если сервис приостановлен.
    pub fn blocked_dependency(&self) -> Option<&CoreDependency> {
        self.blocked_dependency.as_ref()
    }

    /// Актуальный признак наличия зрителей панели (`MODULES.md §2`).
    pub fn viewers_present(&self) -> bool {
        self.viewers_present
    }

    /// Возвращает актуальные привязанные устройства/адреса исходящих каналов (без паролей и секретов).
    pub fn bound_egress_targets(&self) -> Vec<String> {
        self.last_bound_upstreams
            .iter()
            .map(|u| match u.kind {
                crate::egress::UpstreamKind::Direct => {
                    if u.device.is_empty() {
                        "direct".to_owned()
                    } else {
                        u.device.clone()
                    }
                }
                crate::egress::UpstreamKind::Socks5 => {
                    if u.device.is_empty() {
                        format!("socks5:{}", u.address)
                    } else {
                        format!("socks5:{}@{}", u.address, u.device)
                    }
                }
            })
            .collect()
    }

    /// Актуальные заявки маршрутов, синхронизированные с реестром общего входа ядра (`B85`).
    pub fn published_ingress_routes(&self) -> &[IngressRouteClaim] {
        &self.published_ingress_routes
    }

    /// Этап 1 (`PrepareCandidate`): проверяет, нормализует и подготавливает кандидата в памяти
    /// без каких-либо изменений живой конфигурации, исполнителей и WAN-файрвола
    /// (`B2`, `B6`–`B8`, `B11`, `B19`, `B30`, `B32`–`B34`, `B53`–`B56`, `B80`).
    ///
    /// Гарантируется, что пустой список пользователей и отсутствие секрета сохраняются как есть
    /// (подготовка никогда не чеканит новый секрет, `B19`).
    pub fn stage_candidate<R: TelegramRuntimeActions>(
        &mut self,
        tx_id: &str,
        raw_candidate: TelegramConfig,
        runtime: &mut R,
        now_unix_secs: i64,
    ) -> Result<CandidateHandle, CandidateError> {
        self.stage_candidate_inner(tx_id, raw_candidate, None, runtime, now_unix_secs)
    }

    pub(crate) fn stage_candidate_inner<R: TelegramRuntimeActions>(
        &mut self,
        tx_id: &str,
        raw_candidate: TelegramConfig,
        resolved_upstreams: Option<Vec<UpstreamSpec>>,
        runtime: &mut R,
        now_unix_secs: i64,
    ) -> Result<CandidateHandle, CandidateError> {
        self.ensure_not_in_recovery()?;
        self.ensure_no_active_stage()?;

        if !is_valid_candidate_tx_id(tx_id) {
            return Err(CandidateError::InvalidTxId {
                tx_id: tx_id.to_owned(),
            });
        }

        let candidate = normalize_candidate_config(&self.active_config, raw_candidate, now_unix_secs);

        // Проверка версии схемы (более новая не допускается, `MODULES.md §5`).
        if candidate.schema > CURRENT_SCHEMA_VERSION {
            return Err(CandidateError::Config(Box::new(
                ConfigError::UnsupportedSchema {
                    found: candidate.schema,
                    expected: CURRENT_SCHEMA_VERSION,
                },
            )));
        }

        // Проверка перехода прямого порта MTProto (`B6`, `B7`).
        validate_direct_port_transition(
            &self.active_config,
            &candidate,
            &self.options.port_policy,
        )
        .map_err(|e| CandidateError::Port(Box::new(e)))?;

        // Проверка структуры исходящих каналов (`B32`).
        validate_upstreams(&candidate.upstreams)
            .map_err(|e| CandidateError::Egress(Box::new(e)))?;

        // Проверка доступности интерфейсов выхода ТОЛЬКО при включении или смене выходов (`B34`),
        // если вызывающий уже не выполнил разрешение по свежему снимку ядра.
        if resolved_upstreams.is_none() {
            let old_effective_upstreams = self.active_config.effective_upstreams();
            let next_effective_upstreams = candidate.effective_upstreams();
            if should_validate_egress_on_transition(
                self.active_config.enabled,
                candidate.enabled,
                &old_effective_upstreams,
                &next_effective_upstreams,
            ) {
                let enabled_upstreams = candidate.enabled_upstreams();
                validate_enabled_upstreams_reachability(&enabled_upstreams, |dev| {
                    runtime.check_egress_device(dev).map_err(|raw| {
                        redact_secrets_from_message(
                            &raw,
                            &[&self.active_config, &candidate],
                            Some(&self.options.dummy_secret),
                        )
                    })
                })
                .map_err(|e| CandidateError::Egress(Box::new(e)))?;
            }
        }

        // Проверка коллизий портов и петель `cover_upstream` (`B8`).
        validate_ports_and_upstreams(&candidate).map_err(|e| CandidateError::Port(Box::new(e)))?;

        // Отрисовка конфигурации локального MTProto с проверкой `dummy_secret` (`B30`).
        let mut mtproto_config =
            render_mtproto_config(&candidate, &self.options.dummy_secret, now_unix_secs)
                .map_err(|e| CandidateError::Config(Box::new(e)))?;
        if let Some(bound) = resolved_upstreams {
            mtproto_config.enabled_upstreams = bound;
        }

        // Отрисовка артефактов для прежнего и нового состояний (`B3`, `B4`, `B80`).
        let old_artifacts = render_web_artifacts_for_config(
            &self.active_config,
            None,
            &self.options,
            now_unix_secs,
        )?;
        let candidate_artifacts = render_web_artifacts_for_config(
            &candidate,
            Some(&old_artifacts),
            &self.options,
            now_unix_secs,
        )?;

        // Валидация артефактов веб-прокси выполняется ТОЛЬКО при включённом веб-прокси (`B2`).
        if candidate.is_web_enabled() {
            validate_rendered_web_artifacts(
                &candidate_artifacts,
                runtime,
                &[&self.active_config, &candidate],
                &self.options.dummy_secret,
            )?;
        }

        let web_artifacts_changed = old_artifacts.endpoints != candidate_artifacts.endpoints
            || !candidate_artifacts.obsolete_file_names.is_empty();
        let opens_wan_anew = opens_direct_wan_anew(&self.active_config, &candidate);
        let desired_ingress_routes = desired_ingress_route_claims(&candidate);

        let handle = CandidateHandle {
            tx_id: tx_id.to_owned(),
            base_generation: self.generation,
        };
        self.staged = Some(StagedCandidate {
            tx_id: tx_id.to_owned(),
            base_generation: self.generation,
            phase: CandidateStagePhase::Prepared,
            old_config: self.active_config.snapshot_copy(),
            candidate_config: candidate,
            old_artifacts,
            candidate_artifacts,
            mtproto_config,
            web_artifacts_changed,
            opens_wan_anew,
            desired_ingress_routes,
            prior_runtime: None,
            committed_effects: PartialEffects::default(),
        });

        Ok(handle)
    }

    /// Отменяет подготовленного (ещё не применённого) кандидата без касания рантайма (`B11`).
    pub fn discard_staged(&mut self, handle: &CandidateHandle) -> Result<(), CandidateError> {
        let staged = self.require_matching_staged(handle)?;
        match staged.phase {
            CandidateStagePhase::Prepared => {
                self.staged = None;
                Ok(())
            }
            CandidateStagePhase::Committed { .. } => Err(CandidateError::StaleOperation {
                tx_id: handle.tx_id.clone(),
                reason: "кандидат уже применён; используйте rollback_staged или finalize_staged"
                    .to_owned(),
            }),
        }
    }

    /// Этап 2 (`CommitPrepared`): атомарно применяет подготовленного кандидата в строгом порядке
    /// (артефакты → MTProto → `tproxy` → готовность → mux → WAN-файрвол → сохранение),
    /// откатывая затронутые частичные эффекты при любом сбое (`B12`, `B13`, `B42`, `B43`, `B50`, `B51`, `B80`, `B83`).
    pub fn commit_staged<R, FW>(
        &mut self,
        handle: &CandidateHandle,
        runtime: &mut R,
        firewall: &mut FW,
        now_unix_secs: i64,
    ) -> Result<CandidateApplyReport, CandidateError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
    {
        self.ensure_not_in_recovery()?;

        // Проверка актуальности дескриптора и идемпотентности уже зафиксированного кандидата.
        {
            let staged = self.require_matching_staged(handle)?;
            if let CandidateStagePhase::Committed {
                committed_generation,
            } = staged.phase
            {
                if committed_generation != self.generation {
                    return Err(CandidateError::StaleOperation {
                        tx_id: handle.tx_id.clone(),
                        reason: format!(
                            "поколение изменилось ({committed_generation} -> {})",
                            self.generation
                        ),
                    });
                }
                return Ok(CandidateApplyReport {
                    tx_id: staged.tx_id.clone(),
                    generation: self.generation,
                    already_committed: true,
                    wan_outcome: None,
                    direct_wan_error: self.direct_wan_error.clone(),
                    runtime_state: self.last_observed_runtime,
                    desired_ingress_routes: staged.desired_ingress_routes.clone(),
                });
            }
            if staged.base_generation != self.generation {
                return Err(CandidateError::StaleOperation {
                    tx_id: handle.tx_id.clone(),
                    reason: format!(
                        "кандидат подготовлен на поколении {}, текущее поколение {}",
                        staged.base_generation, self.generation
                    ),
                });
            }
        }

        // Извлекаем стадию на время применения (при успехе вернём в состоянии Committed).
        let Some(mut staged) = self.staged.take() else {
            return Err(CandidateError::StaleOperation {
                tx_id: handle.tx_id.clone(),
                reason: "активная подготовленная транзакция отсутствует".to_owned(),
            });
        };
        let prior_runtime = runtime.capture_running_state();
        self.last_observed_runtime = prior_runtime;

        let mut effects = PartialEffects::default();
        let candidate = &staged.candidate_config;
        let old_config = &staged.old_config;
        let secret_scope = [old_config, candidate];

        // Шаг 1: Применение производных артефактов веб-прокси (для включённого кандидата).
        if candidate.enabled {
            effects.web_artifacts_applied = true;
            if let Err(raw) = runtime.apply_web_artifacts(&staged.candidate_artifacts) {
                let cause = self.redact(&raw, &secret_scope);
                let (rollback_errors, entered_recovery) = self.rollback_partial_effects(
                    &staged,
                    RollbackContext {
                        prior_runtime,
                        effects,
                        now_unix_secs,
                    },
                    runtime,
                    firewall,
                );
                return Err(CandidateError::ArtifactsApply {
                    cause,
                    rollback_errors,
                    entered_recovery,
                });
            }
        }

        // Шаг 2: Переход локальных исполнителей и мультиплексора в строгом порядке (`B42`, `B43`, `B83`).
        if candidate.enabled {
            // 2а. Сначала MTProto (чтобы локальный raw-бэкенд был доступен для веб-прокси, `B42`).
            effects.mtg_touched = true;
            if let Err(raw) = runtime.apply_mtg(candidate, &staged.mtproto_config) {
                let cause = self.redact(&raw, &secret_scope);
                let (rollback_errors, entered_recovery) = self.rollback_partial_effects(
                    &staged,
                    RollbackContext {
                        prior_runtime,
                        effects,
                        now_unix_secs,
                    },
                    runtime,
                    firewall,
                );
                return Err(CandidateError::WorkersApply {
                    cause,
                    rollback_errors,
                    entered_recovery,
                });
            }

            // 2б. Затем веб-прокси `tproxy` (с перезапуском, если артефакты менялись на работающем).
            effects.tproxy_touched = true;
            let restart_tproxy =
                candidate.is_web_enabled() && staged.web_artifacts_changed && prior_runtime.web_running();
            if let Err(raw) =
                runtime.apply_tproxy(candidate, &staged.candidate_artifacts, restart_tproxy)
            {
                let cause = self.redact(&raw, &secret_scope);
                let (rollback_errors, entered_recovery) = self.rollback_partial_effects(
                    &staged,
                    RollbackContext {
                        prior_runtime,
                        effects,
                        now_unix_secs,
                    },
                    runtime,
                    firewall,
                );
                return Err(CandidateError::WorkersApply {
                    cause,
                    rollback_errors,
                    entered_recovery,
                });
            }

            // 2в. Проверка готовности требуемых сценарием исполнителей (`B43`, fail-closed).
            if let Err(raw) = check_workers_readiness(candidate, runtime) {
                let cause = self.redact(&raw, &secret_scope);
                let (rollback_errors, entered_recovery) = self.rollback_partial_effects(
                    &staged,
                    RollbackContext {
                        prior_runtime,
                        effects,
                        now_unix_secs,
                    },
                    runtime,
                    firewall,
                );
                return Err(CandidateError::ReadinessFailed {
                    cause,
                    rollback_errors,
                    entered_recovery,
                });
            }

            // 2г. Мультиплексор веб-прокси (`B83`).
            effects.mux_touched = true;
            if candidate.is_web_enabled() {
                let listen_port = effective_listen_port(candidate);
                let active_secrets = candidate.active_secrets(now_unix_secs);
                if let Err(raw) =
                    runtime.start_mux(listen_port, &candidate.endpoints, &active_secrets)
                {
                    let cause = self.redact(&raw, &secret_scope);
                    let (rollback_errors, entered_recovery) = self.rollback_partial_effects(
                        &staged,
                        RollbackContext {
                            prior_runtime,
                            effects,
                            now_unix_secs,
                        },
                        runtime,
                        firewall,
                    );
                    return Err(CandidateError::MuxApply {
                        cause,
                        rollback_errors,
                        entered_recovery,
                    });
                }
                let after_mux = runtime.capture_running_state();
                if !after_mux.mux_running || after_mux.mux_port != Some(listen_port) {
                    let cause = format!("мультиплексор веб-прокси не готов на порту {listen_port}");
                    let (rollback_errors, entered_recovery) = self.rollback_partial_effects(
                        &staged,
                        RollbackContext {
                            prior_runtime,
                            effects,
                            now_unix_secs,
                        },
                        runtime,
                        firewall,
                    );
                    return Err(CandidateError::ReadinessFailed {
                        cause,
                        rollback_errors,
                        entered_recovery,
                    });
                }
            } else if let Err(raw) = runtime.stop_mux() {
                let cause = self.redact(&raw, &secret_scope);
                let (rollback_errors, entered_recovery) = self.rollback_partial_effects(
                    &staged,
                    RollbackContext {
                        prior_runtime,
                        effects,
                        now_unix_secs,
                    },
                    runtime,
                    firewall,
                );
                return Err(CandidateError::MuxApply {
                    cause,
                    rollback_errors,
                    entered_recovery,
                });
            }
        } else {
            // Остановка в обратном порядке: mux -> tproxy -> mtg (`B42`).
            effects.mux_touched = true;
            if let Err(raw) = runtime.stop_mux() {
                let cause = self.redact(&raw, &secret_scope);
                let (rollback_errors, entered_recovery) = self.rollback_partial_effects(
                    &staged,
                    RollbackContext {
                        prior_runtime,
                        effects,
                        now_unix_secs,
                    },
                    runtime,
                    firewall,
                );
                return Err(CandidateError::MuxApply {
                    cause,
                    rollback_errors,
                    entered_recovery,
                });
            }

            effects.tproxy_touched = true;
            if let Err(raw) = runtime.stop_tproxy() {
                let cause = self.redact(&raw, &secret_scope);
                let (rollback_errors, entered_recovery) = self.rollback_partial_effects(
                    &staged,
                    RollbackContext {
                        prior_runtime,
                        effects,
                        now_unix_secs,
                    },
                    runtime,
                    firewall,
                );
                return Err(CandidateError::WorkersApply {
                    cause,
                    rollback_errors,
                    entered_recovery,
                });
            }

            effects.mtg_touched = true;
            if let Err(raw) = runtime.stop_mtg() {
                let cause = self.redact(&raw, &secret_scope);
                let (rollback_errors, entered_recovery) = self.rollback_partial_effects(
                    &staged,
                    RollbackContext {
                        prior_runtime,
                        effects,
                        now_unix_secs,
                    },
                    runtime,
                    firewall,
                );
                return Err(CandidateError::WorkersApply {
                    cause,
                    rollback_errors,
                    entered_recovery,
                });
            }
        }

        // Шаг 3: Синхронизация WAN-файрвола (`B44`, `B50`, `B51`).
        let (target_port, target_enabled) = desired_direct_wan_target(candidate);
        effects.wan_synced = true;
        let (wan_outcome, new_wan_error) =
            match firewall.sync_direct_wan(target_port, target_enabled) {
                Ok(outcome) => (Some(outcome), None),
                Err(fw_err) if staged.opens_wan_anew => {
                    let sanitized_fw = sanitize_wan_firewall_error(
                        fw_err,
                        &secret_scope,
                        Some(&self.options.dummy_secret),
                    );
                    let (rollback_errors, entered_recovery) = self.rollback_partial_effects(
                        &staged,
                        RollbackContext {
                            prior_runtime,
                            effects,
                            now_unix_secs,
                        },
                        runtime,
                        firewall,
                    );
                    return Err(CandidateError::WanFirewallOpen {
                        port: target_port,
                        cause: Box::new(sanitized_fw),
                        rollback_errors,
                        entered_recovery,
                    });
                }
                Err(fw_err) => {
                    let sanitized = self.redact(&fw_err.to_string(), &secret_scope);
                    (None, Some(sanitized))
                }
            };

        // Шаг 4: Атомарная запись канонической конфигурации (`B12`, `MODULES.md §5`).
        if let Err(raw) = runtime.persist_config(candidate) {
            let cause = self.redact(&raw, &secret_scope);
            let (rollback_errors, entered_recovery) = self.rollback_partial_effects(
                &staged,
                RollbackContext {
                    prior_runtime,
                    effects,
                    now_unix_secs,
                },
                runtime,
                firewall,
            );
            return Err(CandidateError::PersistFailed {
                cause,
                rollback_errors,
                entered_recovery,
            });
        }
        effects.config_persisted = true;

        // Шаг 5: Фиксация в памяти.
        self.active_config = staged.candidate_config.clone();
        self.generation = self.generation.saturating_add(1);
        self.direct_wan_error = new_wan_error.clone();
        self.last_observed_runtime = runtime.capture_running_state();
        self.suspended_for_egress = false;
        self.blocked_dependency = None;
        if self.active_config.enabled {
            self.last_bound_upstreams = staged.mtproto_config.enabled_upstreams.clone();
        } else {
            self.last_bound_upstreams.clear();
            self.last_bound_tunnels.clear();
            self.last_bound_ifaces.clear();
        }

        staged.phase = CandidateStagePhase::Committed {
            committed_generation: self.generation,
        };
        staged.prior_runtime = Some(prior_runtime);
        staged.committed_effects = effects;

        let report = CandidateApplyReport {
            tx_id: staged.tx_id.clone(),
            generation: self.generation,
            already_committed: false,
            wan_outcome,
            direct_wan_error: new_wan_error,
            runtime_state: self.last_observed_runtime,
            desired_ingress_routes: staged.desired_ingress_routes.clone(),
        };
        self.staged = Some(staged);
        Ok(report)
    }

    /// Этап 3а (`RollbackPrepared`): откатывает подготовленного или только что зафиксированного
    /// кандидата с восстановлением прежней конфигурации, артефактов, исполнителей (без запуска
    /// ранее остановленных) и WAN-файрвола (`B12`, `B13`, `B80`, `B86`).
    pub fn rollback_staged<R, FW>(
        &mut self,
        handle: &CandidateHandle,
        runtime: &mut R,
        firewall: &mut FW,
        now_unix_secs: i64,
    ) -> Result<RollbackReport, CandidateError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
    {
        // Проверяем соответствие дескриптора и свежесть поколения.
        {
            let staged = self.require_matching_staged(handle)?;
            match staged.phase {
                CandidateStagePhase::Prepared => {
                    if staged.base_generation != self.generation {
                        return Err(CandidateError::StaleOperation {
                            tx_id: handle.tx_id.clone(),
                            reason: format!(
                                "кандидат подготовлен на поколении {}, текущее поколение {}",
                                staged.base_generation, self.generation
                            ),
                        });
                    }
                }
                CandidateStagePhase::Committed {
                    committed_generation,
                } => {
                    if committed_generation != self.generation {
                        return Err(CandidateError::StaleOperation {
                            tx_id: handle.tx_id.clone(),
                            reason: format!(
                                "откат транзакции поколения {committed_generation} невозможен поверх поколения {}",
                                self.generation
                            ),
                        });
                    }
                }
            }
        }

        let Some(staged) = self.staged.take() else {
            return Err(CandidateError::StaleOperation {
                tx_id: handle.tx_id.clone(),
                reason: "активная подготовленная транзакция отсутствует".to_owned(),
            });
        };
        let tx_id = staged.tx_id.clone();

        // Подготовленный, но не применённый кандидат: побочных эффектов не было.
        if matches!(staged.phase, CandidateStagePhase::Prepared) {
            self.last_observed_runtime = runtime.capture_running_state();
            return Ok(RollbackReport {
                tx_id,
                generation: self.generation,
                rolled_back_effects: PartialEffects::default(),
                direct_wan_error: self.direct_wan_error.clone(),
                runtime_state: self.last_observed_runtime,
            });
        }

        let prior_runtime = staged
            .prior_runtime
            .unwrap_or_else(|| runtime.capture_running_state());
        let effects = staged.committed_effects;

        let (rollback_errors, entered_recovery) = self.rollback_partial_effects(
            &staged,
            RollbackContext {
                prior_runtime,
                effects,
                now_unix_secs,
            },
            runtime,
            firewall,
        );

        // При откате уже зафиксированной операции увеличиваем поколение, чтобы прежний
        // дескриптор гарантированно стал устаревшим.
        self.active_config = staged.old_config;
        self.generation = self.generation.saturating_add(1);

        if entered_recovery || !rollback_errors.is_empty() {
            return Err(CandidateError::RollbackFailed {
                tx_id,
                details: rollback_errors.join("; "),
            });
        }

        Ok(RollbackReport {
            tx_id,
            generation: self.generation,
            rolled_back_effects: effects,
            direct_wan_error: self.direct_wan_error.clone(),
            runtime_state: self.last_observed_runtime,
        })
    }

    /// Этап 3б (`FinalizePrepared`): завершает зафиксированного кандидата и освобождает слот
    /// для новых операций (`service_candidate.go:587-605`).
    pub fn finalize_staged(&mut self, handle: &CandidateHandle) -> Result<(), CandidateError> {
        let staged = self.require_matching_staged(handle)?;
        match staged.phase {
            CandidateStagePhase::Prepared => Err(CandidateError::NotCommitted {
                tx_id: handle.tx_id.clone(),
            }),
            CandidateStagePhase::Committed {
                committed_generation,
            } => {
                if committed_generation != self.generation {
                    return Err(CandidateError::StaleOperation {
                        tx_id: handle.tx_id.clone(),
                        reason: format!(
                            "поколение изменилось ({committed_generation} -> {})",
                            self.generation
                        ),
                    });
                }
                self.staged = None;
                Ok(())
            }
        }
    }

    /// Полный одношаговый цикл применения кандидата: подготовка → коммит → финализация.
    ///
    /// При отказе на любом шаге все частичные эффекты откатываются, а слот кандидата очищается.
    pub fn apply_candidate<R, FW>(
        &mut self,
        tx_id: &str,
        candidate: TelegramConfig,
        runtime: &mut R,
        firewall: &mut FW,
        now_unix_secs: i64,
    ) -> Result<CandidateApplyReport, CandidateError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
    {
        let handle = self.stage_candidate(tx_id, candidate, runtime, now_unix_secs)?;
        let report = self.commit_staged(&handle, runtime, firewall, now_unix_secs)?;
        self.finalize_staged(&handle)?;
        Ok(report)
    }

    /// Применяет патч конфигурации через существующий [`apply_config_patch`] и полный цикл кандидата.
    pub fn apply_patch<R, FW>(
        &mut self,
        tx_id: &str,
        patch: ConfigPatch,
        runtime: &mut R,
        firewall: &mut FW,
        now_unix_secs: i64,
    ) -> Result<CandidateApplyReport, CandidateError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
    {
        self.ensure_not_in_recovery()?;
        self.ensure_no_active_stage()?;

        let next = apply_config_patch(
            &self.active_config,
            patch,
            &self.options.port_policy,
            now_unix_secs,
        )
        .map_err(|e| CandidateError::Config(Box::new(e)))?;

        self.apply_candidate(tx_id, next, runtime, firewall, now_unix_secs)
    }

    /// Включает сервис (`enabled = true`) с проверкой прямого порта и полным откатом при сбое (`B6`, `B14`, `B50`).
    pub fn start<R, FW>(
        &mut self,
        tx_id: &str,
        runtime: &mut R,
        firewall: &mut FW,
        now_unix_secs: i64,
    ) -> Result<CandidateApplyReport, CandidateError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
    {
        self.ensure_not_in_recovery()?;
        let mut next = self.active_config.snapshot_copy();
        next.enabled = true;
        self.apply_candidate(tx_id, next, runtime, firewall, now_unix_secs)
    }

    /// Выключает сервис (`enabled = false`), останавливает исполнителей и снимает WAN-правило (`B7`, `B14`, `B44`, `B51`).
    pub fn stop<R, FW>(
        &mut self,
        tx_id: &str,
        runtime: &mut R,
        firewall: &mut FW,
        now_unix_secs: i64,
    ) -> Result<CandidateApplyReport, CandidateError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
    {
        self.ensure_not_in_recovery()?;
        let mut next = self.active_config.snapshot_copy();
        next.enabled = false;
        self.apply_candidate(tx_id, next, runtime, firewall, now_unix_secs)
    }

    /// Перезапускает активных исполнителей и неблокирующе сверяет WAN-файрвол (`service.go:1664-1681`).
    pub fn restart<R, FW>(
        &mut self,
        runtime: &mut R,
        firewall: &mut FW,
        now_unix_secs: i64,
    ) -> Result<CandidateApplyReport, CandidateError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
    {
        self.ensure_not_in_recovery()?;
        self.ensure_no_active_stage()?;

        let cfg = self.active_config.snapshot_copy();
        let secret_scope = [&cfg];

        if !cfg.enabled {
            let _ = runtime.stop_mux();
            let _ = runtime.stop_tproxy();
            let _ = runtime.stop_mtg();
        } else {
            let mtproto = render_mtproto_config(&cfg, &self.options.dummy_secret, now_unix_secs)
                .map_err(|e| CandidateError::Config(Box::new(e)))?;
            let artifacts = render_web_artifacts_for_config(&cfg, None, &self.options, now_unix_secs)?;
            if cfg.is_web_enabled() {
                validate_rendered_web_artifacts(
                    &artifacts,
                    runtime,
                    &secret_scope,
                    &self.options.dummy_secret,
                )?;
                if let Err(raw) = runtime.apply_web_artifacts(&artifacts) {
                    return Err(CandidateError::ArtifactsApply {
                        cause: self.redact(&raw, &secret_scope),
                        rollback_errors: Vec::new(),
                        entered_recovery: false,
                    });
                }
            }
            if let Err(raw) = runtime.apply_mtg(&cfg, &mtproto) {
                self.last_observed_runtime = runtime.capture_running_state();
                return Err(CandidateError::WorkersApply {
                    cause: self.redact(&raw, &secret_scope),
                    rollback_errors: Vec::new(),
                    entered_recovery: false,
                });
            }
            if let Err(raw) = runtime.apply_tproxy(&cfg, &artifacts, cfg.is_web_enabled()) {
                self.last_observed_runtime = runtime.capture_running_state();
                return Err(CandidateError::WorkersApply {
                    cause: self.redact(&raw, &secret_scope),
                    rollback_errors: Vec::new(),
                    entered_recovery: false,
                });
            }
            if cfg.is_web_enabled() {
                let port = effective_listen_port(&cfg);
                let active_secrets = cfg.active_secrets(now_unix_secs);
                if let Err(raw) = runtime.start_mux(port, &cfg.endpoints, &active_secrets) {
                    self.last_observed_runtime = runtime.capture_running_state();
                    return Err(CandidateError::MuxApply {
                        cause: self.redact(&raw, &secret_scope),
                        rollback_errors: Vec::new(),
                        entered_recovery: false,
                    });
                }
            }
        }

        let wan_report = reconcile_direct_wan(&cfg, firewall);
        let sanitized_wan_err = wan_report
            .direct_wan_error
            .as_deref()
            .map(|e| self.redact(e, &secret_scope));
        self.direct_wan_error = sanitized_wan_err;
        self.last_observed_runtime = runtime.capture_running_state();

        Ok(CandidateApplyReport {
            tx_id: "restart".to_owned(),
            generation: self.generation,
            already_committed: false,
            wan_outcome: wan_report.wan_outcome,
            direct_wan_error: self.direct_wan_error.clone(),
            runtime_state: self.last_observed_runtime,
            desired_ingress_routes: desired_ingress_route_claims(&cfg),
        })
    }

    /// Применяет правку пользователей или секретов (`create_user`, `update_user`, `delete_user`,
    /// `rotate_secret`, `revoke_legacy`) строго к уже работающим исполнителям (`B7`, `B19`–`B22`, `B34`, `B51`).
    ///
    /// - Не проверяет доступность исходящего интерфейса (`B21`, `B34`).
    /// - Не запускает остановленных исполнителей (`B21`).
    /// - Если работающий исполнитель отверг обновлённые секреты, он немедленно останавливается,
    ///   чтобы не продолжать принимать отозванный секрет, а соседний исполнитель продолжает работу (`B22`).
    pub fn apply_user_edit<R, FW>(
        &mut self,
        mut next_config: TelegramConfig,
        runtime: &mut R,
        firewall: &mut FW,
        now_unix_secs: i64,
    ) -> Result<UserEditReport, CandidateError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
    {
        self.ensure_not_in_recovery()?;
        self.ensure_no_active_stage()?;

        reconcile_expired_legacy(&mut next_config, now_unix_secs);
        let old_config = self.active_config.snapshot_copy();
        let secret_scope = [&old_config, &next_config];

        let mtproto = render_mtproto_config(&next_config, &self.options.dummy_secret, now_unix_secs)
            .map_err(|e| CandidateError::Config(Box::new(e)))?;
        let old_artifacts =
            render_web_artifacts_for_config(&old_config, None, &self.options, now_unix_secs)?;
        let next_artifacts = render_web_artifacts_for_config(
            &next_config,
            Some(&old_artifacts),
            &self.options,
            now_unix_secs,
        )?;
        let web_artifacts_changed = old_artifacts.endpoints != next_artifacts.endpoints
            || !next_artifacts.obsolete_file_names.is_empty();

        // Сохраняем каноническую конфигурацию и обновляем производные файлы профилей.
        if let Err(raw) = runtime.persist_config(&next_config) {
            return Err(CandidateError::PersistFailed {
                cause: self.redact(&raw, &secret_scope),
                rollback_errors: Vec::new(),
                entered_recovery: false,
            });
        }
        if let Err(raw) = runtime.apply_web_artifacts(&next_artifacts) {
            let cause = self.redact(&raw, &secret_scope);
            let mut rollback_errors = Vec::new();
            if let Err(rb_cfg) = runtime.persist_config(&old_config) {
                rollback_errors.push(format!(
                    "откат конфигурации: {}",
                    self.redact(&rb_cfg, &secret_scope)
                ));
            }
            if let Err(rb_art) = runtime.restore_web_artifacts(&old_artifacts) {
                rollback_errors.push(format!(
                    "откат артефактов: {}",
                    self.redact(&rb_art, &secret_scope)
                ));
            }
            let entered_recovery = !rollback_errors.is_empty();
            if entered_recovery {
                self.enter_recovery(
                    &rollback_errors.join("; "),
                    &secret_scope,
                    Some(LastGoodSnapshot {
                        config: old_config.snapshot_copy(),
                        artifacts: old_artifacts,
                    }),
                );
            }
            return Err(CandidateError::ArtifactsApply {
                cause,
                rollback_errors,
                entered_recovery,
            });
        }

        let prior = runtime.capture_running_state();
        let mut stopped_rejecting = Vec::new();
        let mut warnings = Vec::new();

        // Применяем правку ТОЛЬКО к уже работающим исполнителям; отвергшего — немедленно гасим (`B22`).
        if prior.mtg_running()
            && let Err(raw) = runtime.apply_mtg(&next_config, &mtproto)
        {
            warnings.push(format!("mtg: {}", self.redact(&raw, &secret_scope)));
            stopped_rejecting.push("mtg");
            if let Err(stop_err) = runtime.stop_mtg() {
                warnings.push(format!(
                    "остановка mtg: {}",
                    self.redact(&stop_err, &secret_scope)
                ));
            }
        }

        if prior.web_running()
            && let Err(raw) =
                runtime.apply_tproxy(&next_config, &next_artifacts, web_artifacts_changed)
        {
            warnings.push(format!("tproxy: {}", self.redact(&raw, &secret_scope)));
            stopped_rejecting.push("tproxy");
            if let Err(stop_err) = runtime.stop_tproxy() {
                warnings.push(format!(
                    "остановка tproxy: {}",
                    self.redact(&stop_err, &secret_scope)
                ));
            }
        }

        if prior.mux_running {
            let port = prior
                .mux_port
                .unwrap_or_else(|| effective_listen_port(&next_config));
            let active_secrets = next_config.active_secrets(now_unix_secs);
            if let Err(raw) = runtime.start_mux(port, &next_config.endpoints, &active_secrets) {
                warnings.push(format!("mux: {}", self.redact(&raw, &secret_scope)));
                stopped_rejecting.push("mux");
                if let Err(stop_err) = runtime.stop_mux() {
                    warnings.push(format!(
                        "остановка mux: {}",
                        self.redact(&stop_err, &secret_scope)
                    ));
                }
            }
        }

        // Неблокирующая сверка WAN-файрвола (`B51`).
        let wan_report = reconcile_direct_wan(&next_config, firewall);
        let sanitized_wan_err = wan_report
            .direct_wan_error
            .as_deref()
            .map(|e| self.redact(e, &secret_scope));
        self.direct_wan_error = sanitized_wan_err;

        self.active_config = next_config;
        self.generation = self.generation.saturating_add(1);
        self.last_observed_runtime = runtime.capture_running_state();

        Ok(UserEditReport {
            generation: self.generation,
            stopped_rejecting_workers: stopped_rejecting,
            runtime_warnings: warnings,
            direct_wan_error: self.direct_wan_error.clone(),
            runtime_state: self.last_observed_runtime,
        })
    }

    /// Идемпотентная стартовая сходимость из сохранённой конфигурации без продолжения «с места падения»
    /// (`B42`, `B43`, `B44`, `B51`, `B86`, `B106`, `B107`, `MODULES.md §4`).
    pub fn converge_on_start<R, FW>(
        &mut self,
        runtime: &mut R,
        firewall: &mut FW,
        now_unix_secs: i64,
    ) -> Result<StartConvergenceReport, CandidateError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
    {
        let prev_config = self.active_config.snapshot_copy();
        let loaded = match runtime.load_last_good_config() {
            Ok(cfg) => cfg,
            Err(raw) => {
                let reason = self.redact(&raw, &[&prev_config]);
                let _ = runtime.stop_mux();
                let _ = runtime.stop_tproxy();
                let _ = runtime.stop_mtg();
                self.last_observed_runtime = runtime.capture_running_state();
                self.enter_recovery(&reason, &[&prev_config], None);
                return Err(CandidateError::StartupConfigLoad { reason });
            }
        };

        let secret_scope = [&prev_config, &loaded];
        if loaded.schema > CURRENT_SCHEMA_VERSION {
            let reason = format!(
                "неподдерживаемая версия схемы {} (поддерживается {})",
                loaded.schema, CURRENT_SCHEMA_VERSION
            );
            let _ = runtime.stop_mux();
            let _ = runtime.stop_tproxy();
            let _ = runtime.stop_mtg();
            self.last_observed_runtime = runtime.capture_running_state();
            self.enter_recovery(&reason, &secret_scope, None);
            return Err(CandidateError::StartupConfigLoad { reason });
        }

        if let Err(err) = validate_upstreams(&loaded.upstreams) {
            let reason = self.redact(&err.to_string(), &secret_scope);
            let _ = runtime.stop_mux();
            let _ = runtime.stop_tproxy();
            let _ = runtime.stop_mtg();
            self.last_observed_runtime = runtime.capture_running_state();
            self.enter_recovery(&reason, &secret_scope, None);
            return Err(CandidateError::StartupConfigLoad { reason });
        }

        if let Err(err) = validate_ports_and_upstreams(&loaded) {
            let reason = self.redact(&err.to_string(), &secret_scope);
            let _ = runtime.stop_mux();
            let _ = runtime.stop_tproxy();
            let _ = runtime.stop_mtg();
            self.last_observed_runtime = runtime.capture_running_state();
            self.enter_recovery(&reason, &secret_scope, None);
            return Err(CandidateError::StartupConfigLoad { reason });
        }

        self.active_config = loaded;
        self.recovery_required = false;
        self.last_recovery_error = None;
        self.last_good_snapshot = None;
        self.staged = None;

        self.converge_active_config_runtime(runtime, firewall, now_unix_secs)
    }

    /// Недеструктивное восстановление последнего рабочего состояния (`RetryRecovery`, `B88`, `B89`).
    ///
    /// - Если загрузка или проверка последней рабочей конфигурации не удалась, работающие
    ///   локальные исполнители НЕ останавливаются, а флаг `recovery_required` сохраняется
    ///   с обновлённой (очищенной от секретов) причиной (`B89`).
    /// - При успехе сохраняются все пользователи и секреты, снимается `recovery_required`,
    ///   и исполнители с WAN-файрволом приводятся к восстановленной конфигурации (`B88`).
    pub fn recover_last_good<R, FW>(
        &mut self,
        runtime: &mut R,
        firewall: &mut FW,
        now_unix_secs: i64,
    ) -> Result<RecoveryReport, CandidateError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
    {
        if !self.recovery_required {
            self.last_observed_runtime = runtime.capture_running_state();
            return Ok(RecoveryReport {
                was_in_recovery: false,
                generation: self.generation,
                wan_outcome: None,
                direct_wan_error: self.direct_wan_error.clone(),
                runtime_state: self.last_observed_runtime,
            });
        }

        // Фаза 1: строгая загрузка и проверка БЕЗ остановки работающих исполнителей (`B89`).
        let prev_config = self.active_config.snapshot_copy();
        let snap_config = self
            .last_good_snapshot
            .as_ref()
            .map(|s| s.config.snapshot_copy());
        let snap_artifacts = self
            .last_good_snapshot
            .as_ref()
            .map(|s| s.artifacts.clone());

        let mut pre_load_scope: Vec<&TelegramConfig> = vec![&prev_config];
        if let Some(ref sc) = snap_config {
            pre_load_scope.push(sc);
        }

        let loaded = match runtime.load_last_good_config() {
            Ok(cfg) => cfg,
            Err(raw) => {
                let reason = format!(
                    "загрузка конфигурации: {}",
                    self.redact(&raw, &pre_load_scope)
                );
                self.last_recovery_error = Some(reason.clone());
                self.last_observed_runtime = runtime.capture_running_state();
                return Err(CandidateError::RecoveryRequired { reason });
            }
        };

        let mut secret_scope: Vec<&TelegramConfig> = vec![&prev_config, &loaded];
        if let Some(ref sc) = snap_config {
            secret_scope.push(sc);
        }
        if loaded.schema > CURRENT_SCHEMA_VERSION {
            let reason = format!(
                "неподдерживаемая версия схемы {} (поддерживается {})",
                loaded.schema, CURRENT_SCHEMA_VERSION
            );
            self.last_recovery_error = Some(reason.clone());
            self.last_observed_runtime = runtime.capture_running_state();
            return Err(CandidateError::RecoveryRequired { reason });
        }
        if let Err(err) = validate_upstreams(&loaded.upstreams) {
            let reason = self.redact(&err.to_string(), &secret_scope);
            self.last_recovery_error = Some(reason.clone());
            self.last_observed_runtime = runtime.capture_running_state();
            return Err(CandidateError::RecoveryRequired { reason });
        }
        if let Err(err) = validate_ports_and_upstreams(&loaded) {
            let reason = self.redact(&err.to_string(), &secret_scope);
            self.last_recovery_error = Some(reason.clone());
            self.last_observed_runtime = runtime.capture_running_state();
            return Err(CandidateError::RecoveryRequired { reason });
        }

        let mtproto = match render_mtproto_config(&loaded, &self.options.dummy_secret, now_unix_secs)
        {
            Ok(m) => m,
            Err(err) => {
                let reason = self.redact(&err.to_string(), &secret_scope);
                self.last_recovery_error = Some(reason.clone());
                self.last_observed_runtime = runtime.capture_running_state();
                return Err(CandidateError::RecoveryRequired { reason });
            }
        };
        let artifacts = match render_web_artifacts_for_config(
            &loaded,
            None,
            &self.options,
            now_unix_secs,
        ) {
            Ok(a) => a,
            Err(err) => {
                let reason = self.redact(&err.to_string(), &secret_scope);
                self.last_recovery_error = Some(reason.clone());
                self.last_observed_runtime = runtime.capture_running_state();
                return Err(CandidateError::RecoveryRequired { reason });
            }
        };
        if loaded.is_web_enabled()
            && let Err(err) = validate_rendered_web_artifacts(
                &artifacts,
                runtime,
                &secret_scope,
                &self.options.dummy_secret,
            )
        {
            let reason = self.redact(&err.to_string(), &secret_scope);
            self.last_recovery_error = Some(reason.clone());
            self.last_observed_runtime = runtime.capture_running_state();
            return Err(CandidateError::RecoveryRequired { reason });
        }

        // При восстановлении артефактов при сбое ещё не выходим из recovery и не гасим воркеров.
        if loaded.is_web_enabled() {
            if let Err(raw) = runtime.apply_web_artifacts(&artifacts) {
                let reason = format!(
                    "восстановление артефактов: {}",
                    self.redact(&raw, &secret_scope)
                );
                self.last_recovery_error = Some(reason.clone());
                self.last_observed_runtime = runtime.capture_running_state();
                return Err(CandidateError::RecoveryRequired { reason });
            }
        } else if !loaded.enabled
            && let Some(ref prev_artifacts) = snap_artifacts
            && let Err(raw) = runtime.restore_web_artifacts(prev_artifacts)
        {
            let reason = format!(
                "восстановление прежних артефактов: {}",
                self.redact(&raw, &secret_scope)
            );
            self.last_recovery_error = Some(reason.clone());
            self.last_observed_runtime = runtime.capture_running_state();
            return Err(CandidateError::RecoveryRequired { reason });
        }

        // Фаза 2: данные и артефакты проверены и приведены в порядок — снимаем recovery и
        // приводим исполнителей и WAN-файрвол к восстановленной конфигурации (`service.go:746-760`).
        self.active_config = loaded;
        self.recovery_required = false;
        self.last_recovery_error = None;
        self.last_good_snapshot = None;
        self.staged = None;

        let conv = self.converge_active_config_with_precomputed(
            &mtproto,
            &artifacts,
            runtime,
            firewall,
            now_unix_secs,
        )?;

        Ok(RecoveryReport {
            was_in_recovery: true,
            generation: conv.generation,
            wan_outcome: conv.wan_outcome,
            direct_wan_error: conv.direct_wan_error,
            runtime_state: conv.runtime_state,
        })
    }

    /// Событийная или явная сверка WAN-файрвола без таймеров (`B51`, `Q4`).
    ///
    /// В состоянии `recovery_required` WAN-файрвол не затрагивается (`B51`).
    pub fn reconcile_wan_on_event<FW: WanFirewallSync>(
        &mut self,
        firewall: &mut FW,
    ) -> Result<DirectPortTransitionReport, CandidateError> {
        if self.recovery_required {
            return Ok(DirectPortTransitionReport {
                wan_outcome: None,
                direct_wan_error: self.direct_wan_error.clone(),
            });
        }
        let report = reconcile_direct_wan(&self.active_config, firewall);
        let sanitized_err = report
            .direct_wan_error
            .as_deref()
            .map(|e| self.redact(e, &[&self.active_config]));
        self.direct_wan_error = sanitized_err.clone();
        Ok(DirectPortTransitionReport {
            wan_outcome: report.wan_outcome,
            direct_wan_error: sanitized_err,
        })
    }

    /// Мягкая остановка локальных исполнителей (`SIGTERM`) без изменения `active_config.enabled`
    /// и без снятия WAN-хука (`B108`, идемпотентна).
    pub fn shutdown_runtime<R: TelegramRuntimeActions>(
        &mut self,
        runtime: &mut R,
    ) -> Result<RuntimeRunningState, CandidateError> {
        let mut errs = Vec::new();
        if let Err(raw) = runtime.stop_mux() {
            errs.push(self.redact(&raw, &[&self.active_config]));
        }
        if let Err(raw) = runtime.stop_tproxy() {
            errs.push(self.redact(&raw, &[&self.active_config]));
        }
        if let Err(raw) = runtime.stop_mtg() {
            errs.push(self.redact(&raw, &[&self.active_config]));
        }
        self.last_observed_runtime = runtime.capture_running_state();
        if !errs.is_empty() {
            return Err(CandidateError::WorkersApply {
                cause: errs.join("; "),
                rollback_errors: Vec::new(),
                entered_recovery: false,
            });
        }
        Ok(self.last_observed_runtime)
    }

    /// Фабричный сброс модуля: останавливает всех исполнителей, очищает артефакты,
    /// снимает WAN-файрвол, создаёт чистые настройки по умолчанию с новым секретом и
    /// снимает `recovery_required` (`B92`, `B109`).
    pub fn factory_reset<R, FW, E>(
        &mut self,
        runtime: &mut R,
        firewall: &mut FW,
        entropy: &mut E,
    ) -> Result<FactoryResetReport, CandidateError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
        E: EntropySource,
    {
        let prev_cfg = self.active_config.snapshot_copy();
        let mut warnings = Vec::new();

        if let Err(raw) = runtime.stop_mux() {
            warnings.push(format!("stop mux: {}", self.redact(&raw, &[&prev_cfg])));
        }
        if let Err(raw) = runtime.stop_tproxy() {
            warnings.push(format!("stop tproxy: {}", self.redact(&raw, &[&prev_cfg])));
        }
        if let Err(raw) = runtime.stop_mtg() {
            warnings.push(format!("stop mtg: {}", self.redact(&raw, &[&prev_cfg])));
        }
        if let Err(raw) = runtime.clear_web_artifacts() {
            warnings.push(format!(
                "clear artifacts: {}",
                self.redact(&raw, &[&prev_cfg])
            ));
        }

        let secret_bytes = entropy
            .next_secret_bytes()
            .map_err(|reason| CandidateError::EntropyFailed {
                reason: self.redact(&reason, &[&prev_cfg]),
            })?;
        let fresh_secret = MtProtoSecret::from_bytes(secret_bytes);
        let default_cfg = default_reset_config(Some(fresh_secret));

        let secret_scope = [&prev_cfg, &default_cfg];
        if let Err(raw) = runtime.persist_config(&default_cfg) {
            return Err(CandidateError::PersistFailed {
                cause: self.redact(&raw, &secret_scope),
                rollback_errors: Vec::new(),
                entered_recovery: false,
            });
        }

        let wan_err = teardown_direct_wan(firewall)
            .err()
            .map(|e| self.redact(&e.to_string(), &secret_scope));

        self.active_config = default_cfg;
        self.generation = self.generation.saturating_add(1);
        self.staged = None;
        self.recovery_required = false;
        self.last_recovery_error = None;
        self.last_good_snapshot = None;
        self.direct_wan_error = wan_err.clone();
        self.last_observed_runtime = runtime.capture_running_state();
        self.last_upstream_status = UpstreamHealthStatus::Ok;
        self.last_bound_upstreams.clear();
        self.last_bound_tunnels.clear();
        self.last_bound_ifaces.clear();
        self.suspended_for_egress = false;
        self.blocked_dependency = None;
        self.published_ingress_routes.clear();

        Ok(FactoryResetReport {
            generation: self.generation,
            warnings,
            direct_wan_error: wan_err,
            runtime_state: self.last_observed_runtime,
        })
    }

    fn converge_active_config_runtime<R, FW>(
        &mut self,
        runtime: &mut R,
        firewall: &mut FW,
        now_unix_secs: i64,
    ) -> Result<StartConvergenceReport, CandidateError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
    {
        let cfg = self.active_config.snapshot_copy();
        let secret_scope = [&cfg];

        if !cfg.enabled {
            let _ = runtime.stop_mux();
            let _ = runtime.stop_tproxy();
            let _ = runtime.stop_mtg();
            let wan_report = reconcile_direct_wan(&cfg, firewall);
            let sanitized_wan_err = wan_report
                .direct_wan_error
                .as_deref()
                .map(|e| self.redact(e, &secret_scope));
            self.direct_wan_error = sanitized_wan_err;
            self.generation = self.generation.saturating_add(1);
            self.last_observed_runtime = runtime.capture_running_state();
            return Ok(StartConvergenceReport {
                generation: self.generation,
                enabled: false,
                wan_outcome: wan_report.wan_outcome,
                direct_wan_error: self.direct_wan_error.clone(),
                runtime_state: self.last_observed_runtime,
                desired_ingress_routes: Vec::new(),
            });
        }

        let mtproto = render_mtproto_config(&cfg, &self.options.dummy_secret, now_unix_secs)
            .map_err(|e| CandidateError::Config(Box::new(e)))?;
        let artifacts =
            render_web_artifacts_for_config(&cfg, None, &self.options, now_unix_secs)?;
        if cfg.is_web_enabled() {
            validate_rendered_web_artifacts(
                &artifacts,
                runtime,
                &secret_scope,
                &self.options.dummy_secret,
            )?;
            if let Err(raw) = runtime.apply_web_artifacts(&artifacts) {
                return Err(CandidateError::ArtifactsApply {
                    cause: self.redact(&raw, &secret_scope),
                    rollback_errors: Vec::new(),
                    entered_recovery: false,
                });
            }
        }

        self.converge_active_config_with_precomputed(
            &mtproto,
            &artifacts,
            runtime,
            firewall,
            now_unix_secs,
        )
    }

    fn converge_active_config_with_precomputed<R, FW>(
        &mut self,
        mtproto: &RenderedMtProtoConfig,
        artifacts: &StagedWebArtifacts,
        runtime: &mut R,
        firewall: &mut FW,
        now_unix_secs: i64,
    ) -> Result<StartConvergenceReport, CandidateError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
    {
        let cfg = self.active_config.snapshot_copy();
        let secret_scope = [&cfg];

        if !cfg.enabled {
            let _ = runtime.stop_mux();
            let _ = runtime.stop_tproxy();
            let _ = runtime.stop_mtg();
            let wan_report = reconcile_direct_wan(&cfg, firewall);
            let sanitized_wan_err = wan_report
                .direct_wan_error
                .as_deref()
                .map(|e| self.redact(e, &secret_scope));
            self.direct_wan_error = sanitized_wan_err;
            self.generation = self.generation.saturating_add(1);
            self.last_observed_runtime = runtime.capture_running_state();
            return Ok(StartConvergenceReport {
                generation: self.generation,
                enabled: false,
                wan_outcome: wan_report.wan_outcome,
                direct_wan_error: self.direct_wan_error.clone(),
                runtime_state: self.last_observed_runtime,
                desired_ingress_routes: Vec::new(),
            });
        }

        self.bring_up_workers_and_mux(&cfg, mtproto, artifacts, runtime, firewall, now_unix_secs)?;

        let wan_report = reconcile_direct_wan(&cfg, firewall);
        let sanitized_wan_err = wan_report
            .direct_wan_error
            .as_deref()
            .map(|e| self.redact(e, &secret_scope));
        self.direct_wan_error = sanitized_wan_err;
        self.generation = self.generation.saturating_add(1);
        self.last_observed_runtime = runtime.capture_running_state();
        self.last_bound_upstreams = mtproto.enabled_upstreams.clone();
        self.suspended_for_egress = false;
        self.blocked_dependency = None;

        Ok(StartConvergenceReport {
            generation: self.generation,
            enabled: true,
            wan_outcome: wan_report.wan_outcome,
            direct_wan_error: self.direct_wan_error.clone(),
            runtime_state: self.last_observed_runtime,
            desired_ingress_routes: desired_ingress_route_claims(&cfg),
        })
    }

    /// Поднимает локальных исполнителей и мультиплексор в строгом порядке (`B42`, `B43`, `B83`)
    /// с откатом поднятых исполнителей и снятием WAN-правила при сбое (`B107`).
    pub(crate) fn bring_up_workers_and_mux<R, FW>(
        &mut self,
        cfg: &TelegramConfig,
        mtproto: &RenderedMtProtoConfig,
        artifacts: &StagedWebArtifacts,
        runtime: &mut R,
        firewall: &mut FW,
        now_unix_secs: i64,
    ) -> Result<(), CandidateError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
    {
        let secret_scope = [cfg];
        let before = runtime.capture_running_state();

        if let Err(raw) = runtime.apply_mtg(cfg, mtproto) {
            let cause = self.redact(&raw, &secret_scope);
            let rollback_errors = self.stop_all_on_start_failure(runtime, firewall, &secret_scope);
            return Err(CandidateError::WorkersApply {
                cause,
                rollback_errors,
                entered_recovery: false,
            });
        }

        if let Err(raw) = runtime.apply_tproxy(cfg, artifacts, before.web_running()) {
            let cause = self.redact(&raw, &secret_scope);
            let rollback_errors = self.stop_all_on_start_failure(runtime, firewall, &secret_scope);
            return Err(CandidateError::WorkersApply {
                cause,
                rollback_errors,
                entered_recovery: false,
            });
        }

        if let Err(raw) = check_workers_readiness(cfg, runtime) {
            let cause = self.redact(&raw, &secret_scope);
            let rollback_errors = self.stop_all_on_start_failure(runtime, firewall, &secret_scope);
            return Err(CandidateError::ReadinessFailed {
                cause,
                rollback_errors,
                entered_recovery: false,
            });
        }

        if cfg.is_web_enabled() {
            let port = effective_listen_port(cfg);
            let active_secrets = cfg.active_secrets(now_unix_secs);
            if let Err(raw) = runtime.start_mux(port, &cfg.endpoints, &active_secrets) {
                let cause = self.redact(&raw, &secret_scope);
                let rollback_errors =
                    self.stop_all_on_start_failure(runtime, firewall, &secret_scope);
                return Err(CandidateError::MuxApply {
                    cause,
                    rollback_errors,
                    entered_recovery: false,
                });
            }
            let after_mux = runtime.capture_running_state();
            if !after_mux.mux_running || after_mux.mux_port != Some(port) {
                let cause = format!("мультиплексор веб-прокси не готов на порту {port}");
                let rollback_errors =
                    self.stop_all_on_start_failure(runtime, firewall, &secret_scope);
                return Err(CandidateError::ReadinessFailed {
                    cause,
                    rollback_errors,
                    entered_recovery: false,
                });
            }
        } else {
            let _ = runtime.stop_mux();
        }

        Ok(())
    }

    /// Останавливает поднятых исполнителей и снимает WAN-правило при сбое старта (`B107`),
    /// сохраняя `active_config.enabled == true`.
    pub(crate) fn stop_all_on_start_failure<R, FW>(
        &mut self,
        runtime: &mut R,
        firewall: &mut FW,
        secret_scope: &[&TelegramConfig],
    ) -> Vec<String>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
    {
        let mut errs = Vec::new();
        if let Err(raw) = runtime.stop_mux() {
            errs.push(format!("stop mux: {}", self.redact(&raw, secret_scope)));
        }
        if let Err(raw) = runtime.stop_tproxy() {
            errs.push(format!("stop tproxy: {}", self.redact(&raw, secret_scope)));
        }
        if let Err(raw) = runtime.stop_mtg() {
            errs.push(format!("stop mtg: {}", self.redact(&raw, secret_scope)));
        }
        if let Err(fw_err) = teardown_direct_wan(firewall) {
            let sanitized = self.redact(&fw_err.to_string(), secret_scope);
            self.direct_wan_error = Some(sanitized);
        } else {
            self.direct_wan_error = None;
        }
        self.last_observed_runtime = runtime.capture_running_state();
        errs
    }

    /// Откатывает строго затронутые частичные эффекты к `staged.old_config` и `prior_runtime`
    /// (`B12`, `B13`, `B51`, `B80`, `B86`).
    ///
    /// - Не запускает исполнителя, который не работал в `prior_runtime` (`B13`).
    /// - Ошибка восстановления одного исполнителя не мешает восстановлению соседнего (`B13`).
    /// - Если откат завершился с ошибкой, переводит оркестратор в `recovery_required`
    ///   с сохранением `LastGoodSnapshot` (`B86`).
    /// - Всегда обновляет `self.last_observed_runtime` фактическим снимком после отката.
    fn rollback_partial_effects<R, FW>(
        &mut self,
        staged: &StagedCandidate,
        ctx: RollbackContext,
        runtime: &mut R,
        firewall: &mut FW,
    ) -> (Vec<String>, bool)
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
    {
        let prior_runtime = ctx.prior_runtime;
        let effects = ctx.effects;
        let now_unix_secs = ctx.now_unix_secs;
        let old_cfg = &staged.old_config;
        let secret_scope = [old_cfg, &staged.candidate_config];
        let mut errs = Vec::new();

        // 1. Восстановление канонической конфигурации (только если она уже была записана).
        if effects.config_persisted
            && let Err(raw) = runtime.persist_config(old_cfg)
        {
            errs.push(format!(
                "восстановление конфигурации: {}",
                self.redact(&raw, &secret_scope)
            ));
        }

        // 2. Восстановление производных артефактов веб-прокси (`B80`).
        if effects.web_artifacts_applied
            && let Err(raw) = runtime.restore_web_artifacts(&staged.old_artifacts)
        {
            errs.push(format!(
                "восстановление артефактов веб-прокси: {}",
                self.redact(&raw, &secret_scope)
            ));
        }

        // 3. Восстановление MTProto независимо от исхода `tproxy` (`B13`).
        if effects.mtg_touched {
            if prior_runtime.mtg_running() {
                match render_mtproto_config(old_cfg, &self.options.dummy_secret, now_unix_secs) {
                    Ok(prev_mtproto) => {
                        if let Err(raw) = runtime.apply_mtg(old_cfg, &prev_mtproto) {
                            errs.push(format!(
                                "восстановление mtg: {}",
                                self.redact(&raw, &secret_scope)
                            ));
                        }
                    }
                    Err(err) => {
                        errs.push(format!(
                            "подготовка отката mtg: {}",
                            self.redact(&err.to_string(), &secret_scope)
                        ));
                    }
                }
            } else if let Err(raw) = runtime.stop_mtg() {
                errs.push(format!(
                    "остановка mtg при откате: {}",
                    self.redact(&raw, &secret_scope)
                ));
            }
        }

        // 4. Восстановление `tproxy` независимо от исхода MTProto (`B13`).
        if effects.tproxy_touched {
            if prior_runtime.web_running() {
                if let Err(raw) = runtime.apply_tproxy(
                    old_cfg,
                    &staged.old_artifacts,
                    staged.web_artifacts_changed,
                ) {
                    errs.push(format!(
                        "восстановление tproxy: {}",
                        self.redact(&raw, &secret_scope)
                    ));
                }
            } else if let Err(raw) = runtime.stop_tproxy() {
                errs.push(format!(
                    "остановка tproxy при откате: {}",
                    self.redact(&raw, &secret_scope)
                ));
            }
        }

        // 5. Восстановление мультиплексора веб-прокси (`B13`, `B83`).
        if effects.mux_touched {
            if prior_runtime.mux_running {
                let port = prior_runtime
                    .mux_port
                    .unwrap_or_else(|| effective_listen_port(old_cfg));
                let prev_secrets = old_cfg.active_secrets(now_unix_secs);
                if let Err(raw) = runtime.start_mux(port, &old_cfg.endpoints, &prev_secrets) {
                    errs.push(format!(
                        "восстановление mux: {}",
                        self.redact(&raw, &secret_scope)
                    ));
                }
            } else if let Err(raw) = runtime.stop_mux() {
                errs.push(format!(
                    "остановка mux при откате: {}",
                    self.redact(&raw, &secret_scope)
                ));
            }
        }

        // 6. Неблокирующий откат WAN-файрвола к прежней конфигурации (`B51`, `service.go:978-980`).
        if effects.wan_synced {
            let (prev_port, prev_enabled) = desired_direct_wan_target(old_cfg);
            match firewall.sync_direct_wan(prev_port, prev_enabled) {
                Ok(_) => self.direct_wan_error = None,
                Err(fw_err) => {
                    let sanitized = self.redact(&fw_err.to_string(), &secret_scope);
                    self.direct_wan_error = Some(sanitized);
                }
            }
        }

        // 7. Фиксируем точное фактическое состояние исполнителей после отката.
        self.last_observed_runtime = runtime.capture_running_state();

        let entered_recovery = !errs.is_empty();
        if entered_recovery {
            self.enter_recovery(
                &errs.join("; "),
                &secret_scope,
                Some(LastGoodSnapshot {
                    config: old_cfg.snapshot_copy(),
                    artifacts: staged.old_artifacts.clone(),
                }),
            );
        }
        (errs, entered_recovery)
    }

    pub(crate) fn has_active_stage(&self) -> bool {
        self.staged.is_some()
    }

    pub(crate) fn clear_stage(&mut self) {
        self.staged = None;
    }

    pub(crate) fn ensure_not_in_recovery(&self) -> Result<(), CandidateError> {
        if self.recovery_required {
            return Err(CandidateError::RecoveryRequired {
                reason: self
                    .last_recovery_error
                    .clone()
                    .unwrap_or_else(|| "требуется восстановление".to_owned()),
            });
        }
        Ok(())
    }

    pub(crate) fn ensure_no_active_stage(&self) -> Result<(), CandidateError> {
        if let Some(active) = &self.staged {
            return Err(CandidateError::OperationInProgress {
                active_tx_id: active.tx_id.clone(),
            });
        }
        Ok(())
    }

    fn require_matching_staged(
        &self,
        handle: &CandidateHandle,
    ) -> Result<&StagedCandidate, CandidateError> {
        let Some(staged) = &self.staged else {
            return Err(CandidateError::StaleOperation {
                tx_id: handle.tx_id.clone(),
                reason: "активная подготовленная транзакция отсутствует".to_owned(),
            });
        };
        if staged.tx_id != handle.tx_id || staged.base_generation != handle.base_generation {
            return Err(CandidateError::StaleOperation {
                tx_id: handle.tx_id.clone(),
                reason: format!(
                    "ожидалась транзакция '{}' (поколение {}), получена '{}' (поколение {})",
                    staged.tx_id, staged.base_generation, handle.tx_id, handle.base_generation
                ),
            });
        }
        Ok(staged)
    }

    pub(crate) fn enter_recovery(
        &mut self,
        reason: &str,
        configs: &[&TelegramConfig],
        snapshot: Option<LastGoodSnapshot>,
    ) {
        let sanitized = self.redact(reason, configs);
        self.recovery_required = true;
        self.last_recovery_error = Some(sanitized);
        if snapshot.is_some() {
            self.last_good_snapshot = snapshot;
        }
    }

    pub(crate) fn redact(&self, msg: &str, configs: &[&TelegramConfig]) -> String {
        redact_secrets_from_message(msg, configs, Some(&self.options.dummy_secret))
    }
}

/// Нормализует конфигурацию-кандидата без создания новых секретов (`B19`, `B32`, `B33`).
pub(crate) fn normalize_candidate_config(
    current: &TelegramConfig,
    mut candidate: TelegramConfig,
    now_unix_secs: i64,
) -> TelegramConfig {
    if candidate.schema == 0 {
        candidate.schema = CURRENT_SCHEMA_VERSION;
    }
    if candidate.direct_port == 0 {
        candidate.direct_port = DEFAULT_DIRECT_PORT;
    }
    if candidate.listen_port == 0 {
        candidate.listen_port = DEFAULT_LISTEN_PORT;
    }
    if candidate.admin_port == 0 {
        candidate.admin_port = DEFAULT_ADMIN_PORT;
    }
    if candidate.backend.trim().is_empty() {
        candidate.backend = DEFAULT_BACKEND.to_owned();
    } else {
        candidate.backend = candidate.backend.trim().to_owned();
    }
    candidate.public_hostname = candidate.public_hostname.trim().to_owned();
    candidate.direct_host = candidate.direct_host.trim().to_owned();
    candidate.cover_upstream = candidate.cover_upstream.trim().to_owned();
    candidate.tls_domain = candidate.tls_domain.trim().to_owned();

    // B19: если корневой секрет пуст, берём секрет существующего пользователя,
    // но НИКОГДА не генерируем новый секрет при пустом списке пользователей.
    if candidate.secret.is_none()
        && let Some(first_user) = candidate.users.first()
    {
        candidate.secret = Some(first_user.secret.clone());
    }

    // B20, Q4: очистка истёкшего legacy-секрета на моменте изменения без фонового таймера.
    reconcile_expired_legacy(&mut candidate, now_unix_secs);

    // B3: вывод сетевого профиля верхнего уровня, если он не задан явно.
    if candidate.network_preset.is_none() && candidate.scenario.includes_web() {
        let mut is_cdn = !candidate.carrier_mode.is_websocket();
        if let Some(ep0) = candidate.endpoints.first() {
            if ep0.is_cdn
                || matches!(
                    ep0.preset,
                    Some(NetworkPreset::CdnKeenDns | NetworkPreset::CdnStatic)
                )
            {
                is_cdn = true;
            } else if matches!(
                ep0.preset,
                Some(NetworkPreset::KeenDns | NetworkPreset::StaticIp)
            ) || ep0.carrier_mode.is_some_and(CarrierMode::is_websocket)
            {
                is_cdn = false;
            }
        }
        let probe_ep = WebProxyEndpoint {
            id: "probe".to_owned(),
            hostname: candidate.public_hostname.clone(),
            listen_port: DEFAULT_ENDPOINT_LISTEN_PORT,
            admin_port: DEFAULT_ADMIN_PORT,
            description: String::new(),
            preset: None,
            carrier_mode: None,
            is_cdn,
            enabled: true,
            external_backend: false,
            public_upstream: String::new(),
            base_path: String::new(),
        };
        candidate.network_preset = Some(infer_endpoint_preset(&probe_ep, &candidate));
    }

    // Нормализация эндпоинтов с сохранением `listen_port` у `external_backend` (`B80`).
    let cfg_snapshot = candidate.clone();
    for (idx, ep) in candidate.endpoints.iter_mut().enumerate() {
        if ep.id.trim().is_empty() {
            ep.id = format!("ep-{}", idx + 1);
        } else {
            ep.id = ep.id.trim().to_owned();
        }
        ep.hostname = ep.hostname.trim().to_owned();
        ep.public_upstream = ep.public_upstream.trim().to_owned();
        ep.base_path = ep.base_path.trim().to_owned();

        if ep.preset.is_none() {
            ep.preset = Some(infer_endpoint_preset(ep, &cfg_snapshot));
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

    // B32, B33: нормализация upstreams и сохранение отредактированных паролей SOCKS5.
    if !candidate.upstreams.is_empty() {
        candidate.upstreams = preserve_upstream_passwords(
            normalize_upstreams(&candidate.upstreams),
            &current.upstreams,
        );
        candidate.upstream_device = candidate.primary_upstream_device();
    } else {
        candidate.upstream_device = candidate.upstream_device.trim().to_owned();
    }

    candidate
}

fn is_safe_endpoint_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ENDPOINT_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub(crate) fn render_web_artifacts_for_config(
    cfg: &TelegramConfig,
    previous: Option<&StagedWebArtifacts>,
    options: &OrchestratorOptions,
    now_unix_secs: i64,
) -> Result<StagedWebArtifacts, CandidateError> {
    let mut artifacts = Vec::new();
    let mut seen_extra_ids = BTreeSet::new();

    if cfg.endpoints.is_empty() {
        // Первичный эндпоинт по верхним полям (или заглушка `direct-only.invalid` при `direct_fake_tls`, `B2`).
        let synthetic_primary = WebProxyEndpoint {
            id: "primary".to_owned(),
            hostname: cfg.public_hostname.trim().to_owned(),
            listen_port: DEFAULT_ENDPOINT_LISTEN_PORT,
            admin_port: if cfg.admin_port == 0 {
                DEFAULT_ADMIN_PORT
            } else {
                cfg.admin_port
            },
            description: String::new(),
            preset: cfg.network_preset,
            carrier_mode: Some(cfg.carrier_mode),
            is_cdn: cfg.network_preset.is_some_and(|p| resolve_preset_spec(p).is_cdn),
            enabled: true,
            external_backend: false,
            public_upstream: cfg.cover_upstream.clone(),
            base_path: String::new(),
        };
        let profiles_file_name = "profiles.json".to_owned();
        let config_file_name = "config.json".to_owned();
        let profiles_ref = options.profiles_ref_for(&profiles_file_name);
        let Some(config_json) = render_endpoint_tproxy_config_json(
            &synthetic_primary,
            &profiles_ref,
            &options.token_key_ref,
            options.total_ram_mb,
        )
        .map_err(|e| CandidateError::Config(Box::new(e)))?
        else {
            return Err(CandidateError::InvalidCandidate {
                reason: "не удалось построить первичный конфиг веб-прокси".to_owned(),
            });
        };
        let profiles_json = render_endpoint_profiles_json(
            &synthetic_primary,
            cfg,
            &options.dummy_secret,
            now_unix_secs,
        )
        .map_err(|e| CandidateError::Config(Box::new(e)))?;

        artifacts.push(RenderedEndpointArtifact {
            endpoint_id: "primary".to_owned(),
            is_primary: true,
            config_file_name,
            profiles_file_name,
            config_json,
            profiles_json,
        });
    } else {
        for (idx, ep) in cfg.endpoints.iter().enumerate() {
            if ep.external_backend || (idx > 0 && !ep.enabled) {
                // B80, #1489: внешние бэкенды и выключенные дополнительные эндпоинты не генерируют файлы tproxy.
                continue;
            }
            let is_primary = idx == 0;
            if !is_primary {
                if !is_safe_endpoint_id(&ep.id) {
                    return Err(CandidateError::InvalidCandidate {
                        reason: format!(
                            "недопустимый идентификатор эндпоинта '{}' для имени файла tproxy",
                            ep.id
                        ),
                    });
                }
                if !seen_extra_ids.insert(ep.id.clone()) {
                    return Err(CandidateError::InvalidCandidate {
                        reason: format!("дублирующийся идентификатор эндпоинта '{}'", ep.id),
                    });
                }
            }

            let mut effective_ep = ep.clone();
            if effective_ep.public_upstream.trim().is_empty() && !cfg.cover_upstream.trim().is_empty()
            {
                effective_ep.public_upstream = cfg.cover_upstream.clone();
            }

            let (config_file_name, profiles_file_name) = if is_primary {
                ("config.json".to_owned(), "profiles.json".to_owned())
            } else {
                (
                    format!("config_{}.json", ep.id),
                    format!("profiles_{}.json", ep.id),
                )
            };
            let profiles_ref = options.profiles_ref_for(&profiles_file_name);

            let Some(config_json) = render_endpoint_tproxy_config_json(
                &effective_ep,
                &profiles_ref,
                &options.token_key_ref,
                options.total_ram_mb,
            )
            .map_err(|e| CandidateError::Config(Box::new(e)))?
            else {
                continue;
            };
            let profiles_json = render_endpoint_profiles_json(
                &effective_ep,
                cfg,
                &options.dummy_secret,
                now_unix_secs,
            )
            .map_err(|e| CandidateError::Config(Box::new(e)))?;

            artifacts.push(RenderedEndpointArtifact {
                endpoint_id: if is_primary {
                    "primary".to_owned()
                } else {
                    ep.id.clone()
                },
                is_primary,
                config_file_name,
                profiles_file_name,
                config_json,
                profiles_json,
            });
        }
    }

    let mut obsolete_file_names = Vec::new();
    if let Some(prev) = previous {
        let next_active: BTreeSet<&str> = artifacts
            .iter()
            .flat_map(|a| [a.config_file_name.as_str(), a.profiles_file_name.as_str()])
            .collect();
        for prev_ep in &prev.endpoints {
            if prev_ep.is_primary {
                continue;
            }
            if !next_active.contains(prev_ep.config_file_name.as_str()) {
                obsolete_file_names.push(prev_ep.config_file_name.clone());
            }
            if !next_active.contains(prev_ep.profiles_file_name.as_str()) {
                obsolete_file_names.push(prev_ep.profiles_file_name.clone());
            }
        }
    }

    Ok(StagedWebArtifacts {
        endpoints: artifacts,
        obsolete_file_names,
    })
}

pub(crate) fn validate_rendered_web_artifacts<R: TelegramRuntimeActions>(
    artifacts: &StagedWebArtifacts,
    runtime: &mut R,
    secret_scope: &[&TelegramConfig],
    dummy_secret: &MtProtoSecret,
) -> Result<(), CandidateError> {
    for ep in &artifacts.endpoints {
        let validated_cfg = validate_tproxy_config_json(&ep.config_json, None)
            .map_err(|e| CandidateError::Config(Box::new(e)))?;
        validate_tproxy_profiles_json(&ep.profiles_json, &validated_cfg.limits)
            .map_err(|e| CandidateError::Config(Box::new(e)))?;
    }
    runtime
        .validate_staged_web_artifacts(artifacts)
        .map_err(|raw| CandidateError::WebValidationFailed {
            reason: redact_secrets_from_message(&raw, secret_scope, Some(dummy_secret)),
        })
}

pub(crate) fn check_workers_readiness<R: TelegramRuntimeActions>(
    cfg: &TelegramConfig,
    runtime: &R,
) -> Result<(), String> {
    if !cfg.enabled {
        return Ok(());
    }
    let state = runtime.capture_running_state();
    if cfg.is_raw_enabled() && !state.workers.raw_running {
        return Err("локальный сырой слушатель MTProto не запущен".to_owned());
    }
    if cfg.is_direct_enabled() && !state.workers.direct_running {
        return Err("прямой слушатель MTProto Fake-TLS не запущен".to_owned());
    }
    if cfg.is_web_enabled() {
        if !state.workers.web_running {
            return Err("локальный веб-прокси tproxy не запущен".to_owned());
        }
        runtime.check_web_readiness(cfg)?;
    }
    Ok(())
}

pub(crate) fn effective_listen_port(cfg: &TelegramConfig) -> u16 {
    if cfg.listen_port == 0 {
        DEFAULT_LISTEN_PORT
    } else {
        cfg.listen_port
    }
}

/// Удаляет все известные секреты (MTProto-секреты пользователей, `secret`, `legacy_secret`,
/// `dummy_secret` и пароли SOCKS5) из диагностического текста, гарантируя отсутствие утечек
/// даже если внешний колбэк рантайма включил секрет в текст ошибки (`B23`, `MODULES.md §8`).
pub fn redact_secrets_from_message(
    msg: &str,
    configs: &[&TelegramConfig],
    dummy_secret: Option<&MtProtoSecret>,
) -> String {
    let mut sanitized = msg.to_owned();

    let mut hex_secrets: Vec<&str> = Vec::new();
    let mut raw_passwords: Vec<&str> = Vec::new();

    for cfg in configs {
        if let Some(sec) = &cfg.secret {
            hex_secrets.push(sec.expose_hex());
        }
        if let Some(legacy) = &cfg.legacy_secret {
            hex_secrets.push(legacy.expose_hex());
        }
        for user in &cfg.users {
            hex_secrets.push(user.secret.expose_hex());
        }
        for upstream in &cfg.upstreams {
            if let Some(pass) = &upstream.password
                && !pass.is_empty()
            {
                raw_passwords.push(pass.expose());
            }
        }
    }
    if let Some(dummy) = dummy_secret {
        hex_secrets.push(dummy.expose_hex());
    }

    // Сначала заменяем более длинные строки, чтобы подстроки не мешали полным совпадениям.
    raw_passwords.sort_by_key(|s| std::cmp::Reverse(s.len()));
    raw_passwords.dedup();

    for hex in hex_secrets {
        sanitized = replace_ascii_case_insensitive(&sanitized, hex, "[REDACTED]");
    }
    for pass in raw_passwords {
        if sanitized.contains(pass) {
            sanitized = sanitized.replace(pass, "[REDACTED]");
        }
    }

    scrub_bridge_tokens(&sanitized)
}

/// Удаляет значения query-параметра `bridge=<token>` из диагностического сообщения.
fn scrub_bridge_tokens(input: &str) -> String {
    const MARKER: &str = "bridge=";
    if !input.contains(MARKER) {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(MARKER) {
        out.push_str(&rest[..pos + MARKER.len()]);
        let after = &rest[pos + MARKER.len()..];
        let token_len = after
            .bytes()
            .take_while(|&b| {
                b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'=')
            })
            .count();
        if token_len > 0 {
            out.push_str("[REDACTED]");
            rest = &after[token_len..];
        } else {
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Очищает строковые поля [`WanFirewallError`] от секретов перед возвратом вызывающему.
fn sanitize_wan_firewall_error(
    err: WanFirewallError,
    configs: &[&TelegramConfig],
    dummy_secret: Option<&MtProtoSecret>,
) -> WanFirewallError {
    let clean = |s: String| redact_secrets_from_message(&s, configs, dummy_secret);
    match err {
        WanFirewallError::InvalidPort { port } => WanFirewallError::InvalidPort { port },
        WanFirewallError::InvalidDirectPort {
            cause,
            cleanup_error,
        } => WanFirewallError::InvalidDirectPort {
            cause,
            cleanup_error: cleanup_error.map(clean),
        },
        WanFirewallError::InvalidHookName { name } => {
            WanFirewallError::InvalidHookName { name: clean(name) }
        }
        WanFirewallError::InvalidNetfilterDir { path, reason } => {
            WanFirewallError::InvalidNetfilterDir {
                path: clean(path),
                reason: clean(reason),
            }
        }
        WanFirewallError::ForeignHookPath { path, kind } => WanFirewallError::ForeignHookPath {
            path: clean(path),
            kind,
        },
        WanFirewallError::ForeignHookFile { path } => {
            WanFirewallError::ForeignHookFile { path: clean(path) }
        }
        WanFirewallError::OwnershipLost { path, reason } => WanFirewallError::OwnershipLost {
            path: clean(path),
            reason: clean(reason),
        },
        WanFirewallError::HookIo { op, path, reason } => WanFirewallError::HookIo {
            op,
            path: clean(path),
            reason: clean(reason),
        },
        WanFirewallError::NoPublicChain => WanFirewallError::NoPublicChain,
        WanFirewallError::NoPublicChainCleanupFailed { cleanup_error } => {
            WanFirewallError::NoPublicChainCleanupFailed {
                cleanup_error: clean(cleanup_error),
            }
        }
        WanFirewallError::HookExecFailed {
            reason,
            rollback_error,
        } => WanFirewallError::HookExecFailed {
            reason: clean(reason),
            rollback_error: rollback_error.map(clean),
        },
        WanFirewallError::CleanupFailed { details } => WanFirewallError::CleanupFailed {
            details: clean(details),
        },
        WanFirewallError::ProbeFailed { reason } => WanFirewallError::ProbeFailed {
            reason: clean(reason),
        },
    }
}

/// Безопасная относительно UTF-8 регистронезависимая замена ASCII-подстроки.
fn replace_ascii_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() || !needle.is_ascii() || haystack.len() < needle.len() {
        return haystack.to_owned();
    }
    let h_bytes = haystack.as_bytes();
    let n_bytes = needle.as_bytes();
    let n_len = n_bytes.len();

    let mut out = String::with_capacity(haystack.len());
    let mut last = 0usize;
    let mut i = 0usize;

    while i + n_len <= h_bytes.len() {
        if h_bytes[i..i + n_len].eq_ignore_ascii_case(n_bytes) {
            out.push_str(&haystack[last..i]);
            out.push_str(replacement);
            i += n_len;
            last = i;
        } else {
            i += 1;
        }
    }
    if last == 0 {
        return haystack.to_owned();
    }
    out.push_str(&haystack[last..]);
    out
}

/// Строит чистую конфигурацию по умолчанию для сброса без обращения к внешнему I/O (`B92`).
///
/// Гарантирует канонические значения `enabled = false`, `Scenario::Dual`, `direct_port = 8443`,
/// `listen_port = 8085`.
pub fn default_reset_config(secret: Option<MtProtoSecret>) -> TelegramConfig {
    TelegramConfig {
        scenario: Scenario::Dual,
        enabled: false,
        secret,
        ..TelegramConfig::default()
    }
}
