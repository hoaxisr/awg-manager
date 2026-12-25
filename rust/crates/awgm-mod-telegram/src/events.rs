//! Исполнимая оркестрация событий ядра (`startup`, `connected`, `iface.changed`,
//! `tunnel.changed`, `tunnel.deleted`, `module.changed`, `viewers`) поверх
//! [`TelegramOrchestrator`], WAN-файрвола и исходящих каналов без предположений об
//! атомарном снимке, номерах событий ядра или отдельном запросе `PingCheck`.
//!
//! Покрывает пункты `B11`, `B12`, `B23`, `B34`, `B36`, `B37`, `B42`–`B44`, `B50`, `B51`,
//! `B85`–`B89`, `B92`, `B93`, `B106`–`B110`, а также `MODULES.md §1–§4` и решения автора 1–5.
//!
//! Ограничения архитектуры 3.0 (`MODULES.md §1–§2`, `AGENTS.md`, решения автора):
//! - в `MODULES.md §2` нет номеров событий, нет сквозного `snapshot_seq` ядра и нет
//!   атомарного объединённого снимка: `GET /tunnels` и `GET /ndms/interfaces` выполняются
//!   как два отдельных неатомарных чтения;
//! - поколение запроса (`request_generation`) и эпоха подключения (`connection_epoch`) ведутся
//!   строго локально внутри модуля для отбрасывания запоздавших чтений (в том числе при
//!   переподключении `connected` и при расхождении связок туннель ↔ интерфейс);
//! - общий `PingCheck` ядра наблюдается исключительно через состояние туннеля в `GET /tunnels`
//!   (`available`, `status`, `error_reason`), без отдельного запроса `PingCheck` и без нового IPC;
//! - при остановке, падении, блокировке, сбое чтения или временной потере выхода публикации
//!   под управлением ядра сохраняются; явный отзыв (`revoke_ingress_routes`) выполняется только
//!   при выключении веб-прокси в конфигурации, фабричном сбросе или удалении модуля;
//! - точная принятая форма реестра публикаций — `MODULES.md §9` (право `publications`,
//!   `GET/PUT/DELETE /publications`), но в текущем ядре право и ручки в `awgm-proto`/`awgm-core`
//!   отсутствуют, а маппинг FQDN/SNI Telegram на `имя` из одной DNS-метки не определён;
//!   `TelegramCoreBridge` ниже — только внутренняя граница оркестрации без проволочного IPC;
//! - никаких таймеров, опросов, TTL-кэшей, локальных ретраев, приватного транспорта,
//!   форматов проволочного IPC, маркеров `[awgm:...]` или прямых вызовов RCI.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::candidate::{
    CandidateApplyReport, CandidateError, FactoryResetReport, LastGoodSnapshot,
    RuntimeRunningState, TelegramOrchestrator, TelegramRuntimeActions, effective_listen_port,
    is_valid_candidate_tx_id, normalize_candidate_config, redact_secrets_from_message,
    render_web_artifacts_for_config, validate_rendered_web_artifacts,
};
use crate::config::{CURRENT_SCHEMA_VERSION, ConfigError, TelegramConfig, render_mtproto_config};
use crate::egress::{
    EgressError, ResolvedEgress, TunnelSnapshot, UpstreamHealthStatus, UpstreamProbeOutcome,
    UpstreamSpec, classify_upstream_health, effective_tunnel_iface, is_firc_router_egress,
    is_internal_or_unsafe_egress_name, is_legacy_egress, is_valid_upstream_device_name,
    resolve_egress, validate_upstreams,
};
use crate::ports::{validate_direct_port_transition, validate_ports_and_upstreams};
use crate::secret::{MtProtoSecret, SecretString};
use crate::users::EntropySource;
use crate::views::{IngressRouteClaim, desired_ingress_route_claims};
use crate::wan_firewall::{
    WanFirewallSync, WanFirewallSyncOutcome, reconcile_direct_wan, teardown_direct_wan,
};

/// Вид хука NDMS в событии `iface.changed` (`MODULES.md §2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IfaceHookKind {
    #[serde(rename = "ifcreated")]
    Created,
    #[serde(rename = "ifdestroyed")]
    Destroyed,
    #[serde(rename = "iflayerchanged")]
    LayerChanged,
    #[serde(rename = "ifipchanged")]
    IpChanged,
}

/// Семантическое входящее событие ядра (`GET /events`, `MODULES.md §2`, `B110`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum CoreEvent {
    /// Первое событие на каждом подключении: всё могло измениться, требуется свежая сверка.
    Connected {
        core_version: String,
        instance_id: String,
    },
    /// Изменилась запись или наблюдаемое состояние туннеля в ядре.
    TunnelChanged { id: String },
    /// Запись туннеля удалена в ядре.
    TunnelDeleted { id: String },
    /// Хук NDMS по интерфейсу.
    IfaceChanged { id: String, hook: IfaceHookKind },
    /// Смена состояния другого модуля (`telegram` не имеет межмодульных зависимостей, `B85`).
    ModuleChanged { name: String, state: String },
    /// Появление или исчезновение зрителей панели (`MODULES.md §2`).
    Viewers { present: bool },
}

/// Запись туннеля из ответа `GET /tunnels` ядра (`MODULES.md §1`).
///
/// Не содержит номеров событий или отдельного запроса `PingCheck`: состояние общего
/// `PingCheck` ядра отражается в полях туннеля (`available`, `status`, `error_reason`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreTunnelView {
    /// Канонический снимок туннеля.
    pub tunnel: TunnelSnapshot,
    /// Флаг устаревших данных записи (`MODULES.md §1`: `"stale": false`).
    pub stale: bool,
    /// Причина ошибки при `state = "error"` (включая отказ общего `PingCheck` ядра).
    pub error_reason: Option<String>,
}

impl CoreTunnelView {
    /// Создаёт свежую запись туннеля без ошибки (`stale = false`).
    pub fn fresh(tunnel: TunnelSnapshot) -> Self {
        Self {
            tunnel,
            stale: false,
            error_reason: None,
        }
    }

    /// Проверяет, сигнализирует ли запись о деградации/ошибке при поднятом интерфейсе.
    pub fn has_error_state(&self) -> bool {
        self.tunnel.status.trim().eq_ignore_ascii_case("error")
            || self
                .error_reason
                .as_deref()
                .is_some_and(|r| !r.trim().is_empty())
    }
}

/// Запись карты интерфейсов ядра (`GET /ndms/interfaces`, `MODULES.md §1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreInterfaceSnapshot {
    /// Идентификатор интерфейса NDMS (например, `"Wireguard0"`, `"OpkgTun3"`, `"PPPoE0"`).
    pub id: String,
    /// Тип интерфейса NDMS (`"Wireguard"`, `"OpkgTun"`, `"PPPoE"` и т. п.).
    #[serde(default)]
    pub kind: String,
    /// Описание интерфейса (только чтение).
    #[serde(default)]
    pub description: String,
    /// Административное/наблюдаемое состояние (`"up"` / `"down"`).
    #[serde(default)]
    pub state: String,
    /// Состояние канального уровня (`true` — UP).
    #[serde(default)]
    pub link_up: bool,
    /// Конфигурационный слой (`"running"` / `"disabled"`).
    #[serde(default)]
    pub conf: String,
    /// IP-адрес интерфейса (пусто, если адрес не назначен).
    #[serde(default)]
    pub address: String,
    /// Авторитетное имя интерфейса ядра Linux от реестра ядра (если есть).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel: Option<String>,
}

impl CoreInterfaceSnapshot {
    /// Проверяет, пригоден ли интерфейс для исходящего трафика (`UP`, не `down`/`disabled`, есть IP, `B34`).
    pub fn is_usable_egress(&self) -> bool {
        self.link_up
            && !self.state.eq_ignore_ascii_case("down")
            && !self.conf.eq_ignore_ascii_case("disabled")
            && !self.address.trim().is_empty()
    }
}

/// Локальный маркер запроса чтения состояния ядра (ведётся только внутри модуля).
///
/// В `MODULES.md §2` нет номеров событий и нет `snapshot_seq` со стороны ядра:
/// локальное поколение запроса и эпоха подключения позволяют отбрасывать устаревшие
/// результаты неатомарных `GET /tunnels` и `GET /ndms/interfaces` и старые снимки
/// после переподключения (`connected`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFetchToken {
    /// Локальный монотонный номер запроса модуля (`>= 1`).
    pub request_generation: u64,
    /// Локальная эпоха подключения к ядру (увеличивается на каждом `connected`).
    pub connection_epoch: u64,
    /// Подтверждённый `instance_id` подключения ядра на момент начала чтения.
    pub connection_instance: Option<String>,
}

/// Результат двух отдельных неатомарных чтений `GET /tunnels` и `GET /ndms/interfaces`,
/// привязанный к локальному маркеру запроса модуля.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedCoreState {
    /// Локальный маркер запроса, выданный модулем до чтения.
    pub token: LocalFetchToken,
    /// Результат отдельного `GET /tunnels`.
    pub tunnels: Vec<CoreTunnelView>,
    /// Результат отдельного `GET /ndms/interfaces`.
    pub interfaces: Vec<CoreInterfaceSnapshot>,
    /// Фактический `instance_id` подключения ядра, подтверждённый после завершения обоих GET.
    pub observed_instance_after: Option<String>,
}

/// Причина отклонения результата чтения ядра как устаревшего или противоречивого.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StaleFetchReason {
    /// Локальный номер запроса перекрыт более новым запросом или событием.
    #[error("локальный запрос чтения #{received} устарел (актуальное поколение #{current})")]
    SupersededRequestGeneration { received: u64, current: u64 },
    /// Снимок относится к прежней эпохе подключения (после переподключения `connected`).
    #[error("чтение относится к прежней эпохе подключения #{received} (текущая #{current})")]
    StaleConnectionEpoch { received: u64, current: u64 },
    /// Не подтверждён `instance_id` активного подключения к ядру.
    #[error("не подтверждён instance_id подключения к ядру")]
    UnconfirmedConnectionInstance,
    /// `instance_id` подключения сменился во время неатомарных чтений или не совпал с активным.
    #[error("instance_id подключения ядра не совпал (ожидался '{expected}', получен '{observed}')")]
    ConnectionInstanceMismatch { expected: String, observed: String },
    /// Запись туннеля помечена ядром флагом `stale = true` (`MODULES.md §1`).
    #[error("запись туннеля '{tunnel_id}' помечена ядром как устаревшая (stale = true)")]
    TunnelMarkedStale { tunnel_id: String },
    /// После `tunnel.deleted` чтение `GET /tunnels` всё ещё содержит удалённый туннель.
    #[error("после tunnel.deleted список туннелей всё ещё содержит '{tunnel_id}'")]
    DeletedTunnelStillPresent { tunnel_id: String },
    /// После `iface.changed(ifdestroyed)` чтение `GET /ndms/interfaces` всё ещё показывает интерфейс поднятым.
    #[error("после ifdestroyed карта интерфейсов всё ещё показывает '{iface_id}' поднятым")]
    DestroyedIfaceStillUp { iface_id: String },
    /// Дублирующийся идентификатор туннеля в `GET /tunnels`.
    #[error("дублирующийся идентификатор туннеля '{tunnel_id}' в списке туннелей")]
    DuplicateTunnelId { tunnel_id: String },
    /// Дублирующийся идентификатор интерфейса в `GET /ndms/interfaces`.
    #[error("дублирующийся идентификатор интерфейса '{iface_id}' в карте интерфейсов")]
    DuplicateInterfaceId { iface_id: String },
    /// Дублирующееся имя ядра Linux у разных записей `GET /ndms/interfaces`.
    #[error("конфликт имени ядра '{kernel}' между интерфейсами '{first_iface}' и '{second_iface}'")]
    DuplicateKernelInterface {
        kernel: String,
        first_iface: String,
        second_iface: String,
    },
    /// Два разных туннеля ссылаются на один и тот же NDMS- или kernel-интерфейс.
    #[error("конфликт привязки интерфейса '{iface}' между туннелями '{first_tunnel}' и '{second_tunnel}'")]
    ConflictingDuplicateTunnelLinkage {
        iface: String,
        first_tunnel: String,
        second_tunnel: String,
    },
    /// Противоречивая связка между отдельными `GET /tunnels` и `GET /ndms/interfaces`.
    #[error("противоречивая связка туннеля '{tunnel_id}' с картой интерфейсов: {details}")]
    ConflictingTunnelInterfaceLinkage { tunnel_id: String, details: String },
}

/// Зависимость для `POST /blocked` перед выходом с кодом `69` (`MODULES.md §4`, `BEHAVIOR.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum CoreDependency {
    /// Ожидание интерфейса NDMS / ядра.
    Iface { id: String },
    /// Ожидание туннеля ядра в состоянии `running`.
    Tunnel { id: String },
}

/// Ключ ресурса инвалидации модуля `telegram` (`POST /events`, `BEHAVIOR.md B110`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TelegramResourceKey {
    #[serde(rename = "telegram.status")]
    Status,
    #[serde(rename = "telegram.config")]
    Config,
}

impl TelegramResourceKey {
    /// Строковое имя ключа ресурса из манифеста модуля.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Status => "telegram.status",
            Self::Config => "telegram.config",
        }
    }
}

/// Семантическое событие инвалидации модуль → ядро (не содержит секретов, `MODULES.md §2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreResourceInvalidation {
    pub resource: TelegramResourceKey,
    pub reason: String,
}

