//! Событийный автопилот по сигналам `tunnel.check` (`PingCheck`) ядра (B46–B52, `MODULES.md` §9).
//!
//! Жёсткие правила 3.0 (`BEHAVIOR.md`, `MODULES.md` §5, §9):
//! - никаких таймеров опроса, экспоненциальных пауз (backoff) и фоновых циклов;
//! - событие `tunnel.check`: `{"id":"t-…","state":"failed"|"recovered"}`;
//! - на каждое подлинное событие `failed` (включая повторные `failed`, пока туннель лежит)
//!   для собственного (`owned`) туннеля выполняется ровно одна замена без блокировки до `recovered`;
//! - точные дубликаты/устаревшие события по времени (`at_unix`) не искажают статистику;
//! - незавершённые операции обновления (`PendingTunnelOp`) блокируют наложение
//!   второго изменения и восстанавливаются перечитыванием состояния туннеля у
//!   ядра без слепой повторной отправки записи;
//! - сбой записи `AWGM_DATA_FILE` не приводит к рассинхронизации памяти и не
//!   провоцирует повторную замену уже обновлённого туннеля;
//! - автопилот никогда не регистрирует новый аккаунт WARP и не сканирует через
//!   WARP-туннель с его же собственным ключом.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::error::FreeVpnError;
use crate::proton::{ProtonServer, select_proton_candidates};
use crate::scanner::{Hit, sort_hits};
use crate::store::{MAX_CHECK_SAMPLES, ModuleData, PendingOpKind, PendingTunnelOp};
use crate::warp::{
    AwgParams, CheckSample, Filters, FreeVpnConfig, PendingOpOutcome, Profile, ProfileMode,
    ProfileStats, Protocol, ProviderKind, SwapEvent, SwapOptions, TargetMode, TunnelDirectory,
    TunnelRef, WarpAccount, derive_warp_tunnel_name, inspect_pending_op, key_owners_in_list,
    valid_endpoint,
};

/// Состояние проверки туннеля в событии `tunnel.check` (`MODULES.md` §9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TunnelCheckState {
    Failed,
    Recovered,
}

/// Принятая форма данных события `tunnel.check` (`MODULES.md` §9):
/// `{"id":"t-…","state":"failed"|"recovered"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TunnelCheckPayload {
    pub id: String,
    pub state: TunnelCheckState,
}

/// Входящее событие `tunnel.check` (`PingCheck`) от ядра (`core.sock`, `MODULES.md` §9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PingCheckEvent {
    /// Отказ проверки связности конкретного туннеля (`state: "failed"`).
    /// Повторяется на каждой новой серии провалов, пока туннель лежит.
    Failed {
        tunnel_id: String,
        reason: String,
        at_unix: i64,
    },
    /// Восстановление связности конкретного туннеля (`state: "recovered"`).
    Recovered {
        tunnel_id: String,
        at_unix: i64,
        latency_ms: u32,
    },
    /// Переподключение потока событий: сверка без синтеза новых провалов.
    StreamReconnected,
}

impl PingCheckEvent {
    /// Преобразует принятое событие `tunnel.check` (`MODULES.md` §9) во внутреннее событие автопилота.
    pub fn from_tunnel_check(payload: &TunnelCheckPayload, at_unix: i64) -> Self {
        match payload.state {
            TunnelCheckState::Failed => Self::Failed {
                tunnel_id: payload.id.clone(),
                reason: "tunnel.check failed".to_owned(),
                at_unix,
            },
            TunnelCheckState::Recovered => Self::Recovered {
                tunnel_id: payload.id.clone(),
                at_unix,
                latency_ms: 0,
            },
        }
    }
}

/// Состояние наблюдения профиля в памяти (B49–B52).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchState {
    #[default]
    Idle,
    Ok,
    Degraded,
    Swapping,
    PendingRecovery,
    WanDown,
    TargetMissing,
    TargetStopped,
    NoAccount,
    ScannerUnavailable,
    Protected,
    NotOwned,
    NotWarp,
    NotProton,
    ScannerBusy,
}

/// Публичный снимок состояния наблюдения одного профиля (без секретов).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchStatus {
    pub profile_id: String,
    pub state: WatchState,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message: String,
    pub last_event_unix: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub endpoint: String,
    pub awaiting_next_event: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_swap: Option<SwapEvent>,
}

/// Разбор ответа `/cdn-cgi/trace` (для разовых проверок без таймеров, B49, Q1).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceResult {
    pub colo: String,
    pub loc: String,
    pub warp: String,
    pub ip: String,
    pub latency_ms: u32,
}

/// Разбирает тело `/cdn-cgi/trace` (`colo=...`, `loc=...`, `warp=...`, `ip=...`, B49).
pub fn parse_trace(body: &str) -> TraceResult {
    let mut tr = TraceResult::default();
    for line in body.lines() {
        let Some((k, v)) = line.trim().split_once('=') else {
            continue;
        };
        match k {
            "colo" => tr.colo = v.to_ascii_uppercase(),
            "loc" => tr.loc = v.to_ascii_uppercase(),
            "warp" => tr.warp = v.to_owned(),
            "ip" => tr.ip = v.to_owned(),
            _ => {}
        }
    }
    tr
}

/// Оценивает результат `/cdn-cgi/trace` относительно фильтров профиля (B49).
///
/// Возвращает `Some((reason, colo_bad))` при нарушении или `None`, если всё в норме.
pub fn evaluate_trace(
    tr: &TraceResult,
    filters: &Filters,
    is_proton: bool,
) -> Option<(String, bool)> {
    if !is_proton {
        for c in &filters.exclude_colos {
            if c.eq_ignore_ascii_case(&tr.colo) {
                return Some((
                    format!("узел переехал в запрещённый колокейшн {}", tr.colo),
                    true,
                ));
            }
        }
    }
    if !filters.allowed_countries.is_empty()
        && !filters
            .allowed_countries
            .iter()
            .any(|c| c.eq_ignore_ascii_case(&tr.loc))
    {
        return Some((
            format!("страна выхода {} не из разрешённых", tr.loc),
            true,
        ));
    }
    if !is_proton && !tr.warp.is_empty() && tr.warp != "on" && tr.warp != "plus" {
        return Some((format!("трафик идёт мимо WARP (warp={})", tr.warp), false));
    }
    if filters.max_rtt_ms > 0 && tr.latency_ms > filters.max_rtt_ms {
        return Some((
            format!(
                "задержка {} мс выше лимита {} мс",
                tr.latency_ms, filters.max_rtt_ms
            ),
            false,
        ));
    }
    None
}

/// Итог обработки одного события `PingCheck` (для событий `freevpn.watch` и `freevpn.swap`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutopilotReaction {
    pub profile_id: String,
    pub watch_status: WatchStatus,
    pub swap_event: Option<SwapEvent>,
    pub swapped: bool,
}

/// Незавершённая или несохранённая операция автопилота в памяти (без секретов, B52, B66).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAutopilotOp {
    pub op: PendingTunnelOp,
    pub deferred_swap: Option<SwapEvent>,
    pub profile_rename: Option<(String, String)>,
}

/// Чистый план фиксации результата обработки события `PingCheck` в `ModuleData` и памяти.
///
/// Позволяет отделить сетевые/туннельные вызовы от чистой мутации `awgm-store::update`
/// (`MODULES.md` §5) и безопасно обработать сбой сохранения на диск.
#[derive(Debug, Clone, Default)]
pub struct AutopilotCommit {
    reconciled_config: Option<FreeVpnConfig>,
    transitions: Vec<ProfileTransition>,
    stats_snapshot: Option<BTreeMap<String, ProfileStats>>,
    needs_persist: bool,
}

impl AutopilotCommit {
    /// Требует ли данное событие записи в `AWGM_DATA_FILE`.
    pub fn needs_persist(&self) -> bool {
        self.needs_persist
    }

    /// Чистая мутация [`ModuleData`] для передачи в `awgm-store::update` (без I/O).
    pub fn apply_to_data(&self, data: &mut ModuleData) {
        for t in &self.transitions {
            if let Some(ev) = &t.swap_event {
                data.append_history(ev.clone());
            }
            if let Some((old_name, new_name)) = &t.profile_rename {
                data.sync_profile_target_name(t.target_mode, &t.target_id, old_name, new_name);
            }
            if let Some(pending) = &t.pending_op {
                data.upsert_pending_op(pending.op.clone());
            } else if let Some(expected) = &t.clear_pending_matching {
                data.clear_matching_pending_op(expected);
            }
        }
        if let Some(stats) = &self.stats_snapshot {
            data.save_stats(stats);
        }
    }
}

/// Чистый план фиксации ручной смены эндпоинта в [`ModuleData`] и памяти (B52).
#[derive(Debug, Clone)]
pub struct ManualSwapCommit {
    target_mode: TargetMode,
    target_id: String,
    clear_disk_pending: bool,
    stats_updates: Vec<(String, ProfileStats)>,
    watch_updates: Vec<(String, WatchStatus)>,
    clear_down_since: Vec<String>,
    stats_snapshot: Option<BTreeMap<String, ProfileStats>>,
    changed: bool,
    needs_persist: bool,
}

impl ManualSwapCommit {
    /// Были ли изменения в статистике или незавершённых операциях.
    pub fn changed(&self) -> bool {
        self.changed
    }

    /// Требуется ли запись [`ModuleData`] на диск (очистка `pending_ops` или обновление статистики).
    pub fn needs_persist(&self) -> bool {
        self.needs_persist
    }

    /// Чистая мутация [`ModuleData`] для `awgm-store::update`: снимает устаревшую
    /// `pending_ops` для туннеля и при изменении сохраняет снимок статистики.
    pub fn apply_to_data(&self, data: &mut ModuleData) {
        if self.clear_disk_pending {
            data.clear_pending_op(self.target_mode, &self.target_id);
        }
        if let Some(stats) = &self.stats_snapshot {
            data.save_stats(stats);
        }
    }
}

/// Результат фазы 1 обработки события `PingCheck` (чтение и сканирование без записи в ядро).
///
/// Для краш-безопасного порядка «сначала маркер на диск, затем запись в ядро»:
/// 1. Вызовите [`AutopilotEngine::prepare_event`] вне мутатора `awgm-store` (read-only для ядра).
/// 2. Если `prepared.has_pending_writes()`, зафиксируйте [`Self::record_pending`] через
///    `awgm-store::try_update`; при отказе (`409` или ошибка диска) не вызывайте `execute`.
/// 3. Вызовите [`Self::execute`] вне мутатора хранилища.
/// 4. Если `outcome.needs_persist()`, примените `outcome.commit.apply_to_data` через
///    `awgm-store::update` и вызовите [`AutopilotEngine::commit_persisted`] или
///    [`AutopilotEngine::rollback_failed_persist`]; иначе [`AutopilotEngine::commit_memory`].
#[derive(Debug)]
pub struct PreparedAutopilotEvent {
    reconciled_config: Option<FreeVpnConfig>,
    steps: Vec<PreparedStep>,
    base_stats: BTreeMap<String, ProfileStats>,
}

impl PreparedAutopilotEvent {
    /// Есть ли запланированные записи в ядро (`swap_endpoint`), требующие предварительной
    /// фиксации `PendingTunnelOp` в `AWGM_DATA_FILE`.
    pub fn has_pending_writes(&self) -> bool {
        self.steps
            .iter()
            .any(|s| matches!(s, PreparedStep::PlannedSwap(_)))
    }

    /// Запланированные `PendingTunnelOp`, которые будут записаны в фазе `record_pending`.
    pub fn pending_ops(&self) -> Vec<&PendingTunnelOp> {
        self.steps
            .iter()
            .filter_map(|s| match s {
                PreparedStep::PlannedSwap(plan) => Some(&plan.pending),
                PreparedStep::Ready(_) => None,
            })
            .collect()
    }

    /// Чистая мутация для `awgm-store::try_update`: атомарно фиксирует все намерения
    /// `PendingTunnelOp` в `ModuleData` ДО обращения к `swap_endpoint` без частичных вставок.
    /// При конфликте с уже существующей операцией на любом из туннелей возвращает `409 Conflict`
    /// без изменения `data.pending_ops`.
    pub fn record_pending(&self, data: &mut ModuleData) -> Result<(), FreeVpnError> {
        let ops: Vec<PendingTunnelOp> = self
            .steps
            .iter()
            .filter_map(|step| match step {
                PreparedStep::PlannedSwap(plan) => Some(plan.pending.clone()),
                PreparedStep::Ready(_) => None,
            })
            .collect();
        if ops.is_empty() {
            return Ok(());
        }
        data.try_insert_pending_ops(&ops)
    }