/// Причина **явного** отзыва маршрутов модуля в общем входе ядра (`B93`, `B109`, решение 2).
///
/// Отделена на уровне типов от остановки, падения, сбоя или временной потери выхода,
/// при которых публикации под управлением ядра сохраняются (`B108`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplicitIngressRevokeReason {
    /// Пользователь выключил сервис или выбрал сценарий без веб-прокси (`direct_fake_tls`).
    WebDisabledByConfig,
    /// Фабричный сброс модуля (`POST /reset`, `B92`, `B93`).
    FactoryReset,
    /// Явное удаление модуля (`B109`).
    ModuleUninstall,
}

/// Ошибка синхронизации маршрутов модуля в реестре общего входа ядра (`B85`, `B93`, `B100`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CoreIngressError {
    /// Конфликт с другим модулем или чужой публикацией KeenDNS вне `owned` ядра (`conflict`).
    #[error("конфликт регистрации маршрута в общем входе ядра: {reason}")]
    Conflict { reason: String },
    /// Реестр общего входа или канал NDMS ядра недоступны (без повторов по времени).
    #[error("реестр общего входа ядра недоступен: {reason}")]
    Unavailable { reason: String },
}

/// Семантический контракт взаимодействия модуля `telegram` с ядром (`MODULES.md §1–§4`, решения 1–5).
///
/// - Не вводит нового IPC, проволочных форматов, сокетов, маркеров, сквозных номеров
///   событий ядра, атомарного объединённого снимка или отдельного запроса `PingCheck`.
/// - `list_tunnels` (`GET /tunnels`) и `list_interfaces` (`GET /ndms/interfaces`) вызываются
///   как два отдельных неатомарных чтения с подтверждением `active_connection_instance`.
/// - `sync_ingress_routes` вызывается только для активных маршрутов веб-прокси;
///   `revoke_ingress_routes` вызывается только при явном отзыве (`ExplicitIngressRevokeReason`),
///   а при остановке, падении, блокировке и сбоях публикации ядра сохраняются.
pub trait TelegramCoreBridge {
    /// Возвращает `instance_id` текущего подтверждённого подключения к ядру (`MODULES.md §2`).
    fn active_connection_instance(&self) -> Option<&str>;

    /// Отдельное чтение списка туннелей ядра (`GET /tunnels`, `tunnels.read`).
    fn list_tunnels(&mut self) -> Result<Vec<CoreTunnelView>, String>;

    /// Отдельное чтение карты интерфейсов ядра (`GET /ndms/interfaces`, `ndms.read`).
    fn list_interfaces(&mut self) -> Result<Vec<CoreInterfaceSnapshot>, String>;

    /// Идемпотентно синхронизирует активные публикации модуля (`B85`); при появлении ручек
    /// в ядре соответствует `PUT /publications/{имя}` по точной форме `MODULES.md §9`.
    fn sync_ingress_routes(&mut self, routes: &[IngressRouteClaim]) -> Result<(), CoreIngressError>;

    /// Явно отзывает публикации модуля в общем входе ядра (`B93`, `B109`, решение 2);
    /// при появлении ручек соответствует `DELETE /publications/{имя}` (`MODULES.md §9`).
    fn revoke_ingress_routes(
        &mut self,
        reason: ExplicitIngressRevokeReason,
    ) -> Result<(), CoreIngressError>;

    /// Публикует инвалидацию ресурса модуля (`telegram.status` / `telegram.config`, `B110`).
    fn publish_invalidation(&mut self, event: CoreResourceInvalidation);

    /// Сообщает ядру об отсутствующей зависимости (`POST /blocked`, код 69, `MODULES.md §4`).
    fn report_blocked(&mut self, dep: &CoreDependency) {
        let _ = dep;
    }

    /// Сообщает ядру список собственных NDMS-интерфейсов модуля (для `telegram` всегда пуст).
    fn report_owned_interfaces(&mut self, owned_interfaces: &[String]) {
        let _ = owned_interfaces;
    }
}

/// Набор внедрённых границ для исполнения оркестрации модуля с ядром.
pub struct CoreExecutionEnv<'a, R, FW, C> {
    pub runtime: &'a mut R,
    pub firewall: &'a mut FW,
    pub core: &'a mut C,
}

impl<'a, R, FW, C> CoreExecutionEnv<'a, R, FW, C> {
    /// Собирает окружение исполнения из рантайма, WAN-файрвола и семантического моста ядра.
    pub fn new(runtime: &'a mut R, firewall: &'a mut FW, core: &'a mut C) -> Self {
        Self {
            runtime,
            firewall,
            core,
        }
    }
}

/// Результат разрешения всех включённых исходящих каналов по свежим данным ядра (`B32`, `B34`, `B36`, `B37`).
#[derive(Clone, PartialEq, Eq)]
pub struct ResolvedEgressSnapshot {
    /// Привязанные к актуальным интерфейсам ядра каналы для передачи в MTProto.
    ///
    /// Никогда не подменяет отсутствующий или остановленный туннель прямым WAN-маршрутом.
    pub bound_upstreams: Vec<UpstreamSpec>,
    /// Итоговое состояние здоровья выходов (`classify_upstream_health`, `B36`).
    pub health: UpstreamHealthStatus,
    /// Активно привязанные идентификаторы туннелей ядра.
    pub bound_tunnels: BTreeSet<String>,
    /// Активно привязанные имена интерфейсов ядра/NDMS.
    pub bound_ifaces: BTreeSet<String>,
    /// Первая недостающая зависимость (`POST /blocked`), если ни один канал не доступен.
    pub blocked_dependency: Option<CoreDependency>,
    /// Очищенные от секретов причины деградации или недоступности.
    pub issues: Vec<String>,
}

impl fmt::Debug for ResolvedEgressSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedEgressSnapshot")
            .field("bound_upstreams", &self.bound_upstreams)
            .field("health", &self.health)
            .field("bound_tunnels", &self.bound_tunnels)
            .field("bound_ifaces", &self.bound_ifaces)
            .field("blocked_dependency", &self.blocked_dependency)
            .field("issues", &self.issues)
            .finish()
    }
}

/// Исход стартовой сходимости с ядром (`MODULES.md §4`, `B106`, `B107`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreStartOutcome {
    /// Сервис выключен (`enabled = false`): исполнители остановлены, WAN-правила и маршруты явно сняты.
    Disabled,
    /// Сервис запущен со свежеразрешёнными выходами и синхронизирован с общим входом ядра.
    Started,
    /// Ни один настроенный выход не доступен на старте: сервис не запущен, WAN не открыт,
    /// публикации ядра сохранены, сообщена зависимость `POST /blocked` (код 69) без отката на WAN.
    Blocked {
        dependency: Option<CoreDependency>,
        issues: Vec<String>,
    },
}

/// Отчёт о стартовой сходимости модуля с ядром (без секретов).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreStartReport {
    pub outcome: CoreStartOutcome,
    pub generation: u64,
    pub local_fetch_generation: Option<u64>,
    pub upstream_status: UpstreamHealthStatus,
    pub wan_outcome: Option<WanFirewallSyncOutcome>,
    pub direct_wan_error: Option<String>,
    pub runtime_state: RuntimeRunningState,
    pub bound_egress_targets: Vec<String>,
    pub synced_ingress_routes: Vec<IngressRouteClaim>,
}

/// Исход обработки входящего события ядра (`MODULES.md §2`, `B51`, `B85`, `B110`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreEventOutcome {
    /// Событие не требует действий (например, `module.changed` или событие при `enabled = false`).
    NoOp,
    /// Обновлён признак наличия зрителей панели (`viewers`).
    ViewersUpdated { present: bool },
    /// Событие проигнорировано в состоянии `recovery_required` (WAN и исполнители не трогались, `B51`, `B87`).
    IgnoredInRecovery,
    /// Событие отложено, пока активна подготовленная транзакция кандидата (`B11`).
    DeferredDuringStagedTransaction,
    /// На `connected` при `enabled = false` подтверждено выключенное состояние и снятие сирот.
    ReconciledDisabled,
    /// Сбой одного из чтений `GET /tunnels` или `GET /ndms/interfaces`: сохранены `last-good`,
    /// собственные WAN-правила и публикации ядра, предотвращены подмена маршрута и новая экспозиция.
    PreservedLastGoodOnFetchFailure { reason: String },
    /// Отклонён устаревший, разорванный или противоречивый результат чтения: сохранены `last-good`,
    /// собственные WAN-правила и публикации ядра, предотвращены подмена маршрута и новая экспозиция.
    PreservedLastGoodOnStaleFetch { reason: Box<StaleFetchReason> },
    /// Свежие чтения подтвердили недоступность всех настроенных выходов: локальные исполнители
    /// остановлены, прямая экспозиция WAN закрыта, каноническая конфигурация и публикации ядра
    /// сохранены (без явного отзыва), откат на прямой WAN запрещён.
    SuspendedForUnavailableEgress {
        dependency: Option<CoreDependency>,
        issues: Vec<String>,
    },
    /// Восстановление из приостановки по свежим чтениям ядра после появления рабочего выхода.
    RecoveredFromEgressSuspension,
    /// Штатная сверка по свежим чтениям ядра.
    Reconciled {
        egress_rebound: bool,
        wan_reconciled: bool,
        ingress_synced: bool,
    },
}

/// Отчёт об обработке события ядра (без секретов).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreEventReport {
    pub outcome: CoreEventOutcome,
    pub local_fetch_generation: Option<u64>,
    pub upstream_status: UpstreamHealthStatus,
    pub wan_outcome: Option<WanFirewallSyncOutcome>,
    pub direct_wan_error: Option<String>,
    pub runtime_state: RuntimeRunningState,
    pub bound_egress_targets: Vec<String>,
    pub issues: Vec<String>,
}

/// Отчёт о применении кандидата с учётом свежих чтений и общего входа ядра (без секретов).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreCandidateApplyReport {
    pub apply: CandidateApplyReport,
    pub local_fetch_generation: Option<u64>,
    pub upstream_status: UpstreamHealthStatus,
    pub bound_egress_targets: Vec<String>,
    pub synced_ingress_routes: Vec<IngressRouteClaim>,
    pub ingress_revoke_warning: Option<String>,
}

/// Отчёт о восстановлении последнего рабочего состояния с проверкой свежих чтений ядра (без секретов).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreRecoveryReport {
    pub was_in_recovery: bool,
    pub start_report: Option<CoreStartReport>,
}

/// Отчёт о фабричном сбросе с явным отзывом маршрутов модуля в общем входе ядра (без секретов).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreFactoryResetReport {
    pub reset: FactoryResetReport,
    pub ingress_revoked: bool,
    pub ingress_warning: Option<String>,
}

/// Отчёт о явном удалении модуля (`B109`, решения 2 и 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreUninstallReport {
    pub wan_closed: bool,
    pub ingress_revoked: bool,
    pub warnings: Vec<String>,
    pub runtime_state: RuntimeRunningState,
}

/// Ошибка оркестрации модуля с ядром (без секретов; крупные причины упакованы в `Box`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CoreEventError {
    /// Ошибка оркестрации кандидата, исполнителей или загрузки конфигурации.
    #[error(transparent)]
    Candidate(#[from] Box<CandidateError>),
    /// Сбой отдельного чтения `GET /tunnels` или `GET /ndms/interfaces`.
    #[error("не удалось прочитать свежее состояние ядра: {reason}")]
    FetchUnavailable { reason: String },
    /// Отклонён устаревший, разорванный или противоречивый результат чтения.
    #[error("отклонён устаревший или противоречивый снимок состояния ядра: {reason}")]
    StaleFetch {
        #[source]
        reason: Box<StaleFetchReason>,
    },
    /// Ни один настроенный исходящий канал не доступен по свежим данным ядра.
    #[error("ни один настроенный исходящий канал не доступен: {details}")]
    EgressUnavailable {
        dependency: Option<CoreDependency>,
        details: String,
    },
    /// Ошибка синхронизации маршрутов модуля в реестре общего входа ядра (`B85`, `B100`).
    #[error("ошибка синхронизации общего входа ядра: {cause}")]
    IngressSync {
        #[source]
        cause: Box<CoreIngressError>,
        rollback_errors: Vec<String>,
        entered_recovery: bool,
    },
}

/// Контекст локальной проверки свежести и согласованности двух неатомарных чтений ядра.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchValidationContext<'a> {
    pub current_fetch_generation: u64,
    pub current_connection_epoch: u64,
    pub expected_instance: Option<&'a str>,
    pub event: Option<&'a CoreEvent>,
}

/// Проверяет локальную актуальность, подтверждение `instance_id` подключения, отсутствие
/// флага `stale` на задействованных туннелях и непротиворечивость связок между отдельными
/// `GET /tunnels` и `GET /ndms/interfaces`.
pub fn validate_fetched_core_state(
    fetched: &FetchedCoreState,
    cfg: &TelegramConfig,
    ctx: FetchValidationContext<'_>,
) -> Result<(), StaleFetchReason> {
    if fetched.token.request_generation == 0
        || fetched.token.request_generation != ctx.current_fetch_generation
    {
        return Err(StaleFetchReason::SupersededRequestGeneration {
            received: fetched.token.request_generation,
            current: ctx.current_fetch_generation,
        });
    }

    if fetched.token.connection_epoch != ctx.current_connection_epoch {
        return Err(StaleFetchReason::StaleConnectionEpoch {
            received: fetched.token.connection_epoch,
            current: ctx.current_connection_epoch,
        });
    }

    let Some(expected_inst) = ctx.expected_instance.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(StaleFetchReason::UnconfirmedConnectionInstance);
    };
    let Some(token_inst) = fetched
        .token
        .connection_instance
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(StaleFetchReason::UnconfirmedConnectionInstance);
    };
    if token_inst != expected_inst {
        return Err(StaleFetchReason::ConnectionInstanceMismatch {
            expected: expected_inst.to_owned(),
            observed: token_inst.to_owned(),
        });
    }
    let Some(after_inst) = fetched
        .observed_instance_after
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(StaleFetchReason::UnconfirmedConnectionInstance);
    };
    if after_inst != expected_inst {
        return Err(StaleFetchReason::ConnectionInstanceMismatch {
            expected: expected_inst.to_owned(),
            observed: after_inst.to_owned(),
        });
    }

    validate_tunnel_interface_linkage(&fetched.tunnels, &fetched.interfaces)?;

    // Проверяем флаг `stale` на любом туннеле, от которого зависит конфигурация или событие.
    let cfg_devices: Vec<String> = cfg
        .enabled_upstreams()
        .into_iter()
        .map(|u| u.device.trim().to_owned())
        .filter(|d| !d.is_empty() && d != "direct")
        .collect();
    for view in &fetched.tunnels {
        if !view.stale {
            continue;
        }
        let matches_event = match ctx.event {
            Some(CoreEvent::TunnelChanged { id } | CoreEvent::TunnelDeleted { id }) => {
                view.tunnel.id == *id
            }
            Some(CoreEvent::IfaceChanged { id, .. }) => {
                tunnel_matches_dev_with_interfaces(id.as_str(), &view.tunnel, &fetched.interfaces)
            }
            _ => false,
        };
        let matches_cfg = cfg_devices
            .iter()
            .any(|dev| tunnel_matches_dev_with_interfaces(dev, &view.tunnel, &fetched.interfaces));
        if matches_event || matches_cfg {
            return Err(StaleFetchReason::TunnelMarkedStale {
                tunnel_id: view.tunnel.id.clone(),
            });
        }
    }

    match ctx.event {
        Some(CoreEvent::TunnelDeleted { id })
            if fetched.tunnels.iter().any(|v| v.tunnel.id == *id) =>
        {
            return Err(StaleFetchReason::DeletedTunnelStillPresent {
                tunnel_id: id.clone(),
            });
        }
        Some(CoreEvent::IfaceChanged {
            id,
            hook: IfaceHookKind::Destroyed,
        }) if fetched.interfaces.iter().any(|iface| {
            iface.link_up
                && (iface.id == *id
                    || iface.kernel.as_deref().map(str::trim) == Some(id.as_str()))
        }) =>
        {
            return Err(StaleFetchReason::DestroyedIfaceStillUp {
                iface_id: id.clone(),
            });
        }
        _ => {}
    }

    Ok(())
}

/// Проверяет отсутствие дублей и противоречий связки между отдельными `GET /tunnels`
/// и `GET /ndms/interfaces` (защита от разорванного неатомарного чтения и гонок переиндексации).
pub fn validate_tunnel_interface_linkage(
    tunnels: &[CoreTunnelView],
    interfaces: &[CoreInterfaceSnapshot],
) -> Result<(), StaleFetchReason> {
    // 1. Уникальность `id` и `kernel` в карте интерфейсов.
    let mut iface_by_id: BTreeMap<&str, &CoreInterfaceSnapshot> = BTreeMap::new();
    let mut iface_by_kernel: BTreeMap<&str, &CoreInterfaceSnapshot> = BTreeMap::new();

    for iface in interfaces {
        let id = iface.id.trim();
        if id.is_empty() {
            continue;
        }
        if iface_by_id.insert(id, iface).is_some() {
            return Err(StaleFetchReason::DuplicateInterfaceId {
                iface_id: id.to_owned(),
            });
        }
        if let Some(kernel) = iface
            .kernel
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && let Some(prev) = iface_by_kernel.insert(kernel, iface)
        {
            return Err(StaleFetchReason::DuplicateKernelInterface {
                kernel: kernel.to_owned(),
                first_iface: prev.id.clone(),
                second_iface: iface.id.clone(),
            });
        }
    }

    for (&kernel, iface_k) in &iface_by_kernel {
        if let Some(iface_i) = iface_by_id.get(kernel)
            && iface_i.id.trim() != iface_k.id.trim()
        {
            return Err(StaleFetchReason::DuplicateKernelInterface {
                kernel: kernel.to_owned(),
                first_iface: iface_i.id.clone(),
                second_iface: iface_k.id.clone(),
            });
        }
    }

    // 2. Уникальность `tunnel.id`, а также уникальность привязок `iface`, `kernel_iface` и
    //    перекрёстных псевдонимов среди туннелей, плюс сверка каждой связки с картой интерфейсов ядра.
    let mut seen_tunnel_ids: BTreeSet<&str> = BTreeSet::new();
    let mut owner_by_ndms_iface: BTreeMap<&str, &str> = BTreeMap::new();
    let mut owner_by_kernel_iface: BTreeMap<&str, &str> = BTreeMap::new();
    let mut owner_by_alias: BTreeMap<&str, &str> = BTreeMap::new();

    for view in tunnels {
        let t = &view.tunnel;
        let tid = t.id.trim();
        if !tid.is_empty() && !seen_tunnel_ids.insert(tid) {
            return Err(StaleFetchReason::DuplicateTunnelId {
                tunnel_id: tid.to_owned(),
            });
        }

        let ndms_iface = t.iface.trim();
        let sys_short = t.id.strip_prefix("system:");
        let t_kernel = t
            .kernel_iface
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let effective_ndms = if !ndms_iface.is_empty() {
            Some(ndms_iface)
        } else {
            sys_short
        };

        if let Some(ndms_id) = effective_ndms
            && let Some(prev_tid) = owner_by_ndms_iface.insert(ndms_id, tid)
        {
            return Err(StaleFetchReason::ConflictingDuplicateTunnelLinkage {
                iface: ndms_id.to_owned(),
                first_tunnel: prev_tid.to_owned(),
                second_tunnel: tid.to_owned(),
            });
        }

        if let Some(k) = t_kernel
            && let Some(prev_tid) = owner_by_kernel_iface.insert(k, tid)
        {
            return Err(StaleFetchReason::ConflictingDuplicateTunnelLinkage {
                iface: k.to_owned(),
                first_tunnel: prev_tid.to_owned(),
                second_tunnel: tid.to_owned(),
            });
        }

        let mut aliases: Vec<&str> = Vec::with_capacity(4);
        for candidate in [(!tid.is_empty()).then_some(tid), effective_ndms, sys_short, t_kernel]
            .into_iter()
            .flatten()
        {
            if !aliases.contains(&candidate) {
                aliases.push(candidate);
            }
        }
        for alias in aliases {
            if let Some(prev_tid) = owner_by_alias.insert(alias, tid)
                && prev_tid != tid
            {
                return Err(StaleFetchReason::ConflictingDuplicateTunnelLinkage {
                    iface: alias.to_owned(),
                    first_tunnel: prev_tid.to_owned(),
                    second_tunnel: tid.to_owned(),
                });
            }
        }

        // Сверка `tunnels.iface <-> interfaces[id].kernel`.
        if let Some(ndms_id) = effective_ndms
            && let Some(iface_snap) = iface_by_id.get(ndms_id)
            && let Some(reg_kernel) = iface_snap
                .kernel
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            && let Some(tk) = t_kernel
            && tk != reg_kernel
        {
            return Err(StaleFetchReason::ConflictingTunnelInterfaceLinkage {
                tunnel_id: tid.to_owned(),
                details: format!(
                    "туннель указывает kernel '{tk}' для '{ndms_id}', но карта интерфейсов ядра содержит '{reg_kernel}'"
                ),
            });
        }

        // Сверка `tunnels.kernel_iface <-> interfaces[kernel].id`.
        if let Some(tk) = t_kernel
            && let Some(iface_snap) = iface_by_kernel.get(tk)
            && let Some(ndms_id) = effective_ndms
            && iface_snap.id.trim() != ndms_id
            && sys_short != Some(iface_snap.id.trim())
        {
            return Err(StaleFetchReason::ConflictingTunnelInterfaceLinkage {
                tunnel_id: tid.to_owned(),
                details: format!(
                    "kernel '{tk}' в карте интерфейсов принадлежит '{}', а туннель ссылается на '{ndms_id}'",
                    iface_snap.id
                ),
            });
        }
    }

    Ok(())
}