    /// Фаза 2: выполняет запланированные обновления туннелей у ядра вне мутатора хранилища.
    ///
    /// Жёсткий инвариант: перед любым обращением к `tunnels` проверяет, что для КАЖДОГО
    /// запланированного обновления в подтверждённо сохранённом `data.pending_ops` присутствует
    /// точный маркер фазы 1 (`existing == &plan.pending`, включая `tunnel_applied == false`).
    /// При отсутствии или устаревании маркера возвращает `409 Conflict` без единого вызова `tunnels`.
    pub fn execute(
        self,
        data: &ModuleData,
        tunnels: &mut dyn TunnelDirectory,
    ) -> Result<AutopilotOutcome, FreeVpnError> {
        for step in &self.steps {
            if let PreparedStep::PlannedSwap(plan) = step {
                match data.pending_op_for(plan.pending.target_mode, &plan.pending.target_id) {
                    None => {
                        return Err(FreeVpnError::Conflict(format!(
                            "перед обновлением туннеля {:?} в ModuleData отсутствует маркер pending_ops",
                            plan.pending.target_id
                        )));
                    }
                    Some(existing) if existing != &plan.pending => {
                        return Err(FreeVpnError::Conflict(format!(
                            "маркер pending_ops для туннеля {:?} в ModuleData устарел или не совпадает с запланированным обновлением",
                            plan.pending.target_id
                        )));
                    }
                    Some(_) => {}
                }
            }
        }

        let mut reactions = Vec::with_capacity(self.steps.len());
        let mut transitions = Vec::new();

        for step in self.steps {
            match step {
                PreparedStep::Ready(ready) => {
                    reactions.push(ready.reaction);
                    if let Some(t) = ready.transition {
                        transitions.push(t);
                    }
                }
                PreparedStep::PlannedSwap(plan) => {
                    let (reaction, transition) = execute_planned_swap(*plan, data, tunnels);
                    reactions.push(reaction);
                    if let Some(t) = transition {
                        transitions.push(t);
                    }
                }
            }
        }

        let mut any_persist_stats = false;
        let mut needs_persist = false;
        for t in &transitions {
            if t.swap_event.is_some()
                || t.pending_op.is_some()
                || t.clear_pending_matching.is_some()
                || t.profile_rename.is_some()
                || t.persist_stats
            {
                needs_persist = true;
            }
            if t.persist_stats {
                any_persist_stats = true;
            }
        }

        let stats_snapshot = if any_persist_stats {
            let mut merged = self.base_stats;
            for t in &transitions {
                if let Some(ps) = &t.next_stats {
                    merged.insert(t.profile_id.clone(), ps.clone());
                }
            }
            Some(merged)
        } else {
            None
        };

        Ok(AutopilotOutcome {
            reactions,
            commit: AutopilotCommit {
                reconciled_config: self.reconciled_config,
                transitions,
                stats_snapshot,
                needs_persist,
            },
        })
    }
}

/// Результат двухфазной обработки события `PingCheck`.
#[derive(Debug, Clone)]
pub struct AutopilotOutcome {
    pub reactions: Vec<AutopilotReaction>,
    pub commit: AutopilotCommit,
}

impl AutopilotOutcome {
    pub fn needs_persist(&self) -> bool {
        self.commit.needs_persist()
    }
}

/// Один элемент плана восстановления незавершённых операций автопилота.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutopilotRecoveryEntry {
    pub op: PendingTunnelOp,
    pub outcome: PendingOpOutcome,
}

/// Чистый план восстановления незавершённых/несохранённых операций автопилота.
#[derive(Debug, Clone, Default)]
pub struct AutopilotRecoveryPlan {
    pub entries: Vec<AutopilotRecoveryEntry>,
    resolved_ops: Vec<PendingTunnelOp>,
    mark_owned: Vec<String>,
    history_events: Vec<SwapEvent>,
    profile_renames: Vec<(TargetMode, String, String, String)>,
    watch_updates: Vec<(String, WatchStatus)>,
    stats_updates: Vec<(String, ProfileStats)>,
    stats_snapshot: Option<BTreeMap<String, ProfileStats>>,
    needs_persist: bool,
}

impl AutopilotRecoveryPlan {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn needs_persist(&self) -> bool {
        self.needs_persist
    }

    pub fn has_unresolved(&self) -> bool {
        self.entries
            .iter()
            .any(|e| e.outcome == PendingOpOutcome::StillUnreachable)
    }

    /// Чистая мутация [`ModuleData`] для `awgm-store::update` (без I/O и без повторных записей в ядро).
    pub fn apply_to_data(&self, data: &mut ModuleData) {
        for id in &self.mark_owned {
            data.mark_owned(id.clone());
        }
        for ev in &self.history_events {
            let dup = data.history.first().is_some_and(|head| {
                head.at_unix == ev.at_unix
                    && head.profile_id == ev.profile_id
                    && head.target_id == ev.target_id
                    && head.new_endpoint == ev.new_endpoint
                    && head.ok == ev.ok
            });
            if !dup {
                data.append_history(ev.clone());
            }
        }
        for (mode, target_id, old_name, new_name) in &self.profile_renames {
            data.sync_profile_target_name(*mode, target_id, old_name, new_name);
        }
        for op in &self.resolved_ops {
            data.clear_matching_pending_op(op);
        }
        if let Some(stats) = &self.stats_snapshot {
            data.save_stats(stats);
        }
    }
}

/// Изолированный поставщик находок WARP для автопилота (без запуска реального бинаря).
pub trait WarpSwapScanner {
    fn is_available(&self) -> bool;
    fn is_busy(&self) -> bool;
    fn scan_for_swap(
        &mut self,
        account: &WarpAccount,
        filters: &Filters,
        base_awg: &AwgParams,
        exclude_endpoint: &str,
        scan_iface: &str,
    ) -> Result<Vec<Hit>, FreeVpnError>;
}

/// Событийный движок автопилота (состояние наблюдения и живых выборок хранится в памяти).
#[derive(Debug, Default)]
pub struct AutopilotEngine {
    subscriptions: BTreeSet<String>,
    profile_targets: BTreeMap<String, (TargetMode, String, ProviderKind)>,
    watch: BTreeMap<String, WatchStatus>,
    stats: BTreeMap<String, ProfileStats>,
    down_since: BTreeMap<String, i64>,
    last_events: BTreeMap<String, LastEventKey>,
    pending: BTreeMap<(TargetMode, String), PendingAutopilotOp>,
    stats_dirty: bool,
}

impl AutopilotEngine {
    /// Создаёт движок, подгружая сохранённую агрегированную статистику, последние
    /// события замен из истории (защита от повторной доставки того же/устаревшего `Failed`
    /// после рестарта) и незавершённые операции из [`ModuleData`] (B46, B62).
    pub fn from_data(data: &ModuleData) -> Self {
        let mut engine = Self::default();
        for (id, ps) in &data.stats {
            engine.stats.insert(id.clone(), ps.without_samples());
        }
        engine.reconcile_subscriptions(&data.config, 0);

        // Засеваем last_events из самой свежей сохранённой записи истории по каждому профилю,
        // чтобы реплей того же (или более старого) Failed после рестарта не вызвал вторую замену.
        // awaiting_next_event при этом НЕ поднимается из history: Recovered в памяти (B46)
        // не пишется на флеш, поэтому подлинный новый отказ с более новым at_unix остаётся допустим.
        for p in &data.config.profiles {
            let mut latest: Option<&SwapEvent> = None;
            for ev in &data.history {
                if ev.profile_id == p.id
                    && ev.target_mode == p.target_mode
                    && ev.target_id == p.target_id
                    && ev.at_unix > 0
                    && latest.is_none_or(|cur| ev.at_unix > cur.at_unix)
                {
                    latest = Some(ev);
                }
            }
            if let Some(ev) = latest {
                engine.last_events.insert(
                    p.id.clone(),
                    LastEventKey {
                        kind: LastEventKind::Failed,
                        at_unix: ev.at_unix,
                        reason: ev.reason.clone(),
                    },
                );
                if let Some(ws) = engine.watch.get_mut(&p.id) {
                    ws.last_event_unix = ev.at_unix;
                    ws.last_swap = Some(ev.clone());
                    if ev.ok && !ev.new_endpoint.is_empty() {
                        ws.endpoint = ev.new_endpoint.clone();
                    } else if !ev.old_endpoint.is_empty() {
                        ws.endpoint = ev.old_endpoint.clone();
                    }
                }
            }
        }

        for op in &data.pending_ops {
            let key = (op.target_mode, op.target_id.clone());
            engine.pending.insert(
                key,
                PendingAutopilotOp {
                    op: op.clone(),
                    deferred_swap: None,
                    profile_rename: None,
                },
            );
            if let Some(pid) = resolve_profile_id(op, &data.config) {
                if op.started_at_unix > 0
                    && engine
                        .last_events
                        .get(&pid)
                        .is_none_or(|le| op.started_at_unix > le.at_unix)
                {
                    engine.last_events.insert(
                        pid.clone(),
                        LastEventKey {
                            kind: LastEventKind::Failed,
                            at_unix: op.started_at_unix,
                            reason: String::new(),
                        },
                    );
                }
                if let Some(ws) = engine.watch.get_mut(&pid) {
                    ws.state = WatchState::PendingRecovery;
                    ws.awaiting_next_event = true;
                    ws.last_event_unix = ws.last_event_unix.max(op.started_at_unix);
                    if ws.endpoint.is_empty() && !op.old_endpoint.is_empty() {
                        ws.endpoint = op.old_endpoint.clone();
                    }
                    ws.message =
                        "ожидание восстановления незавершённой операции обновления туннеля"
                            .to_owned();
                }
            }
        }
        engine
    }

    /// Текущие подписки `tunnel_id` на события `PingCheck` ядра (B37, B49, B62).
    pub fn subscriptions(&self) -> &BTreeSet<String> {
        &self.subscriptions
    }

    /// Статус наблюдения всех профилей (без секретов).
    pub fn watch_statuses(&self) -> &BTreeMap<String, WatchStatus> {
        &self.watch
    }

    /// Оперативная статистика в памяти (включая живые `samples`, B46).
    pub fn stats(&self) -> &BTreeMap<String, ProfileStats> {
        &self.stats
    }

    pub fn is_stats_dirty(&self) -> bool {
        self.stats_dirty
    }

    /// Активные незавершённые/несохранённые операции обновления туннелей в памяти.
    pub fn pending_ops(&self) -> &BTreeMap<(TargetMode, String), PendingAutopilotOp> {
        &self.pending
    }

    /// Есть ли незавершённая операция обновления для `(mode, tunnel_id)`.
    pub fn has_pending_for(&self, mode: TargetMode, tunnel_id: &str) -> bool {
        self.pending.contains_key(&(mode, tunnel_id.trim().to_owned()))
    }