/// Разрешает все включённые исходящие каналы конфигурации по проверенным данным
/// `GET /tunnels` и `GET /ndms/interfaces` (`B32`, `B34`, `B36`, `B37`).
///
/// Гарантии:
/// - для привязанных к туннелю или интерфейсу каналов всегда берётся актуальное имя ядра Linux
///   из свежих ответов ядра, а не устаревшая привязка;
/// - отсутствующий, удалённый, серверный, устаревший или остановленный туннель никогда не
///   подменяется прямым WAN-маршрутом;
/// - деградация туннеля (например, `state = "error"` / `error_reason` от общего `PingCheck` ядра
///   при поднятом интерфейсе) классифицируется через `classify_upstream_health` как `Degraded`.
pub fn resolve_upstreams_from_fetched<R: TelegramRuntimeActions>(
    cfg: &TelegramConfig,
    tunnels: &[CoreTunnelView],
    interfaces: &[CoreInterfaceSnapshot],
    runtime: &mut R,
    dummy_secret: &MtProtoSecret,
) -> ResolvedEgressSnapshot {
    let enabled = cfg.enabled_upstreams();
    if enabled.is_empty() {
        return ResolvedEgressSnapshot {
            bound_upstreams: Vec::new(),
            health: UpstreamHealthStatus::InterfaceDown,
            bound_tunnels: BTreeSet::new(),
            bound_ifaces: BTreeSet::new(),
            blocked_dependency: None,
            issues: vec!["не включён ни один исходящий канал".to_owned()],
        };
    }

    struct ResolvedEntry {
        spec: UpstreamSpec,
        tunnel_id: Option<String>,
        ifaces: Vec<String>,
    }

    let mut healthy_entries: Vec<ResolvedEntry> = Vec::new();
    let mut degraded_entries: Vec<ResolvedEntry> = Vec::new();
    let mut outcomes: Vec<UpstreamProbeOutcome> = Vec::with_capacity(enabled.len());
    let mut issues: Vec<String> = Vec::new();
    let mut first_missing_dep: Option<CoreDependency> = None;

    for upstream in enabled {
        let dev = upstream.device.trim();
        if dev.is_empty() || dev == "direct" {
            let mut spec = upstream.clone();
            spec.device.clear();
            healthy_entries.push(ResolvedEntry {
                spec,
                tunnel_id: None,
                ifaces: Vec::new(),
            });
            outcomes.push(UpstreamProbeOutcome {
                interface_up: true,
                dc_reachable: true,
            });
            continue;
        }

        if is_firc_router_egress(dev) {
            issues.push(EgressError::FircRouterRetired.to_string());
            outcomes.push(UpstreamProbeOutcome {
                interface_up: false,
                dc_reachable: false,
            });
            continue;
        }
        if is_legacy_egress(dev) {
            issues.push(
                EgressError::LegacyEgressRetired {
                    egress_id: dev.to_owned(),
                }
                .to_string(),
            );
            outcomes.push(UpstreamProbeOutcome {
                interface_up: false,
                dc_reachable: false,
            });
            continue;
        }

        let matched_tunnels = find_matching_tunnel_views_with_interfaces(dev, tunnels, interfaces);
        if !matched_tunnels.is_empty() {
            let Some(view) = select_unambiguous_core_tunnel(&matched_tunnels, interfaces) else {
                issues.push(
                    EgressError::TunnelDegraded {
                        iface: dev.to_owned(),
                        status: "ambiguous".to_owned(),
                    }
                    .to_string(),
                );
                outcomes.push(UpstreamProbeOutcome {
                    interface_up: false,
                    dc_reachable: false,
                });
                continue;
            };
            let tunnel = &view.tunnel;
            let enriched = enrich_tunnel_from_interfaces(tunnel, interfaces);
            let resolved_kernel = match resolve_egress(dev, std::slice::from_ref(&enriched)) {
                Ok(ResolvedEgress::Interface(k)) => k,
                Ok(ResolvedEgress::Direct) => {
                    issues.push(format!("некорректное разрешение выхода '{dev}' в direct"));
                    outcomes.push(UpstreamProbeOutcome {
                        interface_up: false,
                        dc_reachable: false,
                    });
                    continue;
                }
                Err(err) => {
                    first_missing_dep.get_or_insert_with(|| CoreDependency::Tunnel {
                        id: tunnel.id.clone(),
                    });
                    issues.push(err.to_string());
                    outcomes.push(UpstreamProbeOutcome {
                        interface_up: false,
                        dc_reachable: false,
                    });
                    continue;
                }
            };

            let iface_entry = find_interface_for_tunnel(tunnel, &resolved_kernel, interfaces);
            let Some(iface_snap) = iface_entry else {
                first_missing_dep.get_or_insert_with(|| CoreDependency::Tunnel {
                    id: tunnel.id.clone(),
                });
                issues.push(format!(
                    "интерфейс туннеля '{}' ({resolved_kernel}) отсутствует в карте интерфейсов ядра",
                    tunnel.id
                ));
                outcomes.push(UpstreamProbeOutcome {
                    interface_up: false,
                    dc_reachable: false,
                });
                continue;
            };
            if !iface_snap.is_usable_egress() {
                first_missing_dep.get_or_insert_with(|| CoreDependency::Tunnel {
                    id: tunnel.id.clone(),
                });
                issues.push(format!(
                    "интерфейс туннеля '{}' ({resolved_kernel}) не готов к выходу",
                    tunnel.id
                ));
                outcomes.push(UpstreamProbeOutcome {
                    interface_up: false,
                    dc_reachable: false,
                });
                continue;
            }

            if let Err(raw) = runtime.check_egress_device(&resolved_kernel) {
                let clean = redact_secrets_from_message(&raw, &[cfg], Some(dummy_secret));
                first_missing_dep.get_or_insert_with(|| CoreDependency::Tunnel {
                    id: tunnel.id.clone(),
                });
                issues.push(format!("{resolved_kernel}: {clean}"));
                outcomes.push(UpstreamProbeOutcome {
                    interface_up: false,
                    dc_reachable: false,
                });
                continue;
            }

            let mut bound_spec = upstream.clone();
            bound_spec.device = resolved_kernel.clone();

            let mut tracked_ifaces = vec![resolved_kernel, iface_snap.id.clone()];
            let raw_iface = tunnel.iface.trim();
            if !raw_iface.is_empty() {
                tracked_ifaces.push(raw_iface.to_owned());
            }

            if view.has_error_state() {
                let raw_reason = view
                    .error_reason
                    .as_deref()
                    .filter(|r| !r.trim().is_empty())
                    .unwrap_or("ошибка туннеля ядра");
                let clean = redact_secrets_from_message(raw_reason, &[cfg], Some(dummy_secret));
                issues.push(format!("туннель '{}': {clean}", tunnel.id));
                degraded_entries.push(ResolvedEntry {
                    spec: bound_spec,
                    tunnel_id: Some(tunnel.id.clone()),
                    ifaces: tracked_ifaces,
                });
                outcomes.push(UpstreamProbeOutcome {
                    interface_up: true,
                    dc_reachable: false,
                });
            } else {
                healthy_entries.push(ResolvedEntry {
                    spec: bound_spec,
                    tunnel_id: Some(tunnel.id.clone()),
                    ifaces: tracked_ifaces,
                });
                outcomes.push(UpstreamProbeOutcome {
                    interface_up: true,
                    dc_reachable: true,
                });
            }
            continue;
        }

        if is_internal_or_unsafe_egress_name(dev) {
            issues.push(
                EgressError::InternalOrServerInterface {
                    egress_id: dev.to_owned(),
                }
                .to_string(),
            );
            outcomes.push(UpstreamProbeOutcome {
                interface_up: false,
                dc_reachable: false,
            });
            continue;
        }
        if !is_valid_upstream_device_name(dev) {
            issues.push(
                EgressError::InvalidDeviceName {
                    device: dev.to_owned(),
                }
                .to_string(),
            );
            outcomes.push(UpstreamProbeOutcome {
                interface_up: false,
                dc_reachable: false,
            });
            continue;
        }

        if looks_like_tunnel_ref(dev) {
            first_missing_dep.get_or_insert_with(|| CoreDependency::Tunnel {
                id: dev.to_owned(),
            });
            issues.push(format!("туннель '{dev}' отсутствует в свежем списке туннелей ядра"));
            outcomes.push(UpstreamProbeOutcome {
                interface_up: false,
                dc_reachable: false,
            });
            continue;
        }

        let matched_ifaces = find_matching_interfaces(dev, interfaces);
        if matched_ifaces.is_empty() {
            first_missing_dep.get_or_insert_with(|| CoreDependency::Iface {
                id: dev.to_owned(),
            });
            issues.push(format!("интерфейс '{dev}' отсутствует в свежей карте интерфейсов ядра"));
            outcomes.push(UpstreamProbeOutcome {
                interface_up: false,
                dc_reachable: false,
            });
            continue;
        }
        if matched_ifaces.len() > 1 {
            issues.push(
                EgressError::TunnelDegraded {
                    iface: dev.to_owned(),
                    status: "ambiguous".to_owned(),
                }
                .to_string(),
            );
            outcomes.push(UpstreamProbeOutcome {
                interface_up: false,
                dc_reachable: false,
            });
            continue;
        }
        let iface_snap = matched_ifaces[0];

        let kernel_iface = iface_snap
            .kernel
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(iface_snap.id.as_str())
            .to_owned();

        if is_internal_or_unsafe_egress_name(&iface_snap.id)
            || is_internal_or_unsafe_egress_name(&kernel_iface)
            || is_owned_by_server_tunnel(&iface_snap.id, &kernel_iface, tunnels)
        {
            issues.push(
                EgressError::InternalOrServerInterface {
                    egress_id: dev.to_owned(),
                }
                .to_string(),
            );
            outcomes.push(UpstreamProbeOutcome {
                interface_up: false,
                dc_reachable: false,
            });
            continue;
        }
        if !is_valid_upstream_device_name(&kernel_iface) {
            issues.push(
                EgressError::InvalidDeviceName {
                    device: kernel_iface,
                }
                .to_string(),
            );
            outcomes.push(UpstreamProbeOutcome {
                interface_up: false,
                dc_reachable: false,
            });
            continue;
        }

        if !iface_snap.is_usable_egress() {
            first_missing_dep.get_or_insert_with(|| CoreDependency::Iface {
                id: iface_snap.id.clone(),
            });
            issues.push(format!("интерфейс '{}' не готов к выходу", iface_snap.id));
            outcomes.push(UpstreamProbeOutcome {
                interface_up: false,
                dc_reachable: false,
            });
            continue;
        }

        if let Err(raw) = runtime.check_egress_device(&kernel_iface) {
            let clean = redact_secrets_from_message(&raw, &[cfg], Some(dummy_secret));
            first_missing_dep.get_or_insert_with(|| CoreDependency::Iface {
                id: iface_snap.id.clone(),
            });
            issues.push(format!("{kernel_iface}: {clean}"));
            outcomes.push(UpstreamProbeOutcome {
                interface_up: false,
                dc_reachable: false,
            });
            continue;
        }

        let mut bound_spec = upstream.clone();
        bound_spec.device = kernel_iface.clone();
        healthy_entries.push(ResolvedEntry {
            spec: bound_spec,
            tunnel_id: None,
            ifaces: vec![kernel_iface, iface_snap.id.clone()],
        });
        outcomes.push(UpstreamProbeOutcome {
            interface_up: true,
            dc_reachable: true,
        });
    }

    let health = classify_upstream_health(&outcomes);
    let chosen = if !healthy_entries.is_empty() {
        healthy_entries
    } else {
        degraded_entries
    };

    let mut bound_upstreams = Vec::with_capacity(chosen.len());
    let mut bound_tunnels = BTreeSet::new();
    let mut bound_ifaces = BTreeSet::new();
    for entry in chosen {
        bound_upstreams.push(entry.spec);
        if let Some(tid) = entry.tunnel_id {
            bound_tunnels.insert(tid);
        }
        for ifc in entry.ifaces {
            if !ifc.is_empty() {
                bound_ifaces.insert(ifc);
            }
        }
    }

    let blocked_dependency = if bound_upstreams.is_empty() {
        first_missing_dep
    } else {
        None
    };

    ResolvedEgressSnapshot {
        bound_upstreams,
        health,
        bound_tunnels,
        bound_ifaces,
        blocked_dependency,
        issues,
    }
}

impl TelegramOrchestrator {
    /// Фиксирует новое подключение `connected`, увеличивает локальную эпоху подключения
    /// и локальное поколение запроса, автоматически инвалидируя все прежние чтения (`MODULES.md §2`).
    pub fn record_core_connected(&mut self, instance_id: &str) -> Result<u64, StaleFetchReason> {
        let trimmed = instance_id.trim();
        if trimmed.is_empty() {
            return Err(StaleFetchReason::UnconfirmedConnectionInstance);
        }
        self.connection_epoch = self.connection_epoch.saturating_add(1);
        self.local_fetch_generation = self.local_fetch_generation.saturating_add(1);
        self.core_instance_id = Some(trimmed.to_owned());
        Ok(self.connection_epoch)
    }

    /// Выдаёт новый локальный маркер запроса для неатомарных чтений `GET /tunnels` + `GET /ndms/interfaces`.
    ///
    /// Все ранее выданные маркеры немедленно становятся устаревшими.
    pub fn begin_core_fetch(&mut self, active_instance: Option<&str>) -> LocalFetchToken {
        self.local_fetch_generation = self.local_fetch_generation.saturating_add(1);
        LocalFetchToken {
            request_generation: self.local_fetch_generation,
            connection_epoch: self.connection_epoch,
            connection_instance: active_instance
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        }
    }

    /// Выполняет два отдельных неатомарных чтения (`GET /tunnels`, затем `GET /ndms/interfaces`),
    /// проверяя неизменность подтверждённого `instance_id` подключения до, между и после чтений.
    pub fn fetch_core_state<C: TelegramCoreBridge>(
        &mut self,
        core: &mut C,
        secret_scope: &[&TelegramConfig],
    ) -> Result<FetchedCoreState, CoreEventError> {
        let instance_before = core
            .active_connection_instance()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let token = self.begin_core_fetch(instance_before.as_deref());

        let Some(expected_before) = instance_before else {
            return Err(CoreEventError::StaleFetch {
                reason: Box::new(StaleFetchReason::UnconfirmedConnectionInstance),
            });
        };

        let tunnels = core.list_tunnels().map_err(|raw| CoreEventError::FetchUnavailable {
            reason: self.redact(&raw, secret_scope),
        })?;

        // Подтверждаем `instance_id` между двумя отдельными GET-запросами.
        let instance_mid = core
            .active_connection_instance()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match instance_mid {
            None => {
                return Err(CoreEventError::StaleFetch {
                    reason: Box::new(StaleFetchReason::UnconfirmedConnectionInstance),
                });
            }
            Some(mid) if mid != expected_before => {
                return Err(CoreEventError::StaleFetch {
                    reason: Box::new(StaleFetchReason::ConnectionInstanceMismatch {
                        expected: expected_before,
                        observed: mid.to_owned(),
                    }),
                });
            }
            Some(_) => {}
        }

        let interfaces = core
            .list_interfaces()
            .map_err(|raw| CoreEventError::FetchUnavailable {
                reason: self.redact(&raw, secret_scope),
            })?;

        let observed_instance_after = core
            .active_connection_instance()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        Ok(FetchedCoreState {
            token,
            tunnels,
            interfaces,
            observed_instance_after,
        })
    }

    /// Стартовая сходимость с ядром (`MODULES.md §4`, `B42`–`B44`, `B51`, `B85`, `B106`, `B107`):
    ///
    /// - сообщает ядру пустой список собственных NDMS-интерфейсов;
    /// - загружает и проверяет каноническую конфигурацию (при ошибке переходит в `recovery_required`
    ///   без отзыва публикаций ядра);
    /// - при `enabled = false` останавливает локальных исполнителей, **явно отзывает** маршруты
    ///   (`WebDisabledByConfig`) и снимает собственный WAN-хук и правила;
    /// - при `enabled = true` подтверждает `instance_id` подключения, выполняет отдельные
    ///   `GET /tunnels` и `GET /ndms/interfaces` с проверкой связок и локального поколения,
    ///   при сбое или противоречивом/устаревшем чтении отказывает без экспозиции WAN/ingress и
    ///   без отзыва публикаций ядра, а при недоступности всех выходов переходит в `Blocked`.
    pub fn converge_on_start_with_core<R, FW, C>(
        &mut self,
        env: &mut CoreExecutionEnv<'_, R, FW, C>,
        now_unix_secs: i64,
    ) -> Result<CoreStartReport, CoreEventError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
        C: TelegramCoreBridge,
    {
        env.core.report_owned_interfaces(&[]);

        let prev_config = self.active_config.snapshot_copy();
        let loaded = match env.runtime.load_last_good_config() {
            Ok(cfg) => cfg,
            Err(raw) => {
                let reason = self.redact(&raw, &[&prev_config]);
                let _ = env.runtime.stop_mux();
                let _ = env.runtime.stop_tproxy();
                let _ = env.runtime.stop_mtg();
                self.last_observed_runtime = env.runtime.capture_running_state();
                let entered_now = !self.recovery_required;
                self.enter_recovery(&reason, &[&prev_config], None);
                if entered_now {
                    emit_invalidation(env.core, TelegramResourceKey::Status, "startup_recovery");
                }
                return Err(CoreEventError::Candidate(Box::new(
                    CandidateError::StartupConfigLoad { reason },
                )));
            }
        };

        let secret_scope = [&prev_config, &loaded];
        if let Err(reason) =
            validate_loaded_config_for_start(&loaded, &secret_scope, &self.options.dummy_secret)
        {
            let _ = env.runtime.stop_mux();
            let _ = env.runtime.stop_tproxy();
            let _ = env.runtime.stop_mtg();
            self.last_observed_runtime = env.runtime.capture_running_state();
            let entered_now = !self.recovery_required;
            self.enter_recovery(&reason, &secret_scope, None);
            if entered_now {
                emit_invalidation(env.core, TelegramResourceKey::Status, "startup_recovery");
            }
            return Err(CoreEventError::Candidate(Box::new(
                CandidateError::StartupConfigLoad { reason },
            )));
        }

        // Подтверждаем подключение к ядру (после `connected`, `MODULES.md §4` шаг 3).
        if let Some(inst) = env
            .core
            .active_connection_instance()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        {
            if self.core_instance_id.as_deref() != Some(inst.as_str())
                || self.connection_epoch == 0
            {
                let _ = self.record_core_connected(&inst);
            }
        } else if loaded.enabled {
            return Err(CoreEventError::StaleFetch {
                reason: Box::new(StaleFetchReason::UnconfirmedConnectionInstance),
            });
        }

        self.active_config = loaded;
        self.recovery_required = false;
        self.last_recovery_error = None;
        self.last_good_snapshot = None;
        self.clear_stage();

        self.converge_active_with_core_fetch(env, now_unix_secs, "start_converged")
    }

    /// Обрабатывает входящее событие ядра (`connected`, `iface.changed`, `tunnel.changed`,
    /// `tunnel.deleted`, `module.changed`, `viewers`) через два отдельных неатомарных чтения
    /// `GET /tunnels` и `GET /ndms/interfaces` с подтверждением `instance_id` и локального поколения.
    pub fn handle_core_event<R, FW, C>(
        &mut self,
        event: &CoreEvent,
        env: &mut CoreExecutionEnv<'_, R, FW, C>,
        now_unix_secs: i64,
    ) -> Result<CoreEventReport, CoreEventError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
        C: TelegramCoreBridge,
    {
        if let CoreEvent::Viewers { present } = event {
            self.viewers_present = *present;
            return Ok(self.event_report(
                CoreEventOutcome::ViewersUpdated { present: *present },
                None,
                None,
                Vec::new(),
            ));
        }

        if self.recovery_required {
            return Ok(self.event_report(
                CoreEventOutcome::IgnoredInRecovery,
                None,
                None,
                Vec::new(),
            ));
        }

        if self.has_active_stage() {
            return Ok(self.event_report(
                CoreEventOutcome::DeferredDuringStagedTransaction,
                None,
                None,
                Vec::new(),
            ));
        }
        if !self.active_config.enabled {
            return Ok(self.event_report(CoreEventOutcome::NoOp, None, None, Vec::new()));
        }

        if matches!(event, CoreEvent::ModuleChanged { .. }) {
            return Ok(self.event_report(CoreEventOutcome::NoOp, None, None, Vec::new()));
        }

        let cfg = self.active_config.snapshot_copy();
        let secret_scope = [&cfg];

        // При `connected` подтверждаем `instance_id` и продвигаем эпоху подключения,
        // инвалидируя все старые чтения до переподключения.
        if let CoreEvent::Connected { instance_id, .. } = event {
            let trimmed = instance_id.trim();
            if trimmed.is_empty() {
                return Ok(self.event_report(
                    CoreEventOutcome::PreservedLastGoodOnStaleFetch {
                        reason: Box::new(StaleFetchReason::UnconfirmedConnectionInstance),
                    },
                    None,
                    None,
                    Vec::new(),
                ));
            }
            if let Some(active) = env
                .core
                .active_connection_instance()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if active != trimmed {
                    return Ok(self.event_report(
                        CoreEventOutcome::PreservedLastGoodOnStaleFetch {
                            reason: Box::new(StaleFetchReason::ConnectionInstanceMismatch {
                                expected: active.to_owned(),
                                observed: trimmed.to_owned(),
                            }),
                        },
                        None,
                        None,
                        Vec::new(),
                    ));
                }
            } else {
                return Ok(self.event_report(
                    CoreEventOutcome::PreservedLastGoodOnStaleFetch {
                        reason: Box::new(StaleFetchReason::UnconfirmedConnectionInstance),
                    },
                    None,
                    None,
                    Vec::new(),
                ));
            }
            let _ = self.record_core_connected(trimmed);
        }

        if !cfg.enabled {
            if matches!(event, CoreEvent::Connected { .. }) {
                let _ = env.runtime.stop_mux();
                let _ = env.runtime.stop_tproxy();
                let _ = env.runtime.stop_mtg();
                if !self.published_ingress_routes.is_empty() {
                    if let Err(ingress_err) = env
                        .core
                        .revoke_ingress_routes(ExplicitIngressRevokeReason::WebDisabledByConfig)
                    {
                        let cause = sanitize_ingress_error(
                            ingress_err,
                            &secret_scope,
                            Some(&self.options.dummy_secret),
                        );
                        return Err(CoreEventError::IngressSync {
                            cause: Box::new(cause),
                            rollback_errors: Vec::new(),
                            entered_recovery: false,
                        });
                    }
                    self.published_ingress_routes.clear();
                }
                let wan_report = reconcile_direct_wan(&cfg, env.firewall);
                self.direct_wan_error = wan_report
                    .direct_wan_error
                    .as_deref()
                    .map(|e| self.redact(e, &secret_scope));
                self.last_observed_runtime = env.runtime.capture_running_state();
                return Ok(self.event_report(
                    CoreEventOutcome::ReconciledDisabled,
                    None,
                    wan_report.wan_outcome,
                    Vec::new(),
                ));
            }
            return Ok(self.event_report(CoreEventOutcome::NoOp, None, None, Vec::new()));
        }

        let fetched = match self.fetch_core_state(env.core, &secret_scope) {
            Ok(data) => data,
            Err(CoreEventError::FetchUnavailable { reason }) => {
                return Ok(self.event_report(
                    CoreEventOutcome::PreservedLastGoodOnFetchFailure { reason },
                    None,
                    None,
                    Vec::new(),
                ));
            }
            Err(CoreEventError::StaleFetch { reason }) => {
                return Ok(self.event_report(
                    CoreEventOutcome::PreservedLastGoodOnStaleFetch { reason },
                    None,
                    None,
                    Vec::new(),
                ));
            }
            Err(other) => return Err(other),
        };