    /// Пересогласовывает подписки на `PingCheck` по текущей конфигурации (B37, B49).
    ///
    /// Сохраняет состояние неизменившихся активных профилей, сбрасывает состояние
    /// при смене целевого туннеля или провайдера профиля и удаляет убранные профили.
    pub fn reconcile_subscriptions(&mut self, cfg: &FreeVpnConfig, now_unix: i64) -> bool {
        let mut active_profiles = BTreeSet::new();
        let mut next_subs = BTreeSet::new();
        let mut known_profiles = BTreeSet::new();

        for p in &cfg.profiles {
            known_profiles.insert(p.id.clone());
            let target_sig = (p.target_mode, p.target_id.clone(), p.provider);
            let target_changed = self
                .profile_targets
                .get(&p.id)
                .is_some_and(|prev| prev != &target_sig);
            self.profile_targets.insert(p.id.clone(), target_sig);

            if target_changed {
                self.down_since.remove(&p.id);
                self.last_events.remove(&p.id);
                if let Some(ws) = self.watch.get_mut(&p.id) {
                    *ws = WatchStatus {
                        profile_id: p.id.clone(),
                        state: WatchState::Idle,
                        ..WatchStatus::default()
                    };
                }
            }

            let is_active = p.enabled
                && !p.target_id.is_empty()
                && (cfg.profile_mode != ProfileMode::Single || p.id == cfg.active_profile_id);
            if is_active {
                active_profiles.insert(p.id.clone());
                next_subs.insert(p.target_id.clone());
                self.watch.entry(p.id.clone()).or_insert_with(|| WatchStatus {
                    profile_id: p.id.clone(),
                    state: WatchState::Idle,
                    ..WatchStatus::default()
                });
                let ps = self
                    .stats
                    .entry(p.id.clone())
                    .or_insert_with(|| ProfileStats::fresh(p.id.clone(), String::new(), now_unix));
                if ps.started_at_unix == 0 {
                    ps.started_at_unix = now_unix;
                }
            }
        }

        for (id, ws) in &mut self.watch {
            if !active_profiles.contains(id) {
                ws.state = WatchState::Idle;
                ws.message.clear();
                ws.awaiting_next_event = false;
                self.down_since.remove(id);
                self.last_events.remove(id);
            }
        }

        let before_stats = self.stats.len();
        self.watch.retain(|id, _| known_profiles.contains(id));
        self.stats.retain(|id, _| known_profiles.contains(id));
        self.down_since.retain(|id, _| known_profiles.contains(id));
        self.last_events.retain(|id, _| known_profiles.contains(id));
        self.profile_targets
            .retain(|id, _| known_profiles.contains(id));
        self.subscriptions = next_subs;
        let removed_stats = self.stats.len() != before_stats;
        if removed_stats {
            self.stats_dirty = true;
        }
        removed_stats
    }

    /// Подготавливает чистый план фиксации ручной смены эндпоинта пользователем (B52):
    /// снимает устаревшую `pending_ops` на диске и в памяти, обновляет эндпоинт и сбрасывает
    /// `awaiting_next_event` после сохранения через `awgm-store::update`.
    pub fn prepare_manual_swap(
        &self,
        data: &ModuleData,
        mode: TargetMode,
        tunnel_id: &str,
        new_endpoint: &str,
        at_unix: i64,
    ) -> ManualSwapCommit {
        let id = tunnel_id.trim();
        let had_mem_pending = self.has_pending_for(mode, id);
        let had_disk_pending = data.has_pending_op(mode, id);
        let mut commit = ManualSwapCommit {
            target_mode: mode,
            target_id: id.to_owned(),
            clear_disk_pending: had_disk_pending,
            stats_updates: Vec::new(),
            watch_updates: Vec::new(),
            clear_down_since: Vec::new(),
            stats_snapshot: None,
            changed: had_mem_pending || had_disk_pending,
            needs_persist: had_disk_pending,
        };

        let mut merged_stats = self.stats.clone();
        let mut stats_changed = false;

        for p in &data.config.profiles {
            if p.target_mode != mode || p.target_id != id {
                continue;
            }
            commit.clear_down_since.push(p.id.clone());
            if let Some(mut ps) = self.stats.get(&p.id).cloned()
                && ps.current_endpoint != new_endpoint
            {
                ps.current_endpoint = new_endpoint.to_owned();
                ps.endpoint_since_unix = at_unix;
                merged_stats.insert(p.id.clone(), ps.clone());
                commit.stats_updates.push((p.id.clone(), ps));
                stats_changed = true;
                commit.changed = true;
            }
            if let Some(mut ws) = self.watch.get(&p.id).cloned() {
                ws.endpoint = new_endpoint.to_owned();
                ws.awaiting_next_event = false;
                if ws.state == WatchState::PendingRecovery {
                    ws.state = WatchState::Idle;
                    ws.message.clear();
                }
                commit.watch_updates.push((p.id.clone(), ws));
            }
        }

        if stats_changed {
            commit.needs_persist = true;
            commit.stats_snapshot = Some(merged_stats);
        } else if self.stats_dirty && commit.needs_persist {
            commit.stats_snapshot = Some(merged_stats);
        }

        commit
    }

    /// Фиксирует ручную смену эндпоинта в памяти ПОСЛЕ записи [`ManualSwapCommit::apply_to_data`].
    pub fn commit_manual_swap(&mut self, commit: ManualSwapCommit) -> bool {
        self.pending
            .remove(&(commit.target_mode, commit.target_id));
        for pid in commit.clear_down_since {
            self.down_since.remove(&pid);
        }
        let saved_stats = commit.stats_snapshot.is_some();
        for (pid, ps) in commit.stats_updates {
            self.stats.insert(pid, ps);
        }
        for (pid, ws) in commit.watch_updates {
            self.watch.insert(pid, ws);
        }
        if saved_stats && self.pending.is_empty() {
            self.stats_dirty = false;
        }
        commit.changed
    }

    /// Подготавливает сброс статистики в [`ModuleData`] (B47, B48).
    ///
    /// Чистая мутация: после успешной записи `ModuleData` через `awgm-store`
    /// вызывающий код фиксирует статистику в памяти через [`Self::commit_reset_stats`].
    pub fn prepare_reset_stats(
        &self,
        data: &mut ModuleData,
        profile_id: Option<&str>,
        now_unix: i64,
    ) -> BTreeMap<String, ProfileStats> {
        let mut next_stats = self.stats.clone();
        match profile_id.map(str::trim).filter(|s| !s.is_empty()) {
            None => {
                for (id, ps) in &mut next_stats {
                    let ep = ps.current_endpoint.clone();
                    *ps = ProfileStats::fresh(id.clone(), ep, now_unix);
                }
            }
            Some(id) => {
                let ep = next_stats
                    .get(id)
                    .map(|p| p.current_endpoint.clone())
                    .unwrap_or_default();
                next_stats.insert(id.to_owned(), ProfileStats::fresh(id.to_owned(), ep, now_unix));
            }
        }
        data.save_stats(&next_stats);
        next_stats
    }

    /// Фиксирует сброс статистики в памяти после успешного сохранения в `awgm-store` (B47, B48).
    pub fn commit_reset_stats(&mut self, next_stats: BTreeMap<String, ProfileStats>) {
        self.stats = next_stats;
        self.stats_dirty = false;
    }

    /// Фаза 1 краш-безопасной обработки события `PingCheck` (без записей в ядро, B46–B52).
    ///
    /// Проводит дедупликацию, проверки владения/защиты и подбор нового узла, возвращая
    /// [`PreparedAutopilotEvent`]. Перед вызовом [`PreparedAutopilotEvent::execute`]
    /// вызывающий код при `has_pending_writes()` записывает `PendingTunnelOp` на диск
    /// через `awgm-store::try_update(|d| prepared.record_pending(d))`.
    pub fn prepare_event(
        &self,
        event: &PingCheckEvent,
        wan_up: bool,
        default_wan_iface: &str,
        data: &ModuleData,
        tunnels: &dyn TunnelDirectory,
        scanner: &mut dyn WarpSwapScanner,
    ) -> PreparedAutopilotEvent {
        let wan = WanContext {
            up: wan_up,
            default_iface: default_wan_iface,
        };
        match event {
            PingCheckEvent::StreamReconnected => PreparedAutopilotEvent {
                reconciled_config: Some(data.config.clone()),
                steps: Vec::new(),
                base_stats: BTreeMap::new(),
            },
            PingCheckEvent::Recovered {
                tunnel_id,
                at_unix,
                latency_ms,
            } => {
                let profiles = active_profiles_for_tunnel(&data.config, tunnel_id);
                let mut steps = Vec::with_capacity(profiles.len());
                for p in profiles {
                    let (reaction, transition) =
                        self.plan_recovery_event(&p, *at_unix, *latency_ms, data, tunnels);
                    steps.push(PreparedStep::Ready(Box::new(ReadyStep {
                        reaction,
                        transition,
                    })));
                }
                PreparedAutopilotEvent {
                    reconciled_config: None,
                    steps,
                    base_stats: BTreeMap::new(),
                }
            }
            PingCheckEvent::Failed {
                tunnel_id,
                reason,
                at_unix,
            } => {
                let profiles = active_profiles_for_tunnel(&data.config, tunnel_id);
                let mut steps = Vec::with_capacity(profiles.len());
                let mut planned_targets: BTreeSet<(TargetMode, String)> = BTreeSet::new();

                for p in profiles {
                    let target_key = (p.target_mode, p.target_id.clone());
                    let already_acted_target = planned_targets.contains(&target_key);
                    let step = self.plan_failure_event(
                        &p,
                        FailureContext {
                            reason,
                            at_unix: *at_unix,
                            default_wan_iface: wan.default_iface,
                            wan_up: wan.up,
                            already_acted_target,
                        },
                        data,
                        tunnels,
                        scanner,
                    );
                    if matches!(step, PreparedStep::PlannedSwap(_)) {
                        planned_targets.insert(target_key);
                    }
                    steps.push(step);
                }

                PreparedAutopilotEvent {
                    reconciled_config: None,
                    steps,
                    base_stats: self.stats.clone(),
                }
            }
        }
    }

    /// Фиксирует изменения только в памяти (когда `outcome.needs_persist() == false`, B46).
    pub fn commit_memory(&mut self, commit: AutopilotCommit) {
        self.apply_commit_to_memory(commit, false);
    }

    /// Фиксирует изменения в памяти ПОСЛЕ успешной записи `ModuleData` в `awgm-store`.
    pub fn commit_persisted(&mut self, commit: AutopilotCommit) {
        let saved_stats = commit.stats_snapshot.is_some();
        self.apply_commit_to_memory(commit, saved_stats);
    }

    /// Обрабатывает сбой сохранения `ModuleData` после [`PreparedAutopilotEvent::execute`] (B48, B52).
    ///
    /// Не теряет факт уже применённой или неопределённой записи на роутере:
    /// переводит профиль в `PendingRecovery` с `awaiting_next_event = true` и
    /// `stats_dirty = true`, блокируя повторную замену до успешного восстановления.
    pub fn rollback_failed_persist(
        &mut self,
        commit: AutopilotCommit,
        persist_err: &FreeVpnError,
    ) {
        if let Some(cfg) = commit.reconciled_config {
            self.reconcile_subscriptions(&cfg, 0);
        }
        for t in commit.transitions {
            if let Some(le) = t.next_last_event {
                self.last_events.insert(t.profile_id.clone(), le);
            }
            if let Some(ps) = t.next_stats {
                self.stats.insert(t.profile_id.clone(), ps);
                self.stats_dirty = true;
            }
            self.apply_down_since(&t.profile_id, t.next_down_since);

            let key = (t.target_mode, t.target_id.clone());
            if let Some(mut pending) = t.pending_op {
                pending.deferred_swap = t.swap_event.clone();
                pending.profile_rename = t.profile_rename.clone();
                let mut ws = t.next_watch;
                ws.state = WatchState::PendingRecovery;
                ws.awaiting_next_event = true;
                ws.message = format!(
                    "ошибка сохранения после незавершённого обновления туннеля: {persist_err}"
                );
                self.pending.insert(key, pending);
                self.watch.insert(t.profile_id, ws);
                self.stats_dirty = true;
            } else if let Some(ev) = t.swap_event {
                if ev.ok {
                    // Запись в ядро уже прошла, но сохранение ModuleData отказало:
                    // держим pending с tunnel_applied = true для безопасного восстановления.
                    let op = PendingTunnelOp {
                        kind: if t.provider == ProviderKind::Proton {
                            PendingOpKind::ProtonSwap
                        } else {
                            PendingOpKind::WarpSwap
                        },
                        target_mode: t.target_mode,
                        target_id: t.target_id.clone(),
                        profile_id: t.profile_id.clone(),
                        old_endpoint: ev.old_endpoint.clone(),
                        target_endpoint: ev.new_endpoint.clone(),
                        target_peer_public_key: t.target_peer_public_key.clone(),
                        target_name: t
                            .profile_rename
                            .as_ref()
                            .map(|(_, new_name)| new_name.clone())
                            .unwrap_or_default(),
                        started_at_unix: ev.at_unix,
                        tunnel_applied: true,
                    };
                    let mut ws = t.next_watch;
                    ws.state = WatchState::PendingRecovery;
                    ws.awaiting_next_event = true;
                    ws.message = format!(
                        "туннель обновлён, но запись данных не удалась: {persist_err}"
                    );
                    self.pending.insert(
                        key,
                        PendingAutopilotOp {
                            op,
                            deferred_swap: Some(ev),
                            profile_rename: t.profile_rename,
                        },
                    );
                    self.watch.insert(t.profile_id, ws);
                    self.stats_dirty = true;
                } else {
                    let mut ws = t.next_watch;
                    ws.awaiting_next_event = true;
                    if let Some(pending_op) = t.clear_pending_matching {
                        ws.state = WatchState::PendingRecovery;
                        ws.message = if ev.error.is_empty() {
                            format!("ошибка снятия незавершённой операции: {persist_err}")
                        } else {
                            format!(
                                "{}; ошибка снятия незавершённой операции: {persist_err}",
                                ev.error
                            )
                        };
                        self.pending.insert(
                            key,
                            PendingAutopilotOp {
                                op: pending_op,
                                deferred_swap: None,
                                profile_rename: None,
                            },
                        );
                    } else {
                        ws.state = WatchState::Degraded;
                        ws.message = if ev.error.is_empty() {
                            format!("ошибка сохранения состояния: {persist_err}")
                        } else {
                            format!("{}; ошибка сохранения: {persist_err}", ev.error)
                        };
                    }
                    self.watch.insert(t.profile_id, ws);
                    self.stats_dirty = true;
                }
            } else {
                self.watch.insert(t.profile_id, t.next_watch);
            }
        }
    }