        self.apply_fetched_for_core_event(event, fetched, env, now_unix_secs)
    }

    /// Применяет заранее собранный [`FetchedCoreState`] к входящему событию ядра.
    ///
    /// Используется, когда два отдельных GET (`GET /tunnels` и `GET /ndms/interfaces`) выполнялись
    /// асинхронно или с перехлёстом: устаревший локальный маркер запроса, прежняя эпоха подключения
    /// (после `connected`), несовпадение `instance_id` или противоречивая связка туннель ↔ интерфейс
    /// отклоняются с сохранением `last-good`, собственных WAN-правил и публикаций ядра.
    pub fn apply_fetched_for_core_event<R, FW, C>(
        &mut self,
        event: &CoreEvent,
        fetched: FetchedCoreState,
        env: &mut CoreExecutionEnv<'_, R, FW, C>,
        now_unix_secs: i64,
    ) -> Result<CoreEventReport, CoreEventError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
        C: TelegramCoreBridge,
    {
        if self.recovery_required {
            return Ok(self.event_report(
                CoreEventOutcome::IgnoredInRecovery,
                None,
                None,
                Vec::new(),
            ));
        }
        if self.has_active_stage() {
            return Ok(self.event_report(
                CoreEventOutcome::DeferredDuringStagedTransaction,
                None,
                None,
                Vec::new(),
            ));
        }
        if !self.active_config.enabled {
            return Ok(self.event_report(CoreEventOutcome::NoOp, None, None, Vec::new()));
        }

        let cfg = self.active_config.snapshot_copy();
        let secret_scope = [&cfg];
        let expected_instance = self
            .core_instance_id
            .as_deref()
            .or_else(|| env.core.active_connection_instance());

        if let Err(stale_reason) = validate_fetched_core_state(
            &fetched,
            &cfg,
            FetchValidationContext {
                current_fetch_generation: self.local_fetch_generation,
                current_connection_epoch: self.connection_epoch,
                expected_instance,
                event: Some(event),
            },
        ) {
            return Ok(self.event_report(
                CoreEventOutcome::PreservedLastGoodOnStaleFetch {
                    reason: Box::new(stale_reason),
                },
                Some(fetched.token.request_generation),
                None,
                Vec::new(),
            ));
        }

        let fetch_gen = fetched.token.request_generation;
        self.last_applied_fetch_generation = fetch_gen;

        let resolved = resolve_upstreams_from_fetched(
            &cfg,
            &fetched.tunnels,
            &fetched.interfaces,
            env.runtime,
            &self.options.dummy_secret,
        );

        // Все настроенные выходы недоступны: запрещён откат на прямой WAN; гасим исполнителей и
        // закрываем прямую экспозицию WAN, сохраняя каноническую конфигурацию и публикации ядра.
        if resolved.bound_upstreams.is_empty() {
            let was_suspended = self.suspended_for_egress;
            let prev_health = self.last_upstream_status;
            let prev_dep = self.blocked_dependency.clone();

            let _ = env.runtime.stop_mux();
            let _ = env.runtime.stop_tproxy();
            let _ = env.runtime.stop_mtg();
            let (wan_outcome, wan_err) = match teardown_direct_wan(env.firewall) {
                Ok(outcome) => (Some(outcome), None),
                Err(err) => (None, Some(self.redact(&err.to_string(), &secret_scope))),
            };
            self.direct_wan_error = wan_err;
            self.last_observed_runtime = env.runtime.capture_running_state();
            self.suspended_for_egress = true;
            self.blocked_dependency = resolved.blocked_dependency.clone();
            self.last_upstream_status = UpstreamHealthStatus::InterfaceDown;
            self.last_bound_upstreams.clear();
            self.last_bound_tunnels.clear();
            self.last_bound_ifaces.clear();

            if let Some(dep) = &resolved.blocked_dependency {
                env.core.report_blocked(dep);
            }

            if !was_suspended
                || prev_health != UpstreamHealthStatus::InterfaceDown
                || prev_dep != self.blocked_dependency
            {
                emit_invalidation(
                    env.core,
                    TelegramResourceKey::Status,
                    event_invalidation_reason(event),
                );
            }

            return Ok(self.event_report(
                CoreEventOutcome::SuspendedForUnavailableEgress {
                    dependency: resolved.blocked_dependency,
                    issues: resolved.issues.clone(),
                },
                Some(fetch_gen),
                wan_outcome,
                resolved.issues,
            ));
        }

        let current_runtime = env.runtime.capture_running_state();
        self.last_observed_runtime = current_runtime;
        let needs_recovery =
            self.suspended_for_egress || !runtime_matches_enabled_scenario(current_runtime, &cfg);

        if needs_recovery {
            let mut mtproto = render_mtproto_config(&cfg, &self.options.dummy_secret, now_unix_secs)
                .map_err(|e| {
                    CoreEventError::Candidate(Box::new(CandidateError::Config(Box::new(e))))
                })?;
            mtproto.enabled_upstreams = resolved.bound_upstreams.clone();

            let artifacts =
                render_web_artifacts_for_config(&cfg, None, &self.options, now_unix_secs)
                    .map_err(|e| CoreEventError::Candidate(Box::new(e)))?;
            if cfg.is_web_enabled() {
                validate_rendered_web_artifacts(
                    &artifacts,
                    env.runtime,
                    &secret_scope,
                    &self.options.dummy_secret,
                )
                .map_err(|e| CoreEventError::Candidate(Box::new(e)))?;
                if let Err(raw) = env.runtime.apply_web_artifacts(&artifacts) {
                    return Err(CoreEventError::Candidate(Box::new(
                        CandidateError::ArtifactsApply {
                            cause: self.redact(&raw, &secret_scope),
                            rollback_errors: Vec::new(),
                            entered_recovery: false,
                        },
                    )));
                }
            }

            self.bring_up_workers_and_mux(
                &cfg,
                &mtproto,
                &artifacts,
                env.runtime,
                env.firewall,
                now_unix_secs,
            )
            .map_err(|e| CoreEventError::Candidate(Box::new(e)))?;

            let claims = desired_ingress_route_claims(&cfg);
            if !claims.is_empty()
                && let Err(ingress_err) = env.core.sync_ingress_routes(&claims)
            {
                let cause = sanitize_ingress_error(
                    ingress_err,
                    &secret_scope,
                    Some(&self.options.dummy_secret),
                );
                let rollback_errors =
                    self.stop_all_on_start_failure(env.runtime, env.firewall, &secret_scope);
                self.suspended_for_egress = true;
                return Err(CoreEventError::IngressSync {
                    cause: Box::new(cause),
                    rollback_errors,
                    entered_recovery: false,
                });
            }

            let wan_report = reconcile_direct_wan(&cfg, env.firewall);
            self.direct_wan_error = wan_report
                .direct_wan_error
                .as_deref()
                .map(|e| self.redact(e, &secret_scope));
            self.last_observed_runtime = env.runtime.capture_running_state();
            self.suspended_for_egress = false;
            self.blocked_dependency = None;
            self.last_upstream_status = resolved.health;
            self.last_bound_upstreams = resolved.bound_upstreams;
            self.last_bound_tunnels = resolved.bound_tunnels;
            self.last_bound_ifaces = resolved.bound_ifaces;
            self.published_ingress_routes = claims;

            emit_invalidation(env.core, TelegramResourceKey::Status, "egress_recovered");

            return Ok(self.event_report(
                CoreEventOutcome::RecoveredFromEgressSuspension,
                Some(fetch_gen),
                wan_report.wan_outcome,
                resolved.issues,
            ));
        }

        let egress_changed =
            !upstream_bindings_equal(&self.last_bound_upstreams, &resolved.bound_upstreams);
        let prev_health = self.last_upstream_status;
        let prev_wan_err = self.direct_wan_error.clone();

        if egress_changed {
            let mut mtproto = render_mtproto_config(&cfg, &self.options.dummy_secret, now_unix_secs)
                .map_err(|e| {
                    CoreEventError::Candidate(Box::new(CandidateError::Config(Box::new(e))))
                })?;
            mtproto.enabled_upstreams = resolved.bound_upstreams.clone();

            if let Err(raw) = env.runtime.apply_mtg(&cfg, &mtproto) {
                let cause = self.redact(&raw, &secret_scope);
                let (rollback_errors, entered_recovery) =
                    self.rollback_failed_egress_rebind(&cfg, current_runtime, env, now_unix_secs);
                return Err(CoreEventError::Candidate(Box::new(
                    CandidateError::WorkersApply {
                        cause,
                        rollback_errors,
                        entered_recovery,
                    },
                )));
            }

            self.last_bound_upstreams = resolved.bound_upstreams;
            self.last_bound_tunnels = resolved.bound_tunnels;
            self.last_bound_ifaces = resolved.bound_ifaces;
        } else {
            self.last_bound_tunnels = resolved.bound_tunnels;
            self.last_bound_ifaces = resolved.bound_ifaces;
        }

        let mut ingress_synced = false;
        if matches!(event, CoreEvent::Connected { .. }) {
            let claims = desired_ingress_route_claims(&cfg);
            if !claims.is_empty() {
                if let Err(ingress_err) = env.core.sync_ingress_routes(&claims) {
                    let cause = sanitize_ingress_error(
                        ingress_err,
                        &secret_scope,
                        Some(&self.options.dummy_secret),
                    );
                    return Err(CoreEventError::IngressSync {
                        cause: Box::new(cause),
                        rollback_errors: Vec::new(),
                        entered_recovery: false,
                    });
                }
                self.published_ingress_routes = claims;
                ingress_synced = true;
            }
        }

        let should_reconcile_wan = matches!(
            event,
            CoreEvent::Connected { .. } | CoreEvent::IfaceChanged { .. }
        ) || self.direct_wan_error.is_some();

        let (wan_reconciled, wan_outcome) = if should_reconcile_wan {
            let wan_report = reconcile_direct_wan(&cfg, env.firewall);
            self.direct_wan_error = wan_report
                .direct_wan_error
                .as_deref()
                .map(|e| self.redact(e, &secret_scope));
            (true, wan_report.wan_outcome)
        } else {
            (false, None)
        };

        self.last_upstream_status = resolved.health;
        self.last_observed_runtime = env.runtime.capture_running_state();

        if egress_changed
            || self.last_upstream_status != prev_health
            || self.direct_wan_error != prev_wan_err
            || ingress_synced
        {
            emit_invalidation(
                env.core,
                TelegramResourceKey::Status,
                event_invalidation_reason(event),
            );
        }

        Ok(self.event_report(
            CoreEventOutcome::Reconciled {
                egress_rebound: egress_changed,
                wan_reconciled,
                ingress_synced,
            },
            Some(fetch_gen),
            wan_outcome,
            resolved.issues,
        ))
    }

    /// Применяет кандидата с подтверждением подключения и двух отдельных чтений ядра,
    /// разрешением egress без подмены на WAN и синхронизацией/явным отзывом в общем входе ядра
    /// (`B12`, `B34`, `B42`–`B44`, `B50`, `B51`, `B85`, `B93`, `B100`, `B110`).
    pub fn apply_candidate_with_core<R, FW, C>(
        &mut self,
        tx_id: &str,
        raw_candidate: TelegramConfig,
        env: &mut CoreExecutionEnv<'_, R, FW, C>,
        now_unix_secs: i64,
    ) -> Result<CoreCandidateApplyReport, CoreEventError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
        C: TelegramCoreBridge,
    {
        self.ensure_not_in_recovery()
            .map_err(|e| CoreEventError::Candidate(Box::new(e)))?;
        self.ensure_no_active_stage()
            .map_err(|e| CoreEventError::Candidate(Box::new(e)))?;
        if !is_valid_candidate_tx_id(tx_id) {
            return Err(CoreEventError::Candidate(Box::new(
                CandidateError::InvalidTxId {
                    tx_id: tx_id.to_owned(),
                },
            )));
        }

        let normalized = normalize_candidate_config(&self.active_config, raw_candidate, now_unix_secs);
        if normalized.schema > CURRENT_SCHEMA_VERSION {
            return Err(CoreEventError::Candidate(Box::new(CandidateError::Config(
                Box::new(ConfigError::UnsupportedSchema {
                    found: normalized.schema,
                    expected: CURRENT_SCHEMA_VERSION,
                }),
            ))));
        }
        validate_direct_port_transition(&self.active_config, &normalized, &self.options.port_policy)
            .map_err(|e| CoreEventError::Candidate(Box::new(CandidateError::Port(Box::new(e)))))?;
        validate_upstreams(&normalized.upstreams)
            .map_err(|e| CoreEventError::Candidate(Box::new(CandidateError::Egress(Box::new(e)))))?;
        validate_ports_and_upstreams(&normalized)
            .map_err(|e| CoreEventError::Candidate(Box::new(CandidateError::Port(Box::new(e)))))?;

        let prev_config = self.active_config.snapshot_copy();
        let prev_bound_upstreams = self.last_bound_upstreams.clone();
        let prev_bound_tunnels = self.last_bound_tunnels.clone();
        let prev_bound_ifaces = self.last_bound_ifaces.clone();
        let prev_upstream_status = self.last_upstream_status;
        let prev_suspended = self.suspended_for_egress;
        let prev_blocked = self.blocked_dependency.clone();
        let prev_routes = self.published_ingress_routes.clone();

        let (fetch_gen_opt, resolved_opt) = if normalized.enabled {
            let secret_scope = [&prev_config, &normalized];
            let fetched = self.fetch_core_state(env.core, &secret_scope)?;
            let expected_instance = self
                .core_instance_id
                .as_deref()
                .or_else(|| env.core.active_connection_instance());
            validate_fetched_core_state(
                &fetched,
                &normalized,
                FetchValidationContext {
                    current_fetch_generation: self.local_fetch_generation,
                    current_connection_epoch: self.connection_epoch,
                    expected_instance,
                    event: None,
                },
            )
            .map_err(|reason| CoreEventError::StaleFetch {
                reason: Box::new(reason),
            })?;

            let resolved = resolve_upstreams_from_fetched(
                &normalized,
                &fetched.tunnels,
                &fetched.interfaces,
                env.runtime,
                &self.options.dummy_secret,
            );
            if resolved.bound_upstreams.is_empty() {
                return Err(CoreEventError::EgressUnavailable {
                    dependency: resolved.blocked_dependency,
                    details: resolved.issues.join("; "),
                });
            }
            (Some(fetched.token.request_generation), Some(resolved))
        } else {
            (None, None)
        };

        let resolved_upstreams = resolved_opt.as_ref().map(|r| r.bound_upstreams.clone());
        let handle = self
            .stage_candidate_inner(
                tx_id,
                normalized.clone(),
                resolved_upstreams,
                env.runtime,
                now_unix_secs,
            )
            .map_err(|e| CoreEventError::Candidate(Box::new(e)))?;

        let apply_report =
            match self.commit_staged(&handle, env.runtime, env.firewall, now_unix_secs) {
                Ok(rep) => rep,
                Err(err) => {
                    if err.entered_recovery() {
                        emit_invalidation(
                            env.core,
                            TelegramResourceKey::Status,
                            "rollback_recovery",
                        );
                    }
                    return Err(CoreEventError::Candidate(Box::new(err)));
                }
            };

        let claims = apply_report.desired_ingress_routes.clone();
        let mut ingress_revoke_warning = None;
        if !claims.is_empty() {
            if let Err(ingress_err) = env.core.sync_ingress_routes(&claims) {
                let secret_scope = [&prev_config, &normalized];
                let cause = sanitize_ingress_error(
                    ingress_err,
                    &secret_scope,
                    Some(&self.options.dummy_secret),
                );
                let (rollback_errors, entered_recovery) =
                    match self.rollback_staged(&handle, env.runtime, env.firewall, now_unix_secs) {
                        Ok(_) => (Vec::new(), false),
                        Err(rb_err) => {
                            let entered = rb_err.entered_recovery();
                            (vec![rb_err.to_string()], entered)
                        }
                    };
                self.last_bound_upstreams = prev_bound_upstreams;
                self.last_bound_tunnels = prev_bound_tunnels;
                self.last_bound_ifaces = prev_bound_ifaces;
                self.last_upstream_status = prev_upstream_status;
                self.suspended_for_egress = prev_suspended;
                self.blocked_dependency = prev_blocked;
                self.published_ingress_routes = prev_routes;
                if entered_recovery {
                    emit_invalidation(env.core, TelegramResourceKey::Status, "rollback_recovery");
                }
                return Err(CoreEventError::IngressSync {
                    cause: Box::new(cause),
                    rollback_errors,
                    entered_recovery,
                });
            }
            self.published_ingress_routes = claims;
        } else if !self.published_ingress_routes.is_empty() || !normalized.is_web_enabled() {
            // Явный отзыв при выключении сервиса или переходе в `direct_fake_tls` (`B93`).
            match env
                .core
                .revoke_ingress_routes(ExplicitIngressRevokeReason::WebDisabledByConfig)
            {
                Ok(()) => self.published_ingress_routes.clear(),
                Err(ingress_err) => {
                    let secret_scope = [&prev_config, &normalized];
                    let cause = sanitize_ingress_error(
                        ingress_err,
                        &secret_scope,
                        Some(&self.options.dummy_secret),
                    );
                    ingress_revoke_warning = Some(cause.to_string());
                }
            }
        }

        self.finalize_staged(&handle)
            .map_err(|e| CoreEventError::Candidate(Box::new(e)))?;

        if let Some(fetch_gen) = fetch_gen_opt {
            self.last_applied_fetch_generation = fetch_gen;
        }
        if let Some(resolved) = resolved_opt {
            self.last_upstream_status = resolved.health;
            self.last_bound_upstreams = resolved.bound_upstreams;
            self.last_bound_tunnels = resolved.bound_tunnels;
            self.last_bound_ifaces = resolved.bound_ifaces;
        } else {
            self.last_upstream_status = UpstreamHealthStatus::Ok;
            self.last_bound_upstreams.clear();
            self.last_bound_tunnels.clear();
            self.last_bound_ifaces.clear();
        }
        self.suspended_for_egress = false;
        self.blocked_dependency = None;

        emit_invalidation(env.core, TelegramResourceKey::Config, "candidate_applied");
        emit_invalidation(env.core, TelegramResourceKey::Status, "candidate_applied");

        Ok(CoreCandidateApplyReport {
            apply: apply_report,
            local_fetch_generation: fetch_gen_opt,
            upstream_status: self.last_upstream_status,
            bound_egress_targets: self.bound_egress_targets(),
            synced_ingress_routes: self.published_ingress_routes.clone(),
            ingress_revoke_warning,
        })
    }

    /// Недеструктивное восстановление последнего рабочего состояния с проверкой свежих
    /// неатомарных чтений ядра (`B51`, `B88`, `B89`, `B110`).
    ///
    /// При отказе загрузки, проверки или свежих чтений работающие исполнители, WAN-файрвол
    /// и публикации ядра не затрагиваются, а флаг `recovery_required` сохраняется.
    pub fn recover_last_good_with_core<R, FW, C>(
        &mut self,
        env: &mut CoreExecutionEnv<'_, R, FW, C>,
        now_unix_secs: i64,
    ) -> Result<CoreRecoveryReport, CoreEventError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
        C: TelegramCoreBridge,
    {
        if !self.recovery_required {
            self.last_observed_runtime = env.runtime.capture_running_state();
            return Ok(CoreRecoveryReport {
                was_in_recovery: false,
                start_report: None,
            });
        }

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

        let loaded = match env.runtime.load_last_good_config() {
            Ok(cfg) => cfg,
            Err(raw) => {
                let reason = format!(
                    "загрузка конфигурации: {}",
                    self.redact(&raw, &pre_load_scope)
                );
                self.last_recovery_error = Some(reason.clone());
                self.last_observed_runtime = env.runtime.capture_running_state();
                emit_invalidation(env.core, TelegramResourceKey::Status, "recovery_failed");
                return Err(CoreEventError::Candidate(Box::new(
                    CandidateError::RecoveryRequired { reason },
                )));
            }
        };

        let mut secret_scope: Vec<&TelegramConfig> = vec![&prev_config, &loaded];
        if let Some(ref sc) = snap_config {
            secret_scope.push(sc);
        }

        if let Err(reason) =
            validate_loaded_config_for_start(&loaded, &secret_scope, &self.options.dummy_secret)
        {
            self.last_recovery_error = Some(reason.clone());
            self.last_observed_runtime = env.runtime.capture_running_state();
            emit_invalidation(env.core, TelegramResourceKey::Status, "recovery_failed");
            return Err(CoreEventError::Candidate(Box::new(
                CandidateError::RecoveryRequired { reason },
            )));
        }

        let artifacts = match render_web_artifacts_for_config(&loaded, None, &self.options, now_unix_secs) {
            Ok(a) => a,
            Err(err) => {
                let reason = self.redact(&err.to_string(), &secret_scope);
                self.last_recovery_error = Some(reason.clone());
                self.last_observed_runtime = env.runtime.capture_running_state();
                emit_invalidation(env.core, TelegramResourceKey::Status, "recovery_failed");
                return Err(CoreEventError::Candidate(Box::new(
                    CandidateError::RecoveryRequired { reason },
                )));
            }
        };
        if loaded.is_web_enabled()
            && let Err(err) = validate_rendered_web_artifacts(
                &artifacts,
                env.runtime,
                &secret_scope,
                &self.options.dummy_secret,
            )
        {
            let reason = self.redact(&err.to_string(), &secret_scope);
            self.last_recovery_error = Some(reason.clone());
            self.last_observed_runtime = env.runtime.capture_running_state();
            emit_invalidation(env.core, TelegramResourceKey::Status, "recovery_failed");
            return Err(CoreEventError::Candidate(Box::new(
                CandidateError::RecoveryRequired { reason },
            )));
        }

        // При включённой конфигурации выполняем свежие чтения и проверку связок ДО выхода из recovery.
        let prefetched = if loaded.enabled {
            if let Some(inst) = env
                .core
                .active_connection_instance()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                && (self.core_instance_id.as_deref() != Some(inst.as_str())
                    || self.connection_epoch == 0)
            {
                let _ = self.record_core_connected(&inst);
            }
            let fetched = match self.fetch_core_state(env.core, &secret_scope) {
                Ok(data) => data,
                Err(err) => {
                    self.last_recovery_error = Some(err.to_string());
                    self.last_observed_runtime = env.runtime.capture_running_state();
                    emit_invalidation(env.core, TelegramResourceKey::Status, "recovery_failed");
                    return Err(err);
                }
            };
            let expected_instance = self
                .core_instance_id
                .as_deref()
                .or_else(|| env.core.active_connection_instance());
            if let Err(stale_reason) = validate_fetched_core_state(
                &fetched,
                &loaded,
                FetchValidationContext {
                    current_fetch_generation: self.local_fetch_generation,
                    current_connection_epoch: self.connection_epoch,
                    expected_instance,
                    event: None,
                },
            ) {
                self.last_recovery_error = Some(stale_reason.to_string());
                self.last_observed_runtime = env.runtime.capture_running_state();
                emit_invalidation(env.core, TelegramResourceKey::Status, "recovery_failed");
                return Err(CoreEventError::StaleFetch {
                    reason: Box::new(stale_reason),
                });
            }
            Some(fetched)
        } else {
            None
        };

        if loaded.is_web_enabled() {
            if let Err(raw) = env.runtime.apply_web_artifacts(&artifacts) {
                let reason = format!(
                    "восстановление артефактов: {}",
                    self.redact(&raw, &secret_scope)
                );
                self.last_recovery_error = Some(reason.clone());
                self.last_observed_runtime = env.runtime.capture_running_state();
                emit_invalidation(env.core, TelegramResourceKey::Status, "recovery_failed");
                return Err(CoreEventError::Candidate(Box::new(
                    CandidateError::RecoveryRequired { reason },
                )));
            }
        } else if !loaded.enabled
            && let Some(ref prev_artifacts) = snap_artifacts
            && let Err(raw) = env.runtime.restore_web_artifacts(prev_artifacts)
        {
            let reason = format!(
                "восстановление прежних артефактов: {}",
                self.redact(&raw, &secret_scope)
            );
            self.last_recovery_error = Some(reason.clone());
            self.last_observed_runtime = env.runtime.capture_running_state();
            emit_invalidation(env.core, TelegramResourceKey::Status, "recovery_failed");
            return Err(CoreEventError::Candidate(Box::new(
                CandidateError::RecoveryRequired { reason },
            )));
        }

        self.active_config = loaded;
        self.recovery_required = false;
        self.last_recovery_error = None;
        self.last_good_snapshot = None;
        self.clear_stage();

        let report = match prefetched {
            Some(fetched) => self.converge_enabled_with_fetched(
                &fetched,
                Some(&artifacts),
                env,
                now_unix_secs,
                "recovery_succeeded",
            )?,
            None => self.converge_active_with_core_fetch(env, now_unix_secs, "recovery_succeeded")?,
        };

        Ok(CoreRecoveryReport {
            was_in_recovery: true,
            start_report: Some(report),
        })
    }

    /// Фабричный сброс модуля с **явным отзывом** (`FactoryReset`) маршрутов `telegram` в реестре
    /// общего входа ядра (чужие маршруты и общие публикации KeenDNS других владельцев не затрагиваются,
    /// `B92`, `B93`, `B109`, `B110`).
    pub fn factory_reset_with_core<R, FW, C, E>(
        &mut self,
        env: &mut CoreExecutionEnv<'_, R, FW, C>,
        entropy: &mut E,
    ) -> Result<CoreFactoryResetReport, CoreEventError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
        C: TelegramCoreBridge,
        E: EntropySource,
    {
        let prev_config = self.active_config.snapshot_copy();
        let reset = self
            .factory_reset(env.runtime, env.firewall, entropy)
            .map_err(|e| CoreEventError::Candidate(Box::new(e)))?;

        let (ingress_revoked, ingress_warning) = match env
            .core
            .revoke_ingress_routes(ExplicitIngressRevokeReason::FactoryReset)
        {
            Ok(()) => {
                self.published_ingress_routes.clear();
                (true, None)
            }
            Err(err) => {
                let cause = sanitize_ingress_error(
                    err,
                    &[&prev_config, &self.active_config],
                    Some(&self.options.dummy_secret),
                );
                (false, Some(cause.to_string()))
            }
        };

        emit_invalidation(env.core, TelegramResourceKey::Config, "factory_reset");
        emit_invalidation(env.core, TelegramResourceKey::Status, "factory_reset");

        Ok(CoreFactoryResetReport {
            reset,
            ingress_revoked,
            ingress_warning,
        })
    }

    /// Явное удаление модуля (`B109`, решения 2 и 3): останавливает локальных исполнителей,
    /// очищает артефакты, снимает собственный WAN-хук/правила и **явно отзывает** (`ModuleUninstall`)
    /// маршруты `telegram` в реестре общего входа ядра.
    pub fn uninstall_with_core<R, FW, C>(
        &mut self,
        env: &mut CoreExecutionEnv<'_, R, FW, C>,
    ) -> CoreUninstallReport
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
        C: TelegramCoreBridge,
    {
        let cfg = self.active_config.snapshot_copy();
        let secret_scope = [&cfg];
        let mut warnings = Vec::new();

        if let Err(raw) = env.runtime.stop_mux() {
            warnings.push(format!("stop mux: {}", self.redact(&raw, &secret_scope)));
        }
        if let Err(raw) = env.runtime.stop_tproxy() {
            warnings.push(format!("stop tproxy: {}", self.redact(&raw, &secret_scope)));
        }
        if let Err(raw) = env.runtime.stop_mtg() {
            warnings.push(format!("stop mtg: {}", self.redact(&raw, &secret_scope)));
        }
        if let Err(raw) = env.runtime.clear_web_artifacts() {
            warnings.push(format!(
                "clear artifacts: {}",
                self.redact(&raw, &secret_scope)
            ));
        }

        let wan_closed = match teardown_direct_wan(env.firewall) {
            Ok(_) => {
                self.direct_wan_error = None;
                true
            }
            Err(err) => {
                let clean = self.redact(&err.to_string(), &secret_scope);
                self.direct_wan_error = Some(clean.clone());
                warnings.push(format!("wan teardown: {clean}"));
                false
            }
        };

        let ingress_revoked = match env
            .core
            .revoke_ingress_routes(ExplicitIngressRevokeReason::ModuleUninstall)
        {
            Ok(()) => {
                self.published_ingress_routes.clear();
                true
            }
            Err(err) => {
                let cause = sanitize_ingress_error(
                    err,
                    &secret_scope,
                    Some(&self.options.dummy_secret),
                );
                warnings.push(format!("ingress revoke: {cause}"));
                false
            }
        };

        self.last_observed_runtime = env.runtime.capture_running_state();
        self.last_bound_upstreams.clear();
        self.last_bound_tunnels.clear();
        self.last_bound_ifaces.clear();
        self.suspended_for_egress = false;
        self.blocked_dependency = None;

        CoreUninstallReport {
            wan_closed,
            ingress_revoked,
            warnings,
            runtime_state: self.last_observed_runtime,
        }
    }

    fn converge_active_with_core_fetch<R, FW, C>(
        &mut self,
        env: &mut CoreExecutionEnv<'_, R, FW, C>,
        now_unix_secs: i64,
        invalidation_reason: &str,
    ) -> Result<CoreStartReport, CoreEventError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
        C: TelegramCoreBridge,
    {
        let cfg = self.active_config.snapshot_copy();
        let secret_scope = [&cfg];

        if !cfg.enabled {
            let _ = env.runtime.stop_mux();
            let _ = env.runtime.stop_tproxy();
            let _ = env.runtime.stop_mtg();
            if let Err(ingress_err) = env
                .core
                .revoke_ingress_routes(ExplicitIngressRevokeReason::WebDisabledByConfig)
            {
                let cause = sanitize_ingress_error(
                    ingress_err,
                    &secret_scope,
                    Some(&self.options.dummy_secret),
                );
                return Err(CoreEventError::IngressSync {
                    cause: Box::new(cause),
                    rollback_errors: Vec::new(),
                    entered_recovery: false,
                });
            }
            self.published_ingress_routes.clear();

            let wan_report = reconcile_direct_wan(&cfg, env.firewall);
            self.direct_wan_error = wan_report
                .direct_wan_error
                .as_deref()
                .map(|e| self.redact(e, &secret_scope));
            self.generation = self.generation.saturating_add(1);
            self.last_observed_runtime = env.runtime.capture_running_state();
            self.last_upstream_status = UpstreamHealthStatus::Ok;
            self.last_bound_upstreams.clear();
            self.last_bound_tunnels.clear();
            self.last_bound_ifaces.clear();
            self.suspended_for_egress = false;
            self.blocked_dependency = None;

            emit_invalidation(env.core, TelegramResourceKey::Status, invalidation_reason);

            return Ok(CoreStartReport {
                outcome: CoreStartOutcome::Disabled,
                generation: self.generation,
                local_fetch_generation: None,
                upstream_status: self.last_upstream_status,
                wan_outcome: wan_report.wan_outcome,
                direct_wan_error: self.direct_wan_error.clone(),
                runtime_state: self.last_observed_runtime,
                bound_egress_targets: Vec::new(),
                synced_ingress_routes: Vec::new(),
            });
        }

        let fetched = self.fetch_core_state(env.core, &secret_scope)?;
        let expected_instance = self
            .core_instance_id
            .as_deref()
            .or_else(|| env.core.active_connection_instance());
        validate_fetched_core_state(
            &fetched,
            &cfg,
            FetchValidationContext {
                current_fetch_generation: self.local_fetch_generation,
                current_connection_epoch: self.connection_epoch,
                expected_instance,
                event: None,
            },
        )
        .map_err(|reason| CoreEventError::StaleFetch {
            reason: Box::new(reason),
        })?;

        self.converge_enabled_with_fetched(&fetched, None, env, now_unix_secs, invalidation_reason)
    }

    fn converge_enabled_with_fetched<R, FW, C>(
        &mut self,
        fetched: &FetchedCoreState,
        precomputed_artifacts: Option<&crate::candidate::StagedWebArtifacts>,
        env: &mut CoreExecutionEnv<'_, R, FW, C>,
        now_unix_secs: i64,
        invalidation_reason: &str,
    ) -> Result<CoreStartReport, CoreEventError>
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
        C: TelegramCoreBridge,
    {
        let cfg = self.active_config.snapshot_copy();
        let secret_scope = [&cfg];

        let resolved = resolve_upstreams_from_fetched(
            &cfg,
            &fetched.tunnels,
            &fetched.interfaces,
            env.runtime,
            &self.options.dummy_secret,
        );
        let fetch_gen = fetched.token.request_generation;
        self.last_applied_fetch_generation = fetch_gen;

        if resolved.bound_upstreams.is_empty() {
            let _ = env.runtime.stop_mux();
            let _ = env.runtime.stop_tproxy();
            let _ = env.runtime.stop_mtg();
            let (wan_outcome, wan_err) = match teardown_direct_wan(env.firewall) {
                Ok(outcome) => (Some(outcome), None),
                Err(err) => (None, Some(self.redact(&err.to_string(), &secret_scope))),
            };
            self.direct_wan_error = wan_err;
            self.generation = self.generation.saturating_add(1);
            self.last_observed_runtime = env.runtime.capture_running_state();
            self.last_upstream_status = UpstreamHealthStatus::InterfaceDown;
            self.last_bound_upstreams.clear();
            self.last_bound_tunnels.clear();
            self.last_bound_ifaces.clear();
            self.suspended_for_egress = true;
            self.blocked_dependency = resolved.blocked_dependency.clone();

            // Публикации ядра НЕ отзываются при блокировке по недоступному выходу (`B108`, решение 2).
            if let Some(dep) = &resolved.blocked_dependency {
                env.core.report_blocked(dep);
            }
            emit_invalidation(env.core, TelegramResourceKey::Status, "start_blocked_egress");

            return Ok(CoreStartReport {
                outcome: CoreStartOutcome::Blocked {
                    dependency: resolved.blocked_dependency,
                    issues: resolved.issues,
                },
                generation: self.generation,
                local_fetch_generation: Some(fetch_gen),
                upstream_status: self.last_upstream_status,
                wan_outcome,
                direct_wan_error: self.direct_wan_error.clone(),
                runtime_state: self.last_observed_runtime,
                bound_egress_targets: Vec::new(),
                synced_ingress_routes: self.published_ingress_routes.clone(),
            });
        }

        let mut mtproto = render_mtproto_config(&cfg, &self.options.dummy_secret, now_unix_secs)
            .map_err(|e| CoreEventError::Candidate(Box::new(CandidateError::Config(Box::new(e)))))?;
        mtproto.enabled_upstreams = resolved.bound_upstreams.clone();

        let owned_artifacts;
        let artifacts = match precomputed_artifacts {
            Some(a) => a,
            None => {
                owned_artifacts =
                    render_web_artifacts_for_config(&cfg, None, &self.options, now_unix_secs)
                        .map_err(|e| CoreEventError::Candidate(Box::new(e)))?;
                if cfg.is_web_enabled() {
                    validate_rendered_web_artifacts(
                        &owned_artifacts,
                        env.runtime,
                        &secret_scope,
                        &self.options.dummy_secret,
                    )
                    .map_err(|e| CoreEventError::Candidate(Box::new(e)))?;
                    if let Err(raw) = env.runtime.apply_web_artifacts(&owned_artifacts) {
                        return Err(CoreEventError::Candidate(Box::new(
                            CandidateError::ArtifactsApply {
                                cause: self.redact(&raw, &secret_scope),
                                rollback_errors: Vec::new(),
                                entered_recovery: false,
                            },
                        )));
                    }
                }
                &owned_artifacts
            }
        };

        self.bring_up_workers_and_mux(
            &cfg,
            &mtproto,
            artifacts,
            env.runtime,
            env.firewall,
            now_unix_secs,
        )
        .map_err(|e| CoreEventError::Candidate(Box::new(e)))?;

        let claims = desired_ingress_route_claims(&cfg);
        if !claims.is_empty() {
            if let Err(ingress_err) = env.core.sync_ingress_routes(&claims) {
                let cause = sanitize_ingress_error(
                    ingress_err,
                    &secret_scope,
                    Some(&self.options.dummy_secret),
                );
                let rollback_errors =
                    self.stop_all_on_start_failure(env.runtime, env.firewall, &secret_scope);
                return Err(CoreEventError::IngressSync {
                    cause: Box::new(cause),
                    rollback_errors,
                    entered_recovery: false,
                });
            }
        } else if !self.published_ingress_routes.is_empty() {
            let _ = env
                .core
                .revoke_ingress_routes(ExplicitIngressRevokeReason::WebDisabledByConfig);
        }

        let wan_report = reconcile_direct_wan(&cfg, env.firewall);
        self.direct_wan_error = wan_report
            .direct_wan_error
            .as_deref()
            .map(|e| self.redact(e, &secret_scope));
        self.generation = self.generation.saturating_add(1);
        self.last_observed_runtime = env.runtime.capture_running_state();
        self.last_upstream_status = resolved.health;
        self.last_bound_upstreams = resolved.bound_upstreams;
        self.last_bound_tunnels = resolved.bound_tunnels;
        self.last_bound_ifaces = resolved.bound_ifaces;
        self.suspended_for_egress = false;
        self.blocked_dependency = None;
        self.published_ingress_routes = claims.clone();

        emit_invalidation(env.core, TelegramResourceKey::Status, invalidation_reason);

        Ok(CoreStartReport {
            outcome: CoreStartOutcome::Started,
            generation: self.generation,
            local_fetch_generation: Some(fetch_gen),
            upstream_status: self.last_upstream_status,
            wan_outcome: wan_report.wan_outcome,
            direct_wan_error: self.direct_wan_error.clone(),
            runtime_state: self.last_observed_runtime,
            bound_egress_targets: self.bound_egress_targets(),
            synced_ingress_routes: claims,
        })
    }

    fn rollback_failed_egress_rebind<R, FW, C>(
        &mut self,
        cfg: &TelegramConfig,
        prior_runtime: RuntimeRunningState,
        env: &mut CoreExecutionEnv<'_, R, FW, C>,
        now_unix_secs: i64,
    ) -> (Vec<String>, bool)
    where
        R: TelegramRuntimeActions,
        FW: WanFirewallSync,
        C: TelegramCoreBridge,
    {
        let secret_scope = [cfg];
        let mut errs = Vec::new();

        let can_restore_prior = prior_runtime.mtg_running()
            && !self.last_bound_upstreams.is_empty()
            && self.last_bound_upstreams.iter().all(|u| {
                let dev = u.device.trim();
                dev.is_empty() || env.runtime.check_egress_device(dev).is_ok()
            });

        if can_restore_prior {
            match render_mtproto_config(cfg, &self.options.dummy_secret, now_unix_secs) {
                Ok(mut prev_mtproto) => {
                    prev_mtproto.enabled_upstreams = self.last_bound_upstreams.clone();
                    if let Err(raw) = env.runtime.apply_mtg(cfg, &prev_mtproto) {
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
        } else {
            errs.extend(self.stop_all_on_start_failure(env.runtime, env.firewall, &secret_scope));
            self.suspended_for_egress = true;
            self.last_upstream_status = UpstreamHealthStatus::InterfaceDown;
        }

        self.last_observed_runtime = env.runtime.capture_running_state();
        let entered_recovery = !errs.is_empty();
        if entered_recovery {
            let artifacts =
                render_web_artifacts_for_config(cfg, None, &self.options, now_unix_secs).ok();
            let snap = artifacts.map(|a| LastGoodSnapshot {
                config: cfg.snapshot_copy(),
                artifacts: a,
            });
            self.enter_recovery(&errs.join("; "), &secret_scope, snap);
            emit_invalidation(env.core, TelegramResourceKey::Status, "rebind_recovery");
        }
        (errs, entered_recovery)
    }

    fn event_report(
        &self,
        outcome: CoreEventOutcome,
        local_fetch_generation: Option<u64>,
        wan_outcome: Option<WanFirewallSyncOutcome>,
        issues: Vec<String>,
    ) -> CoreEventReport {
        CoreEventReport {
            outcome,
            local_fetch_generation,
            upstream_status: self.last_upstream_status,
            wan_outcome,
            direct_wan_error: self.direct_wan_error.clone(),
            runtime_state: self.last_observed_runtime,
            bound_egress_targets: self.bound_egress_targets(),
            issues,
        }
    }
}

fn validate_loaded_config_for_start(
    loaded: &TelegramConfig,
    secret_scope: &[&TelegramConfig],
    dummy_secret: &MtProtoSecret,
) -> Result<(), String> {
    if loaded.schema > CURRENT_SCHEMA_VERSION {
        return Err(format!(
            "неподдерживаемая версия схемы {} (поддерживается {CURRENT_SCHEMA_VERSION})",
            loaded.schema
        ));
    }
    if let Err(err) = validate_upstreams(&loaded.upstreams) {
        return Err(redact_secrets_from_message(
            &err.to_string(),
            secret_scope,
            Some(dummy_secret),
        ));
    }
    if let Err(err) = validate_ports_and_upstreams(loaded) {
        return Err(redact_secrets_from_message(
            &err.to_string(),
            secret_scope,
            Some(dummy_secret),
        ));
    }
    Ok(())
}

fn emit_invalidation<C: TelegramCoreBridge>(
    core: &mut C,
    resource: TelegramResourceKey,
    reason: &str,
) {
    core.publish_invalidation(CoreResourceInvalidation {
        resource,
        reason: reason.to_owned(),
    });
}

fn event_invalidation_reason(event: &CoreEvent) -> &'static str {
    match event {
        CoreEvent::Connected { .. } => "core_connected",
        CoreEvent::TunnelChanged { .. } => "tunnel_changed",
        CoreEvent::TunnelDeleted { .. } => "tunnel_deleted",
        CoreEvent::IfaceChanged { .. } => "iface_changed",
        CoreEvent::ModuleChanged { .. } => "module_changed",
        CoreEvent::Viewers { .. } => "viewers_changed",
    }
}

fn sanitize_ingress_error(
    err: CoreIngressError,
    configs: &[&TelegramConfig],
    dummy_secret: Option<&MtProtoSecret>,
) -> CoreIngressError {
    match err {
        CoreIngressError::Conflict { reason } => CoreIngressError::Conflict {
            reason: redact_secrets_from_message(&reason, configs, dummy_secret),
        },
        CoreIngressError::Unavailable { reason } => CoreIngressError::Unavailable {
            reason: redact_secrets_from_message(&reason, configs, dummy_secret),
        },
    }
}

fn runtime_matches_enabled_scenario(state: RuntimeRunningState, cfg: &TelegramConfig) -> bool {
    if !cfg.enabled {
        return !state.any_running();
    }
    if cfg.is_direct_enabled() && !state.workers.direct_running {
        return false;
    }
    if cfg.is_raw_enabled() && !state.workers.raw_running {
        return false;
    }
    if cfg.is_web_enabled() {
        let port = effective_listen_port(cfg);
        if !state.workers.web_running || !state.mux_running || state.mux_port != Some(port) {
            return false;
        }
    }
    true
}

fn upstream_bindings_equal(left: &[UpstreamSpec], right: &[UpstreamSpec]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter().zip(right.iter()).all(|(a, b)| {
        a.id == b.id
            && a.kind == b.kind
            && a.device == b.device
            && a.address == b.address
            && a.username == b.username
            && a.password.as_ref().map(SecretString::expose)
                == b.password.as_ref().map(SecretString::expose)
            && a.weight == b.weight
            && a.enabled == b.enabled
    })
}

fn tunnel_matches_dev(dev: &str, t: &TunnelSnapshot) -> bool {
    let raw_iface = t.iface.trim();
    let is_system = t.kind.trim().eq_ignore_ascii_case("system");
    let kernel_iface = t
        .kernel_iface
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let matches_system_short = is_system && t.id.strip_prefix("system:") == Some(dev);
    t.id == dev || (!raw_iface.is_empty() && raw_iface == dev) || kernel_iface == Some(dev) || matches_system_short
}

fn tunnel_matches_dev_with_interfaces(
    dev: &str,
    t: &TunnelSnapshot,
    interfaces: &[CoreInterfaceSnapshot],
) -> bool {
    if tunnel_matches_dev(dev, t) {
        return true;
    }
    interfaces.iter().any(|iface| {
        let k = iface
            .kernel
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let id = iface.id.trim();
        !id.is_empty() && (id == dev || k == Some(dev)) && tunnel_matches_dev(id, t)
    })
}

fn find_matching_tunnel_views_with_interfaces<'a>(
    dev: &str,
    tunnels: &'a [CoreTunnelView],
    interfaces: &[CoreInterfaceSnapshot],
) -> Vec<&'a CoreTunnelView> {
    let mut matched: Vec<&'a CoreTunnelView> = Vec::new();
    for view in tunnels {
        if tunnel_matches_dev_with_interfaces(dev, &view.tunnel, interfaces) {
            matched.push(view);
        }
    }
    matched
}

fn select_unambiguous_core_tunnel<'a>(
    matches: &[&'a CoreTunnelView],
    interfaces: &[CoreInterfaceSnapshot],
) -> Option<&'a CoreTunnelView> {
    if matches.len() == 1 {
        return Some(matches[0]);
    }
    if matches.is_empty() {
        return None;
    }

    let mut firc_candidates = matches.iter().copied().filter(|v| {
        v.tunnel.kind.trim().eq_ignore_ascii_case("firc") && !v.tunnel.is_server
    });
    let firc = firc_candidates.next()?;
    if firc_candidates.next().is_some() {
        return None;
    }
    let firc_enriched = enrich_tunnel_from_interfaces(&firc.tunnel, interfaces);
    let firc_iface = effective_tunnel_iface(&firc_enriched);
    if firc_iface.is_empty() {
        return None;
    }
    let all_others_shadowed_system = matches.iter().copied().all(|v| {
        std::ptr::eq(v, firc)
            || (v.tunnel.kind.trim().eq_ignore_ascii_case("system")
                && !v.tunnel.is_server
                && effective_tunnel_iface(&enrich_tunnel_from_interfaces(&v.tunnel, interfaces))
                    == firc_iface)
    });
    if all_others_shadowed_system {
        Some(firc)
    } else {
        None
    }
}