    /// Строит чистый план восстановления всех незавершённых/несохранённых операций
    /// (объединение памяти `self.pending` и `data.pending_ops`) путём перечитывания
    /// туннелей у ядра. Никогда не отправляет повторных `swap_endpoint` вслепую.
    pub fn prepare_recovery(
        &self,
        data: &ModuleData,
        tunnels: &dyn TunnelDirectory,
    ) -> AutopilotRecoveryPlan {
        self.prepare_recovery_filtered(None, data, tunnels)
    }

    /// Строит чистый план восстановления незавершённых операций только для одного `tunnel_id`
    /// (для события `tunnel.changed` без опроса посторонних туннелей, B43, B52, B62).
    pub fn prepare_recovery_for_tunnel(
        &self,
        tunnel_id: &str,
        data: &ModuleData,
        tunnels: &dyn TunnelDirectory,
    ) -> AutopilotRecoveryPlan {
        let id = tunnel_id.trim();
        if id.is_empty() {
            return AutopilotRecoveryPlan::default();
        }
        self.prepare_recovery_filtered(Some(id), data, tunnels)
    }

    fn prepare_recovery_filtered(
        &self,
        only_tunnel_id: Option<&str>,
        data: &ModuleData,
        tunnels: &dyn TunnelDirectory,
    ) -> AutopilotRecoveryPlan {
        let mut all_ops = BTreeMap::new();
        for op in &data.pending_ops {
            if only_tunnel_id.is_some_and(|id| op.target_id != id) {
                continue;
            }
            all_ops.insert(
                (op.target_mode, op.target_id.clone()),
                (op.clone(), None::<&PendingAutopilotOp>),
            );
        }
        for (k, mem) in &self.pending {
            if only_tunnel_id.is_some_and(|id| k.1 != id) {
                continue;
            }
            all_ops.insert(k.clone(), (mem.op.clone(), Some(mem)));
        }

        let mut plan = AutopilotRecoveryPlan::default();
        let mut merged_stats = self.stats.clone();
        let mut any_stats_update = false;

        for (op, mem_opt) in all_ops.into_values() {
            let outcome = inspect_pending_op(&op, data, tunnels);
            let profile_id = resolve_profile_id(&op, &data.config);
            let mut ws = profile_id
                .as_deref()
                .and_then(|pid| self.watch.get(pid).cloned())
                .unwrap_or_else(|| WatchStatus {
                    profile_id: profile_id.clone().unwrap_or_default(),
                    state: WatchState::Idle,
                    ..WatchStatus::default()
                });

            match &outcome {
                PendingOpOutcome::StillUnreachable => {
                    if let Some(pid) = &profile_id {
                        ws.state = WatchState::PendingRecovery;
                        ws.awaiting_next_event = true;
                        ws.message =
                            "ядро недоступно — ожидание сверки незавершённой операции".to_owned();
                        plan.watch_updates.push((pid.clone(), ws));
                    }
                }
                PendingOpOutcome::AppliedOnRouter { endpoint } => {
                    plan.resolved_ops.push(op.clone());
                    plan.needs_persist = true;

                    if matches!(op.kind, PendingOpKind::WarpCreate | PendingOpKind::ProtonCreate) {
                        plan.mark_owned.push(op.target_id.clone());
                    }

                    if let Some(ev) = mem_opt.and_then(|m| m.deferred_swap.as_ref()) {
                        let mut confirmed = ev.clone();
                        let was_unconfirmed_fail = !confirmed.ok;
                        confirmed.ok = true;
                        confirmed.error.clear();
                        if !endpoint.is_empty() {
                            confirmed.new_endpoint = endpoint.clone();
                        }
                        plan.history_events.push(confirmed.clone());
                        if let Some(pid) = &profile_id {
                            let ps = merged_stats.entry(pid.clone()).or_insert_with(|| {
                                ProfileStats::fresh(
                                    pid.clone(),
                                    endpoint.clone(),
                                    confirmed.at_unix,
                                )
                            });
                            if was_unconfirmed_fail {
                                ps.swaps_fail = ps.swaps_fail.saturating_sub(1);
                                ps.swaps_ok += 1;
                            }
                            if !endpoint.is_empty() {
                                ps.current_endpoint = endpoint.clone();
                                ps.endpoint_since_unix = confirmed.at_unix;
                            }
                            plan.stats_updates.push((pid.clone(), ps.clone()));
                            any_stats_update = true;
                            ws.last_swap = Some(confirmed);
                        }
                    } else if matches!(op.kind, PendingOpKind::WarpSwap | PendingOpKind::ProtonSwap)
                        && let Some(pid) = &profile_id
                    {
                        let profile_name = data
                            .config
                            .profiles
                            .iter()
                            .find(|p| p.id == *pid)
                            .map(|p| p.name.clone())
                            .unwrap_or_default();
                        let confirmed = SwapEvent {
                            at_unix: op.started_at_unix,
                            profile_id: pid.clone(),
                            profile_name,
                            target_mode: op.target_mode,
                            target_id: op.target_id.clone(),
                            reason: "восстановление после сбоя связи".to_owned(),
                            old_endpoint: op.old_endpoint.clone(),
                            new_endpoint: endpoint.clone(),
                            colo: String::new(),
                            loc: String::new(),
                            ping_ms: 0,
                            ok: true,
                            error: String::new(),
                        };
                        plan.history_events.push(confirmed.clone());
                        let ps = merged_stats.entry(pid.clone()).or_insert_with(|| {
                            ProfileStats::fresh(pid.clone(), endpoint.clone(), op.started_at_unix)
                        });
                        ps.swaps_ok += 1;
                        if !endpoint.is_empty() {
                            ps.current_endpoint = endpoint.clone();
                            ps.endpoint_since_unix = op.started_at_unix;
                        }
                        plan.stats_updates.push((pid.clone(), ps.clone()));
                        any_stats_update = true;
                        ws.last_swap = Some(confirmed);
                    }

                    if let Some((old_name, new_name)) =
                        mem_opt.and_then(|m| m.profile_rename.as_ref())
                    {
                        plan.profile_renames.push((
                            op.target_mode,
                            op.target_id.clone(),
                            old_name.clone(),
                            new_name.clone(),
                        ));
                    }

                    if let Some(pid) = &profile_id {
                        ws.state = WatchState::Ok;
                        ws.message.clear();
                        if !endpoint.is_empty() {
                            ws.endpoint = endpoint.clone();
                        }
                        ws.awaiting_next_event = false;
                        plan.watch_updates.push((pid.clone(), ws));
                    }
                }
                PendingOpOutcome::CreateRecoveredWithoutAccount { endpoint } => {
                    plan.resolved_ops.push(op.clone());
                    plan.needs_persist = true;
                    plan.mark_owned.push(op.target_id.clone());
                    if let Some(pid) = &profile_id {
                        ws.state = WatchState::Degraded;
                        ws.message =
                            "туннель возвращён в owned после сбоя создания, но метаданные аккаунта не сохранились"
                                .to_owned();
                        if !endpoint.is_empty() {
                            ws.endpoint = endpoint.clone();
                        }
                        ws.awaiting_next_event = false;
                        plan.watch_updates.push((pid.clone(), ws));
                    }
                }
                PendingOpOutcome::NotApplied => {
                    plan.resolved_ops.push(op.clone());
                    if data.has_pending_op(op.target_mode, &op.target_id) {
                        plan.needs_persist = true;
                    }
                    if let Some(pid) = &profile_id {
                        ws.state = WatchState::Degraded;
                        ws.message =
                            "обновление не применилось на роутере — готово к следующему событию"
                                .to_owned();
                        if !op.old_endpoint.is_empty() {
                            ws.endpoint = op.old_endpoint.clone();
                        }
                        ws.awaiting_next_event = false;
                        plan.watch_updates.push((pid.clone(), ws));
                    }
                }
                PendingOpOutcome::Superseded { actual_endpoint } => {
                    plan.resolved_ops.push(op.clone());
                    if data.has_pending_op(op.target_mode, &op.target_id) {
                        plan.needs_persist = true;
                    }
                    if let Some(pid) = &profile_id {
                        ws.state = WatchState::Idle;
                        ws.message.clear();
                        ws.endpoint = actual_endpoint.clone();
                        ws.awaiting_next_event = false;
                        plan.watch_updates.push((pid.clone(), ws));
                    }
                }
                PendingOpOutcome::TargetGone => {
                    plan.resolved_ops.push(op.clone());
                    if data.has_pending_op(op.target_mode, &op.target_id) {
                        plan.needs_persist = true;
                    }
                    if let Some(pid) = &profile_id {
                        ws.state = WatchState::TargetMissing;
                        ws.message = "туннель удалён".to_owned();
                        ws.awaiting_next_event = false;
                        plan.watch_updates.push((pid.clone(), ws));
                    }
                }
                PendingOpOutcome::OwnershipLost => {
                    plan.resolved_ops.push(op.clone());
                    if data.has_pending_op(op.target_mode, &op.target_id) {
                        plan.needs_persist = true;
                    }
                    if let Some(pid) = &profile_id {
                        ws.state = WatchState::NotOwned;
                        ws.message = "утрачено владение или туннель защищён".to_owned();
                        ws.awaiting_next_event = false;
                        plan.watch_updates.push((pid.clone(), ws));
                    }
                }
            }

            plan.entries.push(AutopilotRecoveryEntry { op, outcome });
        }

        if any_stats_update || (self.stats_dirty && plan.needs_persist) {
            plan.stats_snapshot = Some(merged_stats);
        }
        plan
    }

    /// Фиксирует результаты восстановления в памяти ПОСЛЕ успешной записи `ModuleData`.
    pub fn commit_recovery(&mut self, plan: AutopilotRecoveryPlan) {
        let saved_stats = plan.stats_snapshot.is_some();
        for op in plan.resolved_ops {
            let key = (op.target_mode, op.target_id.clone());
            if self
                .pending
                .get(&key)
                .is_some_and(|cur| is_same_pending_op(&cur.op, &op))
            {
                self.pending.remove(&key);
            }
        }
        for (pid, ps) in plan.stats_updates {
            self.stats.insert(pid, ps);
        }
        for (pid, ws) in plan.watch_updates {
            self.watch.insert(pid, ws);
        }
        if saved_stats && self.pending.is_empty() {
            self.stats_dirty = false;
        }
    }

    /// Проверяет, есть ли в памяти незавершённая операция для любого режима с данным `tunnel_id`.
    pub(crate) fn has_pending_by_id(&self, tunnel_id: &str) -> bool {
        let id = tunnel_id.trim();
        !id.is_empty() && self.pending.keys().any(|(_, tid)| tid == id)
    }

    /// Обновляет эффективный набор подписок общего `PingCheck`, вычисленный оркестратором
    /// по свежему состоянию собственных активных туннелей.
    pub(crate) fn set_effective_subscriptions(&mut self, subs: BTreeSet<String>) {
        self.subscriptions = subs;
    }

    /// Удаляет из памяти незавершённые операции для исчезнувших туннелей после `reconcile_owned`.
    pub(crate) fn prune_stale_pending(&mut self, keep_ids: &BTreeSet<String>) {
        self.pending.retain(|(_, id), _| keep_ids.contains(id));
    }

    /// Фиксирует удаление туннеля (`tunnel.deleted`) в памяти автопилота без записи на диск.
    ///
    /// Возвращает обновлённые статусы наблюдения затронутых профилей для публикации `freevpn.watch`.
    pub(crate) fn note_tunnel_deleted(
        &mut self,
        data: &ModuleData,
        tunnel_id: &str,
        at_unix: i64,
    ) -> Vec<WatchStatus> {
        let id = tunnel_id.trim();
        if id.is_empty() {
            return Vec::new();
        }
        self.pending.retain(|(_, tid), _| tid != id);
        self.subscriptions.remove(id);

        let mut updated = Vec::new();
        for p in &data.config.profiles {
            if p.target_id != id {
                continue;
            }
            self.down_since.remove(&p.id);
            self.last_events.remove(&p.id);

            let is_active = is_profile_active(&data.config, p);
            if !is_active && !self.watch.contains_key(&p.id) {
                continue;
            }
            let mut ws = self.current_watch(&p.id);
            ws.state = WatchState::TargetMissing;
            ws.message = "туннель удалён".to_owned();
            ws.last_event_unix = ws.last_event_unix.max(at_unix);
            ws.endpoint.clear();
            ws.awaiting_next_event = false;
            self.watch.insert(p.id.clone(), ws.clone());
            updated.push(ws);
        }
        updated
    }

    /// Фиксирует незавершённую ручную операцию (`Ambiguous` или сбой финального сохранения)
    /// в памяти автопилота, блокируя наложение автопереключений до сверки перечитыванием.
    pub(crate) fn note_manual_pending_recovery(
        &mut self,
        data: &ModuleData,
        pending: PendingTunnelOp,
        message: String,
    ) -> Vec<WatchStatus> {
        let mode = pending.target_mode;
        let id = pending.target_id.trim().to_owned();
        let started = pending.started_at_unix;
        self.pending.insert(
            (mode, id.clone()),
            PendingAutopilotOp {
                op: pending,
                deferred_swap: None,
                profile_rename: None,
            },
        );
        self.stats_dirty = true;

        let mut updated = Vec::new();
        for p in &data.config.profiles {
            if p.target_mode != mode || p.target_id != id {
                continue;
            }
            let mut ws = self.current_watch(&p.id);
            ws.state = WatchState::PendingRecovery;
            ws.message = message.clone();
            ws.last_event_unix = ws.last_event_unix.max(started);
            ws.awaiting_next_event = true;
            self.watch.insert(p.id.clone(), ws.clone());
            updated.push(ws);
        }
        updated
    }

    /// Синхронизирует наблюдаемое состояние одного активного профиля по свежему чтению
    /// туннеля у ядра (`connected` или `tunnel.changed`).
    ///
    /// Возвращает `(eligible_for_pingcheck, changed_watch_status)`.
    /// Никогда не запускает сканер, не синтезирует провалов и не сбрасывает
    /// `awaiting_next_event`, если эндпоинт и доступность туннеля не изменились.
    pub(crate) fn note_tunnel_observed(
        &mut self,
        p: &Profile,
        data: &ModuleData,
        observed: Option<&TunnelRef>,
        at_unix: i64,
    ) -> (bool, Option<WatchStatus>) {
        let prev = self.current_watch(&p.id);
        let has_pending = self.has_pending_for(p.target_mode, &p.target_id)
            || data.has_pending_op(p.target_mode, &p.target_id);
        if has_pending {
            let mut next = prev.clone();
            next.state = WatchState::PendingRecovery;
            next.awaiting_next_event = true;
            if next.message.is_empty() {
                next.message =
                    "ожидание восстановления незавершённой операции обновления туннеля".to_owned();
            }
            let changed = next != prev;
            self.watch.insert(p.id.clone(), next.clone());
            return (false, changed.then_some(next));
        }

        let ineligible: Option<(WatchState, String, Option<String>)> =
            if let Some(tun) = observed {
                if !data.is_owned(&p.target_id) || tun.id != p.target_id || tun.mode != p.target_mode
                {
                    Some((
                        WatchState::NotOwned,
                        "чужой туннель: автопереключение запрещено".to_owned(),
                        None,
                    ))
                } else if tun.protected {
                    let msg = if tun.protect_reason.is_empty() {
                        "туннель защищён от изменений".to_owned()
                    } else {
                        tun.protect_reason.clone()
                    };
                    Some((WatchState::Protected, msg, Some(tun.endpoint.clone())))
                } else if p.provider == ProviderKind::Warp && !tun.is_warp {
                    Some((
                        WatchState::NotWarp,
                        "целевой туннель не является туннелем WARP".to_owned(),
                        Some(tun.endpoint.clone()),
                    ))
                } else if p.provider == ProviderKind::Proton && !tun.is_proton {
                    Some((
                        WatchState::NotProton,
                        "целевой туннель не является туннелем ProtonVPN".to_owned(),
                        Some(tun.endpoint.clone()),
                    ))
                } else if !tun.running {
                    Some((
                        WatchState::TargetStopped,
                        "туннель выключен — автопилот ждёт".to_owned(),
                        Some(tun.endpoint.clone()),
                    ))
                } else {
                    None
                }
            } else {
                Some((
                    WatchState::TargetMissing,
                    "туннель не найден".to_owned(),
                    Some(String::new()),
                ))
            };

        if let Some((state, message, endpoint_opt)) = ineligible {
            self.down_since.remove(&p.id);
            let mut next = prev.clone();
            next.state = state;
            next.message = message;
            if let Some(ep) = endpoint_opt {
                next.endpoint = ep;
            }
            next.awaiting_next_event = false;
            if at_unix > 0 {
                next.last_event_unix = next.last_event_unix.max(at_unix);
            }
            let changed = next != prev;
            self.watch.insert(p.id.clone(), next.clone());
            return (false, changed.then_some(next));
        }

        // Туннель собственный, незащищённый, нужного провайдера и запущен.
        let Some(tun) = observed else {
            return (false, None);
        };
        let mut next = prev.clone();
        let endpoint_changed_externally =
            !prev.endpoint.is_empty() && !tun.endpoint.is_empty() && prev.endpoint != tun.endpoint;
        let became_eligible_again = matches!(
            prev.state,
            WatchState::TargetStopped
                | WatchState::TargetMissing
                | WatchState::Protected
                | WatchState::NotOwned
                | WatchState::NotWarp
                | WatchState::NotProton
        );
        if endpoint_changed_externally || became_eligible_again {
            self.down_since.remove(&p.id);
            next.state = WatchState::Idle;
            next.message.clear();
            next.awaiting_next_event = false;
            if at_unix > 0 {
                next.last_event_unix = next.last_event_unix.max(at_unix);
            }
        }
        if !tun.endpoint.is_empty() {
            next.endpoint = tun.endpoint.clone();
        }
        let changed = next != prev;
        self.watch.insert(p.id.clone(), next.clone());
        (true, changed.then_some(next))
    }

    fn apply_commit_to_memory(&mut self, commit: AutopilotCommit, saved_stats: bool) {
        if let Some(cfg) = commit.reconciled_config {
            self.reconcile_subscriptions(&cfg, 0);
        }
        for t in commit.transitions {
            self.watch.insert(t.profile_id.clone(), t.next_watch);
            if let Some(ps) = t.next_stats {
                self.stats.insert(t.profile_id.clone(), ps);
                self.stats_dirty = true;
            }
            self.apply_down_since(&t.profile_id, t.next_down_since);
            if let Some(le) = t.next_last_event {
                self.last_events.insert(t.profile_id.clone(), le);
            }
            let key = (t.target_mode, t.target_id);
            if let Some(pending) = t.pending_op {
                self.pending.insert(key, pending);
            } else if let Some(expected) = t.clear_pending_matching
                && self
                    .pending
                    .get(&key)
                    .is_some_and(|cur| is_same_pending_op(&cur.op, &expected))
            {
                self.pending.remove(&key);
            }
        }
        if saved_stats && self.pending.is_empty() {
            self.stats_dirty = false;
        }
    }

    fn apply_down_since(&mut self, profile_id: &str, update: DownSinceUpdate) {
        match update {
            DownSinceUpdate::Keep => {}
            DownSinceUpdate::SetIfAbsent(ts) => {
                self.down_since.entry(profile_id.to_owned()).or_insert(ts);
            }
            DownSinceUpdate::Clear => {
                self.down_since.remove(profile_id);
            }
        }
    }

    fn current_watch(&self, profile_id: &str) -> WatchStatus {
        self.watch.get(profile_id).cloned().unwrap_or_else(|| WatchStatus {
            profile_id: profile_id.to_owned(),
            state: WatchState::Idle,
            ..WatchStatus::default()
        })
    }

    fn plan_recovery_event(
        &self,
        p: &Profile,
        at_unix: i64,
        latency_ms: u32,
        data: &ModuleData,
        tunnels: &dyn TunnelDirectory,
    ) -> (AutopilotReaction, Option<ProfileTransition>) {
        let cur_ws = self.current_watch(&p.id);
        // Отсекаем устаревшие (out-of-order) и точные дубликаты Recovered.
        if let Some(last) = self.last_events.get(&p.id) {
            if at_unix > 0 && last.at_unix > 0 && at_unix < last.at_unix {
                return (
                    AutopilotReaction {
                        profile_id: p.id.clone(),
                        watch_status: cur_ws,
                        swap_event: None,
                        swapped: false,
                    },
                    None,
                );
            }
            if at_unix > 0 && at_unix == last.at_unix && last.kind == LastEventKind::Recovered {
                return (
                    AutopilotReaction {
                        profile_id: p.id.clone(),
                        watch_status: cur_ws,
                        swap_event: None,
                        swapped: false,
                    },
                    None,
                );
            }
        }

        let has_pending = self.has_pending_for(p.target_mode, &p.target_id)
            || data.has_pending_op(p.target_mode, &p.target_id);

        // Повторное Recovered для уже здорового профиля без простоя — идемпотентный дубль.
        if cur_ws.state == WatchState::Ok
            && !cur_ws.awaiting_next_event
            && !self.down_since.contains_key(&p.id)
            && !has_pending
        {
            return (
                AutopilotReaction {
                    profile_id: p.id.clone(),
                    watch_status: cur_ws,
                    swap_event: None,
                    swapped: false,
                },
                None,
            );
        }

        // B51: событие Recovered не должно влиять на чужие, защищённые, отсутствующие
        // или выключенные туннели.
        if !data.is_owned(&p.target_id) {
            return (
                AutopilotReaction {
                    profile_id: p.id.clone(),
                    watch_status: cur_ws,
                    swap_event: None,
                    swapped: false,
                },
                None,
            );
        }
        let Ok(tun) = tunnels.get_tunnel(p.target_mode, &p.target_id) else {
            return (
                AutopilotReaction {
                    profile_id: p.id.clone(),
                    watch_status: cur_ws,
                    swap_event: None,
                    swapped: false,
                },
                None,
            );
        };
        let wrong_provider = (p.provider == ProviderKind::Warp && !tun.is_warp)
            || (p.provider == ProviderKind::Proton && !tun.is_proton);
        if tun.id != p.target_id
            || tun.mode != p.target_mode
            || tun.protected
            || !tun.running
            || wrong_provider
        {
            return (
                AutopilotReaction {
                    profile_id: p.id.clone(),
                    watch_status: cur_ws,
                    swap_event: None,
                    swapped: false,
                },
                None,
            );
        }
        let endpoint = tun.endpoint;
        let downtime = self
            .down_since
            .get(&p.id)
            .map(|since| at_unix.saturating_sub(*since).max(0) as u64)
            .unwrap_or(0);

        let next_stats = self.compute_check_stats(
            &p.id,
            CheckInput {
                at_unix,
                endpoint: &endpoint,
                ok: true,
                latency_ms,
                downtime_secs: downtime,
                reason: "",
            },
        );

        let mut next_ws = cur_ws;
        next_ws.state = if has_pending {
            WatchState::PendingRecovery
        } else {
            WatchState::Ok
        };
        if !has_pending {
            next_ws.message.clear();
        }
        next_ws.last_event_unix = at_unix;
        next_ws.endpoint = endpoint;
        // При незавершённой pending-операции не снимаем блокировку до сверки,
        // иначе повторный отказ мог бы наложиться на неподтверждённую запись.
        next_ws.awaiting_next_event = has_pending;

        let reaction = AutopilotReaction {
            profile_id: p.id.clone(),
            watch_status: next_ws.clone(),
            swap_event: None,
            swapped: false,
        };
        let transition = ProfileTransition {
            profile_id: p.id.clone(),
            provider: p.provider,
            target_mode: p.target_mode,
            target_id: p.target_id.clone(),
            next_watch: next_ws,
            next_stats: Some(next_stats),
            next_down_since: DownSinceUpdate::Clear,
            next_last_event: Some(LastEventKey {
                kind: LastEventKind::Recovered,
                at_unix,
                reason: String::new(),
            }),
            swap_event: None,
            persist_stats: false,
            profile_rename: None,
            pending_op: None,
            clear_pending_matching: None,
            target_peer_public_key: String::new(),
        };
        (reaction, Some(transition))
    }