fn find_interface_for_tunnel<'a>(
    tunnel: &TunnelSnapshot,
    resolved_kernel: &str,
    interfaces: &'a [CoreInterfaceSnapshot],
) -> Option<&'a CoreInterfaceSnapshot> {
    let raw_iface = tunnel.iface.trim();
    let sys_short = tunnel.id.strip_prefix("system:").unwrap_or("");
    interfaces.iter().find(|iface| {
        let k = iface
            .kernel
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        (!raw_iface.is_empty() && iface.id == raw_iface)
            || (!sys_short.is_empty() && iface.id == sys_short)
            || iface.id == resolved_kernel
            || k == Some(resolved_kernel)
    })
}

fn enrich_tunnel_from_interfaces(
    tunnel: &TunnelSnapshot,
    interfaces: &[CoreInterfaceSnapshot],
) -> TunnelSnapshot {
    let mut enriched = tunnel.clone();
    let raw_iface = tunnel.iface.trim();
    let sys_short = tunnel.id.strip_prefix("system:").unwrap_or("");
    let existing_k = tunnel
        .kernel_iface
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let matched = interfaces.iter().find(|iface| {
        let ik = iface
            .kernel
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        (!raw_iface.is_empty() && iface.id == raw_iface)
            || (!sys_short.is_empty() && iface.id == sys_short)
            || existing_k.is_some_and(|k| iface.id == k || ik == Some(k))
    });

    if let Some(iface) = matched {
        if let Some(k) = iface
            .kernel
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            enriched.kernel_iface = Some(k.to_owned());
        }
        if !iface.is_usable_egress() {
            enriched.kernel_link_up = Some(false);
        } else if enriched.kernel_link_up.is_none() {
            enriched.kernel_link_up = Some(true);
        }
    }
    enriched
}

fn find_matching_interfaces<'a>(
    dev: &str,
    interfaces: &'a [CoreInterfaceSnapshot],
) -> Vec<&'a CoreInterfaceSnapshot> {
    interfaces
        .iter()
        .filter(|iface| {
            let k = iface
                .kernel
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            iface.id.trim() == dev || k == Some(dev)
        })
        .collect()
}

fn looks_like_tunnel_ref(dev: &str) -> bool {
    dev.starts_with("t-") || dev.starts_with("system:")
}

fn is_owned_by_server_tunnel(
    iface_id: &str,
    kernel_iface: &str,
    tunnels: &[CoreTunnelView],
) -> bool {
    tunnels.iter().any(|v| {
        let t = &v.tunnel;
        let sys_short = t.id.strip_prefix("system:");
        t.is_server
            && (t.iface.trim() == iface_id
                || t.iface.trim() == kernel_iface
                || sys_short == Some(iface_id)
                || t.kernel_iface.as_deref().map(str::trim) == Some(kernel_iface))
    })
}