    fn plan_failure_event(
        &self,
        p: &Profile,
        ctx: FailureContext<'_>,
        data: &ModuleData,
        tunnels: &dyn TunnelDirectory,
        scanner: &mut dyn WarpSwapScanner,
    ) -> PreparedStep {
        let (reason, at_unix, wan_up, already_acted_target) = (
            ctx.reason,
            ctx.at_unix,
            ctx.wan_up,
            ctx.already_acted_target,
        );
        let cur_ws = self.current_watch(&p.id);

        // 1. Защита от устаревших (out-of-order) и точных дубликатов Failed.
        if let Some(last) = self.last_events.get(&p.id) {
            if at_unix > 0 && last.at_unix > 0 && at_unix < last.at_unix {
                return PreparedStep::Ready(Box::new(ReadyStep {
                    reaction: AutopilotReaction {
                        profile_id: p.id.clone(),
                        watch_status: cur_ws,
                        swap_event: None,
                        swapped: false,
                    },
                    transition: None,
                }));
            }
            if at_unix > 0
                && at_unix == last.at_unix
                && last.kind == LastEventKind::Failed
                && last.reason == reason
            {
                return PreparedStep::Ready(Box::new(ReadyStep {
                    reaction: AutopilotReaction {
                        profile_id: p.id.clone(),
                        watch_status: cur_ws,
                        swap_event: None,
                        swapped: false,
                    },
                    transition: None,
                }));
            }
        }

        let event_key = LastEventKey {
            kind: LastEventKind::Failed,
            at_unix,
            reason: reason.to_owned(),
        };

        // 2. Защита от наложения на незавершённую операцию (pending) или второй профиль того же туннеля.
        if already_acted_target
            || self.has_pending_for(p.target_mode, &p.target_id)
            || data.has_pending_op(p.target_mode, &p.target_id)
        {
            let mut ws = cur_ws;
            ws.state = WatchState::PendingRecovery;
            ws.message =
                "ожидание восстановления незавершённой операции обновления туннеля".to_owned();
            ws.last_event_unix = at_unix;
            ws.awaiting_next_event = true;
            return ready_simple(
                p,
                ws,
                None,
                DownSinceUpdate::SetIfAbsent(at_unix),
                Some(event_key),
            );
        }

        // 2.5. B51: чужой туннель никогда не затрагивается автопилотом (даже при WAN down или без аккаунта).
        if !data.is_owned(&p.target_id) {
            let mut ws = cur_ws;
            ws.state = WatchState::NotOwned;
            ws.message = "чужой туннель: автопереключение запрещено".to_owned();
            ws.last_event_unix = at_unix;
            return ready_simple(p, ws, None, DownSinceUpdate::Keep, Some(event_key));
        }

        // 3. B51: при неактивном WAN замена не выполняется (простой фиксируется для статистики).
        if !wan_up {
            let mut ws = cur_ws;
            ws.state = WatchState::WanDown;
            ws.message = "нет подключения к провайдеру".to_owned();
            ws.last_event_unix = at_unix;
            return ready_simple(
                p,
                ws,
                None,
                DownSinceUpdate::SetIfAbsent(at_unix),
                Some(event_key),
            );
        }

        // 4. B51: автопилот никогда не регистрирует новый аккаунт.
        if p.provider == ProviderKind::Proton && data.proton.is_none() {
            let mut ws = cur_ws;
            ws.state = WatchState::NoAccount;
            ws.message = "подключите ProtonVPN".to_owned();
            ws.last_event_unix = at_unix;
            return ready_simple(
                p,
                ws,
                None,
                DownSinceUpdate::SetIfAbsent(at_unix),
                Some(event_key),
            );
        }
        let has_warp_account = data.account.is_some()
            || data
                .tunnel_accounts
                .iter()
                .any(|ta| ta.tunnel_mode == p.target_mode && ta.tunnel_id == p.target_id);
        if p.provider == ProviderKind::Warp && !has_warp_account {
            let mut ws = cur_ws;
            ws.state = WatchState::NoAccount;
            ws.message = "зарегистрируйте учётную запись WARP".to_owned();
            ws.last_event_unix = at_unix;
            return ready_simple(
                p,
                ws,
                None,
                DownSinceUpdate::SetIfAbsent(at_unix),
                Some(event_key),
            );
        }

        // 5. B51: туннель обязан существовать, совпадать по (mode, id), быть в owned,
        // незащищённым, нужного провайдера и включённым.
        let tun = match tunnels.get_tunnel(p.target_mode, &p.target_id) {
            Ok(t) => t,
            Err(err) => {
                let mut ws = cur_ws;
                ws.state = WatchState::TargetMissing;
                ws.message = format!("туннель не найден: {err}");
                ws.last_event_unix = at_unix;
                return ready_simple(
                    p,
                    ws,
                    None,
                    DownSinceUpdate::SetIfAbsent(at_unix),
                    Some(event_key),
                );
            }
        };

        if tun.id != p.target_id || tun.mode != p.target_mode || !data.is_owned(&tun.id) {
            let mut ws = cur_ws;
            ws.state = WatchState::NotOwned;
            ws.message = "чужой туннель: автопереключение запрещено".to_owned();
            ws.last_event_unix = at_unix;
            return ready_simple(p, ws, None, DownSinceUpdate::Keep, Some(event_key));
        }

        if tun.protected {
            let mut ws = cur_ws;
            ws.state = WatchState::Protected;
            ws.message = if tun.protect_reason.is_empty() {
                "туннель защищён от изменений".to_owned()
            } else {
                tun.protect_reason.clone()
            };
            ws.last_event_unix = at_unix;
            return ready_simple(p, ws, None, DownSinceUpdate::Keep, Some(event_key));
        }

        if p.provider == ProviderKind::Warp && !tun.is_warp {
            let mut ws = cur_ws;
            ws.state = WatchState::NotWarp;
            ws.message = "целевой туннель не является туннелем WARP".to_owned();
            ws.last_event_unix = at_unix;
            return ready_simple(p, ws, None, DownSinceUpdate::Keep, Some(event_key));
        }
        if p.provider == ProviderKind::Proton && !tun.is_proton {
            let mut ws = cur_ws;
            ws.state = WatchState::NotProton;
            ws.message = "целевой туннель не является туннелем ProtonVPN".to_owned();
            ws.last_event_unix = at_unix;
            return ready_simple(p, ws, None, DownSinceUpdate::Keep, Some(event_key));
        }

        if !tun.running {
            let mut ws = cur_ws;
            ws.state = WatchState::TargetStopped;
            ws.message = "туннель выключен — автопилот ждёт".to_owned();
            ws.last_event_unix = at_unix;
            ws.endpoint = tun.endpoint.clone();
            return ready_simple(p, ws, None, DownSinceUpdate::Keep, Some(event_key));
        }

        let check_stats = self.compute_check_stats(
            &p.id,
            CheckInput {
                at_unix,
                endpoint: &tun.endpoint,
                ok: false,
                latency_ms: 0,
                downtime_secs: 0,
                reason,
            },
        );

        // 6. `MODULES.md` §9 (`tunnel.check`): одно `failed` -> одна замена без блокировки до `recovered`.
        // Повторные `failed` при продолжающемся отказе туннеля также выполняют по одной замене.
        let attempt = SwapAttempt {
            tun,
            check_stats,
            event_key,
        };
        match p.provider {
            ProviderKind::Warp => self.plan_warp_swap(p, ctx, attempt, data, tunnels, scanner),
            ProviderKind::Proton => self.plan_proton_swap(p, ctx, attempt, data),
        }
    }

    fn plan_warp_swap(
        &self,
        p: &Profile,
        ctx: FailureContext<'_>,
        attempt: SwapAttempt,
        data: &ModuleData,
        tunnels: &dyn TunnelDirectory,
        scanner: &mut dyn WarpSwapScanner,
    ) -> PreparedStep {
        let (reason, at_unix, default_wan_iface) =
            (ctx.reason, ctx.at_unix, ctx.default_wan_iface);
        let SwapAttempt {
            tun,
            check_stats,
            event_key,
        } = attempt;
        let prev_watch = self.current_watch(&p.id);

        // B42: проверка несовместимости Native + WG до запуска сканера.
        if p.target_mode == TargetMode::Native && p.filters.protocol == Protocol::Wg {
            return ready_swap_error(
                SwapTransitionInput {
                    profile: p,
                    tun: &tun,
                    prev_watch,
                    reason,
                    at_unix,
                    chosen: None,
                    next_stats: check_stats,
                    event_key,
                    clear_pending_matching: None,
                },
                "тип Native WG требует протокол AmneziaWG".to_owned(),
            );
        }

        if !scanner.is_available() {
            let mut ws = prev_watch;
            ws.state = WatchState::ScannerUnavailable;
            ws.message = "модуль сканера awgm-warpscout не найден".to_owned();
            ws.last_event_unix = at_unix;
            return ready_simple(
                p,
                ws,
                Some(check_stats),
                DownSinceUpdate::SetIfAbsent(at_unix),
                Some(event_key),
            );
        }
        if scanner.is_busy() {
            let mut ws = prev_watch;
            ws.state = WatchState::ScannerBusy;
            ws.message = "сканер занят — ожидание следующего события".to_owned();
            ws.last_event_unix = at_unix;
            return ready_simple(
                p,
                ws,
                Some(check_stats),
                DownSinceUpdate::SetIfAbsent(at_unix),
                Some(event_key),
            );
        }

        // B18/B51: выбираем собственный ключ целевого туннеля (или свободный основной),
        // запрещая конфликт с любым другим туннелем (включая неучтённый или защищённый).
        let swap_acct = match pick_swap_account(data, tunnels, &tun) {
            Ok(a) => a,
            Err(err) => {
                return ready_swap_error(
                    SwapTransitionInput {
                        profile: p,
                        tun: &tun,
                        prev_watch,
                        reason,
                        at_unix,
                        chosen: None,
                        next_stats: check_stats,
                        event_key,
                        clear_pending_matching: None,
                    },
                    err.to_string(),
                );
            }
        };

        // B51: никогда не сканируем через сам заменяемый WARP-туннель.
        let mut scan_iface = data.config.scan_interface.clone();
        if !scan_iface.is_empty() && !tun.iface.is_empty() && scan_iface == tun.iface {
            scan_iface = default_wan_iface.to_owned();
        }
        if scan_iface.is_empty() {
            scan_iface = default_wan_iface.to_owned();
        }
        if !tun.iface.is_empty() && scan_iface == tun.iface {
            return ready_swap_error(
                SwapTransitionInput {
                    profile: p,
                    tun: &tun,
                    prev_watch,
                    reason,
                    at_unix,
                    chosen: None,
                    next_stats: check_stats,
                    event_key,
                    clear_pending_matching: None,
                },
                "нельзя сканировать через сам заменяемый WARP-туннель".to_owned(),
            );
        }
        let base_awg = data.config.awg.clone();

        let mut hits = match scanner.scan_for_swap(
            &swap_acct,
            &p.filters,
            &base_awg,
            &tun.endpoint,
            &scan_iface,
        ) {
            Ok(h) => h,
            Err(err) => {
                return ready_swap_error(
                    SwapTransitionInput {
                        profile: p,
                        tun: &tun,
                        prev_watch,
                        reason,
                        at_unix,
                        chosen: None,
                        next_stats: check_stats,
                        event_key,
                        clear_pending_matching: None,
                    },
                    err.to_string(),
                );
            }
        };

        // Не заменяем туннель обратно на его же отказавший эндпоинт.
        hits.retain(|h| h.endpoint != tun.endpoint);
        if hits.is_empty() {
            return ready_swap_error(
                SwapTransitionInput {
                    profile: p,
                    tun: &tun,
                    prev_watch,
                    reason,
                    at_unix,
                    chosen: None,
                    next_stats: check_stats,
                    event_key,
                    clear_pending_matching: None,
                },
                "ни одного подходящего узла не найдено".to_owned(),
            );
        }

        sort_hits(&mut hits);
        let best = hits.remove(0);
        if let Err(err) = valid_endpoint(&best.endpoint) {
            return ready_swap_error(
                SwapTransitionInput {
                    profile: p,
                    tun: &tun,
                    prev_watch,
                    reason,
                    at_unix,
                    chosen: Some(&best),
                    next_stats: check_stats,
                    event_key,
                    clear_pending_matching: None,
                },
                format!("сканер вернул некорректный узел: {err}"),
            );
        }

        let winning_awg = if p.filters.protocol == Protocol::Wg {
            None
        } else {
            Some(best.awg.clone().unwrap_or(base_awg))
        };
        let swap_opts = SwapOptions {
            protocol: Some(p.filters.protocol),
            awg: winning_awg,
            peer_public_key: None,
        };
        let target_name = if data.config.auto_rename && !best.colo.is_empty() {
            derive_warp_tunnel_name(&tun.name, &best.colo).unwrap_or_else(|| tun.name.clone())
        } else {
            tun.name.clone()
        };
        let pending = PendingTunnelOp {
            kind: PendingOpKind::WarpSwap,
            target_mode: p.target_mode,
            target_id: p.target_id.trim().to_owned(),
            profile_id: p.id.clone(),
            old_endpoint: tun.endpoint.clone(),
            target_endpoint: best.endpoint.clone(),
            target_peer_public_key: String::new(),
            target_name,
            started_at_unix: at_unix,
            tunnel_applied: false,
        };

        PreparedStep::PlannedSwap(Box::new(PlannedAutopilotSwap {
            profile: p.clone(),
            initial_tun: tun,
            prev_watch,
            reason: reason.to_owned(),
            at_unix,
            chosen: best,
            swap_opts,
            pending,
            check_stats,
            event_key,
            auto_rename: data.config.auto_rename,
            proton_server_name: String::new(),
        }))
    }

    fn plan_proton_swap(
        &self,
        p: &Profile,
        ctx: FailureContext<'_>,
        attempt: SwapAttempt,
        data: &ModuleData,
    ) -> PreparedStep {
        let (reason, at_unix) = (ctx.reason, ctx.at_unix);
        let SwapAttempt {
            tun,
            check_stats,
            event_key,
        } = attempt;
        let prev_watch = self.current_watch(&p.id);
        let Some(proton) = data.proton.as_ref() else {
            return ready_swap_error(
                SwapTransitionInput {
                    profile: p,
                    tun: &tun,
                    prev_watch,
                    reason,
                    at_unix,
                    chosen: None,
                    next_stats: check_stats,
                    event_key,
                    clear_pending_matching: None,
                },
                "ProtonVPN не подключён".to_owned(),
            );
        };

        let candidates = select_proton_candidates(&proton.servers, &p.filters, &tun.endpoint);
        let Some(srv) = candidates
            .into_iter()
            .find(|s| valid_endpoint(&s.endpoint).is_ok() && !s.public_key.trim().is_empty())
        else {
            return ready_swap_error(
                SwapTransitionInput {
                    profile: p,
                    tun: &tun,
                    prev_watch,
                    reason,
                    at_unix,
                    chosen: None,
                    next_stats: check_stats,
                    event_key,
                    clear_pending_matching: None,
                },
                "в списке ProtonVPN нет другого подходящего сервера".to_owned(),
            );
        };

        let hit = proton_server_as_hit(&srv);
        // B49/B60: одна замена сервера на одно событие отказа, обновляются и endpoint, и peer_public_key.
        let swap_opts = SwapOptions {
            protocol: None,
            awg: None,
            peer_public_key: Some(srv.public_key.clone()),
        };
        let pending = PendingTunnelOp {
            kind: PendingOpKind::ProtonSwap,
            target_mode: p.target_mode,
            target_id: p.target_id.trim().to_owned(),
            profile_id: p.id.clone(),
            old_endpoint: tun.endpoint.clone(),
            target_endpoint: srv.endpoint.clone(),
            target_peer_public_key: srv.public_key,
            target_name: tun.name.clone(),
            started_at_unix: at_unix,
            tunnel_applied: false,
        };

        PreparedStep::PlannedSwap(Box::new(PlannedAutopilotSwap {
            profile: p.clone(),
            initial_tun: tun,
            prev_watch,
            reason: reason.to_owned(),
            at_unix,
            chosen: hit,
            swap_opts,
            pending,
            check_stats,
            event_key,
            auto_rename: false,
            proton_server_name: srv.name,
        }))
    }

    fn compute_check_stats(&self, profile_id: &str, sample: CheckInput<'_>) -> ProfileStats {
        let (at_unix, endpoint, ok, latency_ms, downtime_secs, reason) = (
            sample.at_unix,
            sample.endpoint,
            sample.ok,
            sample.latency_ms,
            sample.downtime_secs,
            sample.reason,
        );
        let mut ps = self.stats.get(profile_id).cloned().unwrap_or_else(|| {
            ProfileStats::fresh(profile_id.to_owned(), endpoint.to_owned(), at_unix)
        });
        if ps.started_at_unix == 0 {
            ps.started_at_unix = at_unix;
        }
        if !endpoint.is_empty() && ps.current_endpoint != endpoint {
            ps.current_endpoint = endpoint.to_owned();
            ps.endpoint_since_unix = at_unix;
        } else if !endpoint.is_empty() && ps.endpoint_since_unix == 0 {
            ps.endpoint_since_unix = at_unix;
        }
        ps.checks_total += 1;
        ps.downtime_secs_total = ps.downtime_secs_total.saturating_add(downtime_secs);
        if ok {
            ps.checks_ok += 1;
            if latency_ms > 0 {
                ps.latency_sum_ms += u64::from(latency_ms);
                ps.latency_count += 1;
                if ps.min_latency_ms == 0 || latency_ms < ps.min_latency_ms {
                    ps.min_latency_ms = latency_ms;
                }
                if latency_ms > ps.max_latency_ms {
                    ps.max_latency_ms = latency_ms;
                }
                ps.avg_latency_ms =
                    ((ps.latency_sum_ms + ps.latency_count / 2) / ps.latency_count) as u32;
            }
        } else {
            ps.checks_fail += 1;
        }
        ps.samples.push(CheckSample {
            at_unix,
            ok,
            latency_ms,
            colo: String::new(),
            loc: String::new(),
            swapped: false,
            reason: if ok { String::new() } else { reason.to_owned() },
        });
        if ps.samples.len() > MAX_CHECK_SAMPLES {
            let drop_n = ps.samples.len() - MAX_CHECK_SAMPLES;
            ps.samples.drain(..drop_n);
        }
        ps
    }
}

fn execute_planned_swap(
    plan: PlannedAutopilotSwap,
    data: &ModuleData,
    tunnels: &mut dyn TunnelDirectory,
) -> (AutopilotReaction, Option<ProfileTransition>) {
    let mode = plan.profile.target_mode;
    let id = &plan.profile.target_id;
    let clear_own_marker = Some(plan.pending.clone());

    // B51/B52: перед PUT перечитываем туннель — проверяем владение, защиту,
    // активность, тип провайдера и отсутствие внешней смены эндпоинта.
    match tunnels.get_tunnel(mode, id) {
        Ok(cur) => {
            if let Some(abort_msg) =
                check_pre_swap_drift(&cur, &plan.profile, &plan.initial_tun, data)
            {
                return build_swap_transition(
                    SwapTransitionInput {
                        profile: &plan.profile,
                        tun: &plan.initial_tun,
                        prev_watch: plan.prev_watch,
                        reason: &plan.reason,
                        at_unix: plan.at_unix,
                        chosen: Some(&plan.chosen),
                        next_stats: plan.check_stats,
                        event_key: plan.event_key,
                        clear_pending_matching: clear_own_marker,
                    },
                    SwapTransitionResult::DefiniteErr(abort_msg),
                );
            }
        }
        Err(err) => {
            let msg = if plan.profile.provider == ProviderKind::Proton {
                format!("туннель ProtonVPN недоступен перед сменой: {err}")
            } else {
                format!("туннель недоступен после скана: {err}")
            };
            return build_swap_transition(
                SwapTransitionInput {
                    profile: &plan.profile,
                    tun: &plan.initial_tun,
                    prev_watch: plan.prev_watch,
                    reason: &plan.reason,
                    at_unix: plan.at_unix,
                    chosen: Some(&plan.chosen),
                    next_stats: plan.check_stats,
                    event_key: plan.event_key,
                    clear_pending_matching: clear_own_marker,
                },
                SwapTransitionResult::DefiniteErr(msg),
            );
        }
    }

    if let Err(err) = tunnels.swap_endpoint(mode, id, &plan.chosen.endpoint, &plan.swap_opts) {
        if matches!(err, FreeVpnError::TunnelsUnavailable(_)) {
            let message = if plan.profile.provider == ProviderKind::Proton {
                format!(
                    "смена сервера {} не подтверждена (ожидается сверка): {err}",
                    plan.proton_server_name
                )
            } else {
                format!("подмена endpoint не подтверждена (ожидается сверка): {err}")
            };
            return build_swap_transition(
                SwapTransitionInput {
                    profile: &plan.profile,
                    tun: &plan.initial_tun,
                    prev_watch: plan.prev_watch,
                    reason: &plan.reason,
                    at_unix: plan.at_unix,
                    chosen: Some(&plan.chosen),
                    next_stats: plan.check_stats,
                    event_key: plan.event_key,
                    clear_pending_matching: None,
                },
                SwapTransitionResult::AmbiguousErr {
                    pending: Box::new(plan.pending),
                    message,
                },
            );
        }
        let message = if plan.profile.provider == ProviderKind::Proton {
            format!("смена сервера {}: {err}", plan.proton_server_name)
        } else {
            format!("подмена endpoint: {err}")
        };
        return build_swap_transition(
            SwapTransitionInput {
                profile: &plan.profile,
                tun: &plan.initial_tun,
                prev_watch: plan.prev_watch,
                reason: &plan.reason,
                at_unix: plan.at_unix,
                chosen: Some(&plan.chosen),
                next_stats: plan.check_stats,
                event_key: plan.event_key,
                clear_pending_matching: clear_own_marker,
            },
            SwapTransitionResult::DefiniteErr(message),
        );
    }

    let mut profile_rename = None;
    if plan.profile.provider == ProviderKind::Warp
        && plan.auto_rename
        && !plan.chosen.colo.is_empty()
        && let Some(new_name) = derive_warp_tunnel_name(&plan.initial_tun.name, &plan.chosen.colo)
        && new_name != plan.initial_tun.name
        && tunnels.rename_tunnel(mode, id, &new_name).is_ok()
    {
        profile_rename = Some((plan.initial_tun.name.clone(), new_name));
    }

    let peer_public_key = if plan.profile.provider == ProviderKind::Proton {
        plan.pending.target_peer_public_key
    } else {
        String::new()
    };

    build_swap_transition(
        SwapTransitionInput {
            profile: &plan.profile,
            tun: &plan.initial_tun,
            prev_watch: plan.prev_watch,
            reason: &plan.reason,
            at_unix: plan.at_unix,
            chosen: Some(&plan.chosen),
            next_stats: plan.check_stats,
            event_key: plan.event_key,
            clear_pending_matching: clear_own_marker,
        },
        SwapTransitionResult::Applied {
            profile_rename,
            peer_public_key,
        },
    )
}

fn build_swap_transition(
    input: SwapTransitionInput<'_>,
    outcome: SwapTransitionResult,
) -> (AutopilotReaction, Option<ProfileTransition>) {
    let SwapTransitionInput {
        profile: p,
        tun,
        prev_watch,
        reason,
        at_unix,
        chosen,
        mut next_stats,
        event_key,
        clear_pending_matching,
    } = input;

    let new_endpoint = chosen.map(|h| h.endpoint.clone()).unwrap_or_default();
    let colo = chosen.map(|h| h.colo.clone()).unwrap_or_default();
    let loc = chosen.map(|h| h.loc.clone()).unwrap_or_default();
    let ping_ms = chosen.map(|h| h.ping_ms).unwrap_or(0);

    let (ok, error, watch_state, profile_rename, pending_op, peer_public_key) = match outcome {
        SwapTransitionResult::Applied {
            profile_rename,
            peer_public_key,
        } => (
            true,
            String::new(),
            WatchState::Ok,
            profile_rename,
            None,
            peer_public_key,
        ),
        SwapTransitionResult::AmbiguousErr { pending, message } => (
            false,
            message,
            WatchState::PendingRecovery,
            None,
            Some(PendingAutopilotOp {
                op: *pending,
                deferred_swap: None,
                profile_rename: None,
            }),
            String::new(),
        ),
        SwapTransitionResult::DefiniteErr(message) => (
            false,
            message,
            WatchState::Degraded,
            None,
            None,
            String::new(),
        ),
    };

    let profile_name = match &profile_rename {
        Some((old_name, new_name)) if p.name == *old_name => new_name.clone(),
        _ => p.name.clone(),
    };

    let ev = SwapEvent {
        at_unix,
        profile_id: p.id.clone(),
        profile_name,
        target_mode: p.target_mode,
        target_id: p.target_id.clone(),
        reason: reason.to_owned(),
        old_endpoint: tun.endpoint.clone(),
        new_endpoint: new_endpoint.clone(),
        colo,
        loc,
        ping_ms,
        ok,
        error: error.clone(),
    };

    apply_swap_to_stats(&mut next_stats, at_unix, ok, &new_endpoint);

    let mut ws = prev_watch;
    ws.state = watch_state;
    ws.message = if ok { String::new() } else { error };
    ws.last_event_unix = at_unix;
    if ok && !new_endpoint.is_empty() {
        ws.endpoint = new_endpoint;
    }
    // `MODULES.md` §9: блокировки до `recovered` нет; `awaiting_next_event` удерживается
    // только пока открыта незавершённая pending-операция (`PendingRecovery`).
    ws.awaiting_next_event = pending_op.is_some();
    ws.last_swap = Some(ev.clone());

    let pending_op = pending_op.map(|mut po| {
        po.deferred_swap = Some(ev.clone());
        po
    });

    let reaction = AutopilotReaction {
        profile_id: p.id.clone(),
        watch_status: ws.clone(),
        swap_event: Some(ev.clone()),
        swapped: ok,
    };
    let transition = ProfileTransition {
        profile_id: p.id.clone(),
        provider: p.provider,
        target_mode: p.target_mode,
        target_id: p.target_id.clone(),
        next_watch: ws,
        next_stats: Some(next_stats),
        next_down_since: DownSinceUpdate::SetIfAbsent(at_unix),
        next_last_event: Some(event_key),
        swap_event: Some(ev),
        persist_stats: ok,
        profile_rename,
        pending_op,
        clear_pending_matching,
        target_peer_public_key: peer_public_key,
    };
    (reaction, Some(transition))
}

fn ready_swap_error(input: SwapTransitionInput<'_>, msg: String) -> PreparedStep {
    let (reaction, transition) =
        build_swap_transition(input, SwapTransitionResult::DefiniteErr(msg));
    PreparedStep::Ready(Box::new(ReadyStep {
        reaction,
        transition,
    }))
}

fn ready_simple(
    p: &Profile,
    ws: WatchStatus,
    next_stats: Option<ProfileStats>,
    down_since: DownSinceUpdate,
    event_key: Option<LastEventKey>,
) -> PreparedStep {
    let (reaction, transition) = simple_transition(p, ws, next_stats, down_since, event_key);
    PreparedStep::Ready(Box::new(ReadyStep {
        reaction,
        transition,
    }))
}

fn is_same_pending_op(a: &PendingTunnelOp, b: &PendingTunnelOp) -> bool {
    a.kind == b.kind
        && a.target_mode == b.target_mode
        && a.target_id.trim() == b.target_id.trim()
        && a.profile_id == b.profile_id
        && a.old_endpoint == b.old_endpoint
        && a.target_endpoint == b.target_endpoint
        && a.target_peer_public_key == b.target_peer_public_key
        && a.started_at_unix == b.started_at_unix
}

fn simple_transition(
    p: &Profile,
    ws: WatchStatus,
    next_stats: Option<ProfileStats>,
    down_since: DownSinceUpdate,
    event_key: Option<LastEventKey>,
) -> (AutopilotReaction, Option<ProfileTransition>) {
    let reaction = AutopilotReaction {
        profile_id: p.id.clone(),
        watch_status: ws.clone(),
        swap_event: None,
        swapped: false,
    };
    let transition = ProfileTransition {
        profile_id: p.id.clone(),
        provider: p.provider,
        target_mode: p.target_mode,
        target_id: p.target_id.clone(),
        next_watch: ws,
        next_stats,
        next_down_since: down_since,
        next_last_event: event_key,
        swap_event: None,
        persist_stats: false,
        profile_rename: None,
        pending_op: None,
        clear_pending_matching: None,
        target_peer_public_key: String::new(),
    };
    (reaction, Some(transition))
}

fn check_pre_swap_drift(
    cur: &TunnelRef,
    p: &Profile,
    initial: &TunnelRef,
    data: &ModuleData,
) -> Option<String> {
    if cur.id != p.target_id || cur.mode != p.target_mode || !data.is_owned(&cur.id) {
        return Some("туннель утратил владение во время подготовки замены".to_owned());
    }
    if cur.protected {
        return Some("туннель стал защищённым во время подготовки замены".to_owned());
    }
    if p.provider == ProviderKind::Warp && !cur.is_warp {
        return Some("целевой туннель перестал быть туннелем WARP".to_owned());
    }
    if p.provider == ProviderKind::Proton && !cur.is_proton {
        return Some("целевой туннель перестал быть туннелем ProtonVPN".to_owned());
    }
    if !cur.running {
        return Some("туннель остановлен во время поиска узла".to_owned());
    }
    if cur.endpoint != initial.endpoint {
        return Some("endpoint туннеля изменился внешне во время поиска узла".to_owned());
    }
    None
}

fn apply_swap_to_stats(ps: &mut ProfileStats, at_unix: i64, ok: bool, new_ep: &str) {
    if ok {
        ps.swaps_ok += 1;
        if !new_ep.is_empty() {
            ps.current_endpoint = new_ep.to_owned();
            ps.endpoint_since_unix = at_unix;
        }
    } else {
        ps.swaps_fail += 1;
    }
    if let Some(last) = ps.samples.last_mut() {
        last.swapped = true;
    } else {
        ps.samples.push(CheckSample {
            at_unix,
            ok,
            latency_ms: 0,
            colo: String::new(),
            loc: String::new(),
            swapped: true,
            reason: String::new(),
        });
    }
}

fn resolve_profile_id(op: &PendingTunnelOp, cfg: &FreeVpnConfig) -> Option<String> {
    if !op.profile_id.is_empty() {
        return Some(op.profile_id.clone());
    }
    cfg.profiles
        .iter()
        .find(|p| p.target_mode == op.target_mode && p.target_id == op.target_id)
        .map(|p| p.id.clone())
}

pub(crate) fn is_profile_active(cfg: &FreeVpnConfig, p: &Profile) -> bool {
    p.enabled
        && !p.target_id.is_empty()
        && (cfg.profile_mode != ProfileMode::Single || p.id == cfg.active_profile_id)
}

pub(crate) fn active_profiles_for_tunnel(cfg: &FreeVpnConfig, tunnel_id: &str) -> Vec<Profile> {
    cfg.profiles
        .iter()
        .filter(|p| p.target_id == tunnel_id && is_profile_active(cfg, p))
        .cloned()
        .collect()
}

/// Подбирает готовую учётную запись для скана автопилота без создания новой регистрации (B18, B51).
fn pick_swap_account(
    data: &ModuleData,
    tunnels: &dyn TunnelDirectory,
    target: &TunnelRef,
) -> Result<WarpAccount, FreeVpnError> {
    let mut keys = tunnels.list_keys()?;
    // Сам заменяемый туннель неисправен: его собственный ключ допустим для скана,
    // но ключ любого другого (соседнего или защищённого) туннеля — конфликт.
    keys.retain(|k| !(k.mode == target.mode && k.id == target.id));

    // Сначала ищем индивидуальный аккаунт самого туннеля.
    if let Some(own_ta) = data
        .tunnel_accounts
        .iter()
        .find(|ta| ta.tunnel_mode == target.mode && ta.tunnel_id == target.id)
    {
        let owners = key_owners_in_list(&keys, &data.tunnel_accounts, &own_ta.account.public_key);
        if owners.is_empty() {
            return Ok(own_ta.account.clone());
        }
    }

    // Иначе проверяем основной слот.
    let primary = data
        .account
        .as_ref()
        .ok_or_else(|| FreeVpnError::NoAccount("учётная запись WARP не зарегистрирована".to_owned()))?;

    let owners = key_owners_in_list(&keys, &data.tunnel_accounts, &primary.public_key);
    if let Some(owner) = owners.first() {
        return Err(FreeVpnError::KeyInUse(format!(
            "ключ аккаунта WARP занят туннелем {:?} — автоподмена пропущена",
            owner.name
        )));
    }
    Ok(primary.clone())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LastEventKind {
    Failed,
    Recovered,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LastEventKey {
    kind: LastEventKind,
    at_unix: i64,
    reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DownSinceUpdate {
    Keep,
    SetIfAbsent(i64),
    Clear,
}

#[derive(Debug, Clone)]
struct ProfileTransition {
    profile_id: String,
    provider: ProviderKind,
    target_mode: TargetMode,
    target_id: String,
    next_watch: WatchStatus,
    next_stats: Option<ProfileStats>,
    next_down_since: DownSinceUpdate,
    next_last_event: Option<LastEventKey>,
    swap_event: Option<SwapEvent>,
    persist_stats: bool,
    profile_rename: Option<(String, String)>,
    pending_op: Option<PendingAutopilotOp>,
    clear_pending_matching: Option<PendingTunnelOp>,
    target_peer_public_key: String,
}

#[derive(Debug)]
struct ReadyStep {
    reaction: AutopilotReaction,
    transition: Option<ProfileTransition>,
}

#[derive(Debug)]
enum PreparedStep {
    Ready(Box<ReadyStep>),
    PlannedSwap(Box<PlannedAutopilotSwap>),
}

#[derive(Debug)]
struct PlannedAutopilotSwap {
    profile: Profile,
    initial_tun: TunnelRef,
    prev_watch: WatchStatus,
    reason: String,
    at_unix: i64,
    chosen: Hit,
    swap_opts: SwapOptions,
    pending: PendingTunnelOp,
    check_stats: ProfileStats,
    event_key: LastEventKey,
    auto_rename: bool,
    proton_server_name: String,
}

enum SwapTransitionResult {
    Applied {
        profile_rename: Option<(String, String)>,
        peer_public_key: String,
    },
    AmbiguousErr {
        pending: Box<PendingTunnelOp>,
        message: String,
    },
    DefiniteErr(String),
}

#[derive(Clone, Copy)]
struct WanContext<'a> {
    up: bool,
    default_iface: &'a str,
}

#[derive(Clone, Copy)]
struct FailureContext<'a> {
    reason: &'a str,
    at_unix: i64,
    default_wan_iface: &'a str,
    wan_up: bool,
    already_acted_target: bool,
}

struct SwapAttempt {
    tun: TunnelRef,
    check_stats: ProfileStats,
    event_key: LastEventKey,
}

struct SwapTransitionInput<'a> {
    profile: &'a Profile,
    tun: &'a TunnelRef,
    prev_watch: WatchStatus,
    reason: &'a str,
    at_unix: i64,
    chosen: Option<&'a Hit>,
    next_stats: ProfileStats,
    event_key: LastEventKey,
    clear_pending_matching: Option<PendingTunnelOp>,
}

#[derive(Clone, Copy)]
struct CheckInput<'a> {
    at_unix: i64,
    endpoint: &'a str,
    ok: bool,
    latency_ms: u32,
    downtime_secs: u64,
    reason: &'a str,
}

fn proton_server_as_hit(srv: &ProtonServer) -> Hit {
    Hit {
        awg: None,
        endpoint: srv.endpoint.clone(),
        handshake_ms: 0,
        ping_ms: srv.ping_ms,
        colo: String::new(),
        loc: srv.country.clone(),
        warp: String::new(),
        tg_ok: false,
    }
}
