//! Исполняемая оркестрация событий ядра и общего `PingCheck` поверх [`AutopilotEngine`],
//! [`ModuleStore`] и [`TunnelDirectory`] (B37–B42, B46–B52, B60, B62, B66).
//!
//! Архитектурные ограничения 3.0 (`AGENTS.md`, `MODULES.md`, решения автора):
//! - никаких таймеров, фонового опроса, экспоненциальных пауз (backoff), локальных повторов
//!   и TTL-кэшей — каждое решение опирается на свежее чтение состояния у ядра;
//! - используется исключительно общий `PingCheck` ядра через семантические интерфейсы
//!   без выдумывания транспортной wire-схемы `PingCheck`, частного сокета или адаптера маркеров;
//! - ядро владеет общей логикой туннелей, выделением адресов/индексов и реестром интерфейсов;
//!   модуль сообщает ядру только собственные туннели (`owned`) и актуальные подписки `PingCheck`;
//! - на один подлинный отказ `PingCheck` выполняется ровно одна попытка замены без повторов;
//! - чужие (`!owned`), защищённые (`protected`) и выключенные (`!running`) туннели не
//!   затрагиваются; все операции `PUT` (`swap_endpoint`, `rename_tunnel`) проходят через
//!   [`OwnedPutGuard`], а удаление или включение туннелей невозможно на уровне типа;
//! - краш-безопасный порядок: маркер `PendingTunnelOp` пишется в хранилище ДО обращения к
//!   `swap_endpoint`, а сбой сохранения, таймаут ядра, перезапуск и устаревшие привязки
//!   восстанавливаются перечитыванием состояния без слепой повторной записи.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use crate::autopilot::{
    AutopilotEngine, AutopilotReaction, AutopilotRecoveryEntry, PingCheckEvent, TunnelCheckPayload,
    WarpSwapScanner, WatchStatus, active_profiles_for_tunnel, is_profile_active,
};
use crate::error::FreeVpnError;
use crate::proton::{
    ProtonApplyRequest, ProtonAutopilotAttach, ProtonService, attach_proton_autopilot_profile,
};
use crate::store::{ModuleData, ModuleStore, PendingTunnelOp};
use crate::warp::{
    ApplyRequest, ApplyResult, ExecutedTunnelSwap, FreeVpnConfig, ObfuscationSource,
    PendingOpOutcome, Profile, ProfileStats, Protocol, SwapEvent, SwapExecError, SwapOptions,
    TargetMode, TunnelDirectory, TunnelKeyRef, TunnelRef, WarpService,
};

/// Семантический снимок состояния WAN ядра (читается свежо в момент решения, без TTL-кэша, B51).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WanStatus {
    pub up: bool,
    pub default_iface: String,
}

/// Семантическое событие шины ядра (`MODULES.md` §2) и общего `PingCheck`.
///
/// Намеренно не реализует `Serialize`/`Deserialize`, чтобы не выдумывать транспортную
/// wire-схему `core.sock` / `PingCheck` до её стабилизации в `awgm-proto`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreEvent {
    /// `connected` (`MODULES.md` §2): старт или переподключение потока событий —
    /// всё могло измениться; свежее чтение, восстановление `pending_ops`, очистка
    /// устаревших привязок и пересогласование подписок `PingCheck` без синтеза провалов.
    Connected { at_unix: i64 },
    /// `tunnel.changed` (`MODULES.md` §2): инвалидация туннеля без данных в событии —
    /// обрабатывается свежим чтением у ядра (`TunnelDirectory::get_tunnel`).
    TunnelChanged { tunnel_id: String, at_unix: i64 },
    /// `tunnel.deleted` (`MODULES.md` §2): туннель удалён пользователем — очистка `owned`,
    /// `tunnel_accounts`, `pending_ops`, обновление статуса наблюдения и подписок `PingCheck`.
    TunnelDeleted { tunnel_id: String, at_unix: i64 },
    /// Событие `tunnel.check` (`PingCheck`) ядра (отказ, восстановление или переподключение потока).
    PingCheck(PingCheckEvent),
}

impl CoreEvent {
    /// Строит событие оркестратора из принятого `tunnel.check` (`MODULES.md` §9).
    pub fn from_tunnel_check(payload: &TunnelCheckPayload, at_unix: i64) -> Self {
        Self::PingCheck(PingCheckEvent::from_tunnel_check(payload, at_unix))
    }
}

/// Семантическое исходящее событие модуля в шину ядра (`BEHAVIOR.md`, `MODULES.md` §2).
///
/// Не содержит секретных полей (`B66`). Крупные нагрузки упакованы в `Box`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleEvent {
    /// Инвалидация ресурса `freevpn.state` после успешной мутации или внешнего изменения.
    StateInvalidated { reason: &'static str },
    /// Обновление наблюдаемого состояния профиля `freevpn.watch`.
    WatchUpdated(Box<WatchStatus>),
    /// Событие выполненной или отклонённой смены сервера в потоке `freevpn.swap`.
    SwapRecorded(Box<SwapEvent>),
}

/// Семантический контракт взаимодействия оркестратора с ядром (`MODULES.md` §1–§2).
///
/// Ядро владеет общей логикой `PingCheck`, выделением адресов/индексов и реестром
/// интерфейсов; модуль не держит собственных сокетов, таймеров и адаптеров маркеров.
pub trait CoreRuntime {
    /// Свежее чтение состояния WAN в момент принятия решения (без кэширования по времени).
    fn wan_status(&self) -> Result<WanStatus, FreeVpnError>;

    /// Передаёт ядру актуальный набор `tunnel_id` для подписки на общий `PingCheck`
    /// (строго собственные, незащищённые, активные и запущенные туннели модуля).
    fn sync_pingcheck_subscriptions(
        &mut self,
        tunnel_ids: &BTreeSet<String>,
    ) -> Result<(), FreeVpnError>;

    /// Сообщает ядру актуальный набор собственных туннелей модуля (`owned`).
    fn report_owned_tunnels(
        &mut self,
        owned_tunnel_ids: &BTreeSet<String>,
    ) -> Result<(), FreeVpnError>;

    /// Публикует семантическое событие модуля (`freevpn.state`, `freevpn.watch`, `freevpn.swap`).
    fn publish_event(&mut self, event: ModuleEvent) -> Result<(), FreeVpnError>;
}

/// Контекст сохранения конфигурации через оркестратор.
#[derive(Debug, Clone)]
pub struct ApplyConfigRequest {
    pub config: FreeVpnConfig,
    pub salt: u64,
    pub now_unix: i64,
}

/// Контекст ручной смены эндпоинта WARP через оркестратор.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManualSwapContext {
    pub salt: u64,
    pub now_unix: i64,
}

/// Наблюдаемый итог исполнения одного события оркестратором (без секретов, B66).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrchestrationReport {
    /// Реакции автопилота на событие `PingCheck`.
    pub reactions: Vec<AutopilotReaction>,
    /// Результаты сверки и восстановления незавершённых `pending_ops`.
    pub recovered: Vec<AutopilotRecoveryEntry>,
    /// Новый набор подписок общего `PingCheck`, переданный ядру (если синхронизировался).
    pub subscriptions_synced: Option<BTreeSet<String>>,
    /// События, фактически опубликованные в шину ядра.
    pub published: Vec<ModuleEvent>,
    /// Число очищенных устаревших записей `tunnel_accounts` (без раскрытия секретов).
    pub pruned_tunnel_accounts: usize,
    /// Остались ли неразрешённые `pending_ops` (`StillUnreachable`).
    pub has_unresolved_pending: bool,
}

/// Охранная обёртка [`TunnelDirectory`] на границе операций `PUT` (`swap_endpoint`, `rename_tunnel`).
///
/// Не кэширует результаты прошлых чтений `get_tunnel` и гарантирует на уровне исполнения:
/// - отклоняются неканонические идентификаторы (пустые, с пробелами по краям или управляющими символами);
/// - изменять можно только туннель из списка `owned` модуля `freevpn` (точное совпадение);
/// - непосредственно перед КАЖДОЙ мутацией (`swap_endpoint` и `rename_tunnel`) выполняется
///   свежее чтение `get_tunnel` с проверкой точного совпадения `(mode, id)`, `!protected`
///   и (при `require_running = true`) `running == true`;
/// - при ошибке чтения, смене защиты/состояния или несовпадении `(mode, id)` в ответе ядра
///   запись во внутренний каталог не выполняется;
/// - создание туннеля в этой обёртке запрещено, а удаление и включение отсутствуют в контракте.
pub struct OwnedPutGuard<'a> {
    inner: &'a mut dyn TunnelDirectory,
    owned: &'a [String],
    require_running: bool,
}

impl<'a> OwnedPutGuard<'a> {
    /// Создаёт охранную обёртку для операций обновления (`PUT`) собственных туннелей модуля.
    pub fn new(
        inner: &'a mut dyn TunnelDirectory,
        owned: &'a [String],
        require_running: bool,
    ) -> Self {
        Self {
            inner,
            owned,
            require_running,
        }
    }

    fn verify_fresh_for_put(&self, mode: TargetMode, id: &str) -> Result<(), FreeVpnError> {
        ensure_canonical_tunnel_id(id)?;
        if !self.owned.iter().any(|o| o == id) {
            return Err(FreeVpnError::NotOwned(format!(
                "туннель {id:?} не принадлежит модулю freevpn"
            )));
        }
        // Свежее чтение непосредственно перед каждой мутацией: исключает устаревшую
        // верификацию после ошибки, смены защиты/состояния или несовпадения (mode, id).
        let tun = self.get_tunnel(mode, id)?;
        if tun.protected {
            return Err(FreeVpnError::NotOwned(format!(
                "туннель {id:?} защищён от изменений"
            )));
        }
        if self.require_running && !tun.running {
            return Err(FreeVpnError::Conflict(format!(
                "выключенный туннель {id:?} не изменяется автопилотом"
            )));
        }
        Ok(())
    }
}

impl TunnelDirectory for OwnedPutGuard<'_> {
    fn list_tunnels(&self) -> Result<Vec<TunnelRef>, FreeVpnError> {
        self.inner.list_tunnels()
    }

    fn list_keys(&self) -> Result<Vec<TunnelKeyRef>, FreeVpnError> {
        self.inner.list_keys()
    }

    fn get_tunnel(&self, mode: TargetMode, id: &str) -> Result<TunnelRef, FreeVpnError> {
        ensure_canonical_tunnel_id(id)?;
        let tun = self.inner.get_tunnel(mode, id)?;
        if tun.id != id || tun.mode != mode {
            return Err(FreeVpnError::NotOwned(format!(
                "ответ ядра не соответствует целевому туннелю {}:{id}",
                mode.as_str()
            )));
        }
        Ok(tun)
    }

    fn used_ipv4(&self) -> Result<Vec<String>, FreeVpnError> {
        self.inner.used_ipv4()
    }

    fn obfuscation_sources(&self) -> Result<Vec<ObfuscationSource>, FreeVpnError> {
        self.inner.obfuscation_sources()
    }

    fn create_tunnel(
        &mut self,
        _mode: TargetMode,
        _name: &str,
        _conf: &str,
    ) -> Result<TunnelRef, FreeVpnError> {
        Err(FreeVpnError::Conflict(
            "создание туннеля запрещено в контуре обновления PUT".to_owned(),
        ))
    }

    fn swap_endpoint(
        &mut self,
        mode: TargetMode,
        id: &str,
        endpoint: &str,
        opts: &SwapOptions,
    ) -> Result<(), FreeVpnError> {
        self.verify_fresh_for_put(mode, id)?;
        self.inner.swap_endpoint(mode, id, endpoint, opts)
    }

    fn rename_tunnel(
        &mut self,
        mode: TargetMode,
        id: &str,
        new_name: &str,
    ) -> Result<(), FreeVpnError> {
        self.verify_fresh_for_put(mode, id)?;
        self.inner.rename_tunnel(mode, id, new_name)
    }
}

/// Исполняемый событийный оркестратор автопилота `freevpn`.
///
/// Связывает существующие [`AutopilotEngine`], [`ModuleStore`], [`TunnelDirectory`],
/// [`WarpSwapScanner`] и семантический [`CoreRuntime`] в единый краш-безопасный контур
/// обработки событий `connected`, `tunnel.changed`, `tunnel.deleted` и общего `PingCheck`.
#[derive(Debug, Default)]
pub struct AutopilotOrchestrator {
    engine: AutopilotEngine,
}

impl AutopilotOrchestrator {
    /// Восстанавливает оркестратор из загруженного [`ModuleData`] при старте модуля (B46, B62).
    pub fn from_data(data: &ModuleData) -> Self {
        Self {
            engine: AutopilotEngine::from_data(data),
        }
    }

    /// Доступ к внутреннему событийному движку автопилота (только чтение).
    pub fn engine(&self) -> &AutopilotEngine {
        &self.engine
    }

    /// Текущие эффективные подписки `tunnel_id` на общий `PingCheck` ядра.
    pub fn subscriptions(&self) -> &BTreeSet<String> {
        self.engine.subscriptions()
    }

    /// Публичные статусы наблюдения профилей (без секретов, B66).
    pub fn watch_statuses(&self) -> &BTreeMap<String, WatchStatus> {
        self.engine.watch_statuses()
    }

    /// Оперативная статистика профилей в памяти (включая живые выборки, B46).
    pub fn stats(&self) -> &BTreeMap<String, ProfileStats> {
        self.engine.stats()
    }

    /// Исполняет одно входящее семантическое событие шины ядра или общего `PingCheck`.
    pub fn handle_event<S: ModuleStore>(
        &mut self,
        event: &CoreEvent,
        store: &mut S,
        tunnels: &mut dyn TunnelDirectory,
        scanner: &mut dyn WarpSwapScanner,
        runtime: &mut dyn CoreRuntime,
    ) -> Result<OrchestrationReport, FreeVpnError> {
        match event {
            CoreEvent::Connected { at_unix } => {
                self.handle_connected(*at_unix, store, tunnels, runtime)
            }
            CoreEvent::TunnelChanged { tunnel_id, at_unix } => {
                self.handle_tunnel_changed(tunnel_id, *at_unix, store, tunnels, runtime)
            }
            CoreEvent::TunnelDeleted { tunnel_id, at_unix } => {
                self.handle_tunnel_deleted(tunnel_id, *at_unix, store, runtime)
            }
            CoreEvent::PingCheck(ping_ev) => {
                self.handle_pingcheck(ping_ev, store, tunnels, scanner, runtime)
            }
        }
    }

    /// Выполняет краш-безопасное восстановление всех незавершённых `pending_ops` через
    /// свежее чтение состояния туннелей у ядра без повторной отправки `PUT` (B41, B52, B62).
    pub fn recover_pending<S: ModuleStore>(
        &mut self,
        store: &mut S,
        tunnels: &dyn TunnelDirectory,
        runtime: &mut dyn CoreRuntime,
    ) -> Result<OrchestrationReport, FreeVpnError> {
        let mut report = OrchestrationReport::default();
        let before_watch = self.engine.watch_statuses().clone();
        let plan = self.engine.prepare_recovery(store.data(), tunnels);
        report.has_unresolved_pending = plan.has_unresolved();
        report.recovered = plan.entries.clone();

        let persisted = if plan.needs_persist() {
            store.update(|d| plan.apply_to_data(d))?;
            true
        } else {
            false
        };
        let owned_before_recovery = plan.entries.iter().any(|e| {
            matches!(
                e.outcome,
                PendingOpOutcome::AppliedOnRouter { .. }
                    | PendingOpOutcome::CreateRecoveredWithoutAccount { .. }
            )
        });
        self.engine.commit_recovery(plan);

        if persisted {
            if owned_before_recovery {
                let owned_set = owned_set_of(store.data());
                runtime.report_owned_tunnels(&owned_set)?;
            }
            publish_and_record(
                runtime,
                &mut report.published,
                ModuleEvent::StateInvalidated {
                    reason: "pending_recovered",
                },
            )?;
        }
        publish_changed_watches(
            &before_watch,
            self.engine.watch_statuses(),
            runtime,
            Some(&mut report.published),
        )?;
        Ok(report)
    }

    /// Применяет новую конфигурацию автопилота через [`WarpService::save_config`],
    /// пересогласует эффективные подписки `PingCheck` по свежему списку туннелей и
    /// публикует инвалидацию `freevpn.state` (B37, B38, B51).
    pub fn apply_config<S: ModuleStore>(
        &mut self,
        store: &mut S,
        tunnels: &dyn TunnelDirectory,
        runtime: &mut dyn CoreRuntime,
        req: ApplyConfigRequest,
    ) -> Result<FreeVpnConfig, FreeVpnError> {
        let saved = store.try_update(|d| {
            WarpService::save_config(d, Some(tunnels), req.config, req.salt)
        })?;
        let removed_stats = self.engine.reconcile_subscriptions(&saved, req.now_unix);
        if removed_stats {
            let stats_copy = self.engine.stats().clone();
            store.update(|d| d.save_stats(&stats_copy))?;
        }

        let live = tunnels.list_tunnels()?;
        let live_index = validate_and_index_live_tunnels(live)?;
        let before_watch = self.engine.watch_statuses().clone();
        let next_subs =
            self.observe_all_active_profiles(store.data(), &live_index.by_key, req.now_unix);
        self.engine.set_effective_subscriptions(next_subs.clone());
        runtime.sync_pingcheck_subscriptions(&next_subs)?;

        runtime.publish_event(ModuleEvent::StateInvalidated {
            reason: "config_saved",
        })?;
        publish_changed_watches(&before_watch, self.engine.watch_statuses(), runtime, None)?;
        Ok(saved)
    }

    /// Выполняет ручную смену эндпоинта WARP (`POST /api/m/freevpn/apply`, `action="swap"`)
    /// в краш-безопасном порядке с проверкой владения на границе `PUT` (B41, B42, B52).
    pub fn execute_manual_warp_swap<S: ModuleStore>(
        &mut self,
        store: &mut S,
        tunnels: &mut dyn TunnelDirectory,
        runtime: &mut dyn CoreRuntime,
        req: &ApplyRequest,
        ctx: ManualSwapContext,
    ) -> Result<ApplyResult, FreeVpnError> {
        let prepared =
            WarpService::prepare_swap(store.data(), tunnels, req, ctx.salt, ctx.now_unix)?;
        store.try_update(|d| prepared.record_pending(d))?;

        let exec_res = {
            let data_ref = store.data();
            let auto_rename = data_ref.config.auto_rename;
            let mut guard = OwnedPutGuard::new(tunnels, &data_ref.owned, false);
            prepared.execute(data_ref, &mut guard, auto_rename)
        };

        self.finish_manual_swap(
            store,
            runtime,
            prepared.pending_op().clone(),
            |d| {
                prepared.abort_pending(d);
            },
            exec_res,
            ctx.now_unix,
        )
    }

    /// Выполняет ручную смену сервера ProtonVPN (`POST /api/m/freevpn/apply`, `action="swap"`)
    /// в краш-безопасном порядке с проверкой владения на границе `PUT` (B40, B41, B42, B60).
    ///
    /// При `req.enable_autopilot == true` после успешной фиксации смены сервера привязывает
    /// профиль автопилота ProtonVPN через `WarpService::save_config` (с проверкой владения,
    /// защиты и типа туннеля) и синхронизирует эффективные подписки `PingCheck` без скрытого
    /// включения остановленного туннеля. Ошибка привязки автопилота не отменяет уже
    /// выполненную смену сервера (B40, `profile_id` остаётся пустым).
    pub fn execute_manual_proton_swap<S: ModuleStore>(
        &mut self,
        store: &mut S,
        tunnels: &mut dyn TunnelDirectory,
        runtime: &mut dyn CoreRuntime,
        req: &ProtonApplyRequest,
        now_unix: i64,
    ) -> Result<ApplyResult, FreeVpnError> {
        let prepared = ProtonService::prepare_swap(store.data(), tunnels, req, now_unix)?;
        store.try_update(|d| prepared.record_pending(d))?;

        let exec_res = {
            let data_ref = store.data();
            let mut guard = OwnedPutGuard::new(tunnels, &data_ref.owned, false);
            prepared.execute(data_ref, &mut guard)
        };

        let mut result = self.finish_manual_swap(
            store,
            runtime,
            prepared.pending_op().clone(),
            |d| {
                prepared.abort_pending(d);
            },
            exec_res,
            now_unix,
        )?;

        if req.enable_autopilot {
            let protocol = if !req.protocol.trim().is_empty() {
                Protocol::parse(&req.protocol).unwrap_or(Protocol::Awg)
            } else {
                req.filters
                    .as_ref()
                    .map_or(Protocol::Awg, |f| f.protocol)
            };
            let salt = now_unix as u64;
            let attached = store.try_update(|d| {
                attach_proton_autopilot_profile(
                    d,
                    Some(&*tunnels),
                    ProtonAutopilotAttach {
                        mode: req.mode,
                        tunnel_id: &result.tunnel_id,
                        tunnel_name: &result.name,
                        protocol,
                        req_filters: req.filters.as_ref(),
                        salt,
                    },
                )
            });

            if let Ok(pid) = attached {
                result.profile_id = pid;
                let prev_subs = self.engine.subscriptions().clone();
                let before_watch = self.engine.watch_statuses().clone();
                let saved_cfg = store.data().config.clone();
                let removed_stats = self.engine.reconcile_subscriptions(&saved_cfg, now_unix);
                if removed_stats {
                    let stats_copy = self.engine.stats().clone();
                    let _ = store.update(|d| d.save_stats(&stats_copy));
                }

                let next_subs = match tunnels
                    .list_tunnels()
                    .and_then(validate_and_index_live_tunnels)
                {
                    Ok(live_index) => self.observe_all_active_profiles(
                        store.data(),
                        &live_index.by_key,
                        now_unix,
                    ),
                    Err(_) => {
                        let observed = tunnels.get_tunnel(req.mode, &result.tunnel_id).ok();
                        let mut subs: BTreeSet<String> = prev_subs
                            .iter()
                            .filter(|tid| {
                                store.data().is_owned(tid)
                                    && !active_profiles_for_tunnel(&store.data().config, tid)
                                        .is_empty()
                            })
                            .cloned()
                            .collect();
                        for p in active_profiles_for_tunnel(&store.data().config, &result.tunnel_id)
                        {
                            let (eligible, _) = self.engine.note_tunnel_observed(
                                &p,
                                store.data(),
                                observed.as_ref(),
                                now_unix,
                            );
                            if eligible {
                                subs.insert(result.tunnel_id.clone());
                            } else {
                                subs.remove(&result.tunnel_id);
                            }
                        }
                        subs
                    }
                };

                self.engine.set_effective_subscriptions(next_subs.clone());
                if next_subs != prev_subs {
                    runtime.sync_pingcheck_subscriptions(&next_subs)?;
                }
                runtime.publish_event(ModuleEvent::StateInvalidated {
                    reason: "config_saved",
                })?;
                publish_changed_watches(
                    &before_watch,
                    self.engine.watch_statuses(),
                    runtime,
                    None,
                )?;
            }
        }

        Ok(result)
    }

    fn finish_manual_swap<S, F>(
        &mut self,
        store: &mut S,
        runtime: &mut dyn CoreRuntime,
        phase1_pending: PendingTunnelOp,
        abort_fn: F,
        exec_res: Result<ExecutedTunnelSwap, SwapExecError>,
        now_unix: i64,
    ) -> Result<ApplyResult, FreeVpnError>
    where
        S: ModuleStore,
        F: FnOnce(&mut ModuleData),
    {
        match exec_res {
            Err(SwapExecError::Definite(err)) => {
                if let Err(abort_err) = store.update(abort_fn) {
                    let watches = self.engine.note_manual_pending_recovery(
                        store.data(),
                        phase1_pending,
                        format!(
                            "отклонённая ручная смена не смогла снять маркер pending: {abort_err}"
                        ),
                    );
                    for ws in watches {
                        let _ = runtime.publish_event(ModuleEvent::WatchUpdated(Box::new(ws)));
                    }
                }
                Err(err)
            }
            Err(SwapExecError::Ambiguous { pending, error }) => {
                let watches = self.engine.note_manual_pending_recovery(
                    store.data(),
                    *pending,
                    format!("ручная смена не подтверждена (ожидается сверка): {error}"),
                );
                for ws in watches {
                    let _ = runtime.publish_event(ModuleEvent::WatchUpdated(Box::new(ws)));
                }
                Err(error)
            }
            Ok(executed) => {
                let manual_commit = self.engine.prepare_manual_swap(
                    store.data(),
                    executed.pending.target_mode,
                    &executed.pending.target_id,
                    &executed.result.endpoint,
                    now_unix,
                );
                let persist_res = store.update(|d| {
                    executed.commit_to_data(d);
                    manual_commit.apply_to_data(d);
                });
                match persist_res {
                    Ok(()) => {
                        let before_watch = self.engine.watch_statuses().clone();
                        self.engine.commit_manual_swap(manual_commit);
                        runtime.publish_event(ModuleEvent::StateInvalidated {
                            reason: "manual_swap",
                        })?;
                        publish_changed_watches(
                            &before_watch,
                            self.engine.watch_statuses(),
                            runtime,
                            None,
                        )?;
                        Ok(executed.result)
                    }
                    Err(persist_err) => {
                        let watches = self.engine.note_manual_pending_recovery(
                            store.data(),
                            executed.pending,
                            format!(
                                "туннель обновлён вручную, но запись данных не удалась: {persist_err}"
                            ),
                        );
                        for ws in watches {
                            let _ = runtime.publish_event(ModuleEvent::WatchUpdated(Box::new(ws)));
                        }
                        Err(persist_err)
                    }
                }
            }
        }
    }

    fn handle_connected<S: ModuleStore>(
        &mut self,
        at_unix: i64,
        store: &mut S,
        tunnels: &dyn TunnelDirectory,
        runtime: &mut dyn CoreRuntime,
    ) -> Result<OrchestrationReport, FreeVpnError> {
        // 1. Свежее чтение списка живых туннелей у ядра с проверкой целостности
        // идентификаторов до любой сверки или очистки (fail-closed при ошибке/дублях).
        let live = tunnels.list_tunnels()?;
        let live_index = validate_and_index_live_tunnels(live)?;

        let mut report = OrchestrationReport::default();
        let before_watch = self.engine.watch_statuses().clone();

        // 2. Сверка и восстановление всех незавершённых pending_ops перечитыванием (без повторных PUT).
        let rec_plan = self.engine.prepare_recovery(store.data(), tunnels);
        report.has_unresolved_pending = rec_plan.has_unresolved();
        report.recovered = rec_plan.entries.clone();

        // Неразрешённые из-за недоступности ядра pending_ops защищены от очистки (fail-closed).
        let mut keep_ids = live_index.alive_ids;
        for entry in &rec_plan.entries {
            if entry.outcome == PendingOpOutcome::StillUnreachable {
                keep_ids.insert(entry.op.target_id.clone());
            }
        }

        let has_stale = has_stale_bindings(store.data(), &keep_ids);
        let pruned_count = if rec_plan.needs_persist() || has_stale {
            store.update(|d| {
                rec_plan.apply_to_data(d);
                d.reconcile_owned(&keep_ids).len()
            })?
        } else {
            0
        };
        self.engine.commit_recovery(rec_plan);
        self.engine.prune_stale_pending(&keep_ids);
        report.pruned_tunnel_accounts = pruned_count;

        // 3. Пересогласование профилей и свежее наблюдение по каждому активному профилю.
        let removed_stats = self
            .engine
            .reconcile_subscriptions(&store.data().config, at_unix);
        if removed_stats {
            let stats_copy = self.engine.stats().clone();
            store.update(|d| d.save_stats(&stats_copy))?;
        }
        let next_subs =
            self.observe_all_active_profiles(store.data(), &live_index.by_key, at_unix);
        self.engine.set_effective_subscriptions(next_subs.clone());

        // 4. Сообщаем ядру собственные туннели и актуальные подписки общего PingCheck.
        let owned_set = owned_set_of(store.data());
        runtime.report_owned_tunnels(&owned_set)?;
        runtime.sync_pingcheck_subscriptions(&next_subs)?;
        report.subscriptions_synced = Some(next_subs);

        // 5. Публикация начального/актуального снимка состояния и обновлённых статусов наблюдения.
        publish_and_record(
            runtime,
            &mut report.published,
            ModuleEvent::StateInvalidated {
                reason: "connected",
            },
        )?;
        publish_changed_watches(
            &before_watch,
            self.engine.watch_statuses(),
            runtime,
            Some(&mut report.published),
        )?;
        Ok(report)
    }

    fn handle_tunnel_changed<S: ModuleStore>(
        &mut self,
        tunnel_id: &str,
        at_unix: i64,
        store: &mut S,
        tunnels: &dyn TunnelDirectory,
        runtime: &mut dyn CoreRuntime,
    ) -> Result<OrchestrationReport, FreeVpnError> {
        let id = tunnel_id.trim();
        if id.is_empty() {
            return Ok(OrchestrationReport::default());
        }

        let active_profiles = active_profiles_for_tunnel(&store.data().config, id);
        let has_pending =
            store.data().has_pending_op_by_id(id) || self.engine.has_pending_by_id(id);
        let is_subscribed = self.engine.subscriptions().contains(id);

        if active_profiles.is_empty() && !has_pending && !is_subscribed {
            return Ok(OrchestrationReport::default());
        }

        let mut report = OrchestrationReport::default();
        let before_watch = self.engine.watch_statuses().clone();
        let mut store_persisted = false;

        // 1. Если по этому туннелю была незавершённая pending-операция — сверяем её перечитыванием.
        if has_pending {
            let rec_plan = self
                .engine
                .prepare_recovery_for_tunnel(id, store.data(), tunnels);
            report.has_unresolved_pending = rec_plan.has_unresolved();
            report.recovered = rec_plan.entries.clone();
            let owned_changed = rec_plan.entries.iter().any(|e| {
                matches!(
                    e.outcome,
                    PendingOpOutcome::AppliedOnRouter { .. }
                        | PendingOpOutcome::CreateRecoveredWithoutAccount { .. }
                )
            });
            if rec_plan.needs_persist() {
                store.update(|d| rec_plan.apply_to_data(d))?;
                store_persisted = true;
            }
            self.engine.commit_recovery(rec_plan);
            if store_persisted && owned_changed {
                let owned_set = owned_set_of(store.data());
                runtime.report_owned_tunnels(&owned_set)?;
            }
        }

        // 2. Свежее чтение туннеля для каждого активного профиля (без кэширования и без PUT).
        let mut eligible_for_id = false;
        let mut fetched: BTreeMap<TargetMode, Option<TunnelRef>> = BTreeMap::new();
        for p in &active_profiles {
            let observed = match fetched.entry(p.target_mode) {
                Entry::Occupied(entry) => entry.into_mut().as_ref(),
                Entry::Vacant(entry) => {
                    let value = match tunnels.get_tunnel(p.target_mode, id) {
                        Ok(tun) => Some(tun),
                        Err(err @ FreeVpnError::TunnelsUnavailable(_)) => return Err(err),
                        Err(_) => None,
                    };
                    entry.insert(value).as_ref()
                }
            };
            let (eligible, _) = self
                .engine
                .note_tunnel_observed(p, store.data(), observed, at_unix);
            if eligible {
                eligible_for_id = true;
            }
        }

        // 3. Обновляем эффективные подписки PingCheck, если участие туннеля изменилось.
        let mut next_subs = self.engine.subscriptions().clone();
        if eligible_for_id {
            next_subs.insert(id.to_owned());
        } else {
            next_subs.remove(id);
        }
        if next_subs != *self.engine.subscriptions() {
            runtime.sync_pingcheck_subscriptions(&next_subs)?;
            self.engine.set_effective_subscriptions(next_subs.clone());
            report.subscriptions_synced = Some(next_subs);
        }

        // 4. Публикация событий.
        if store_persisted {
            publish_and_record(
                runtime,
                &mut report.published,
                ModuleEvent::StateInvalidated {
                    reason: "tunnel_changed",
                },
            )?;
        }
        publish_changed_watches(
            &before_watch,
            self.engine.watch_statuses(),
            runtime,
            Some(&mut report.published),
        )?;
        Ok(report)
    }

    fn handle_tunnel_deleted<S: ModuleStore>(
        &mut self,
        tunnel_id: &str,
        at_unix: i64,
        store: &mut S,
        runtime: &mut dyn CoreRuntime,
    ) -> Result<OrchestrationReport, FreeVpnError> {
        let id = tunnel_id.trim();
        if id.is_empty() {
            return Ok(OrchestrationReport::default());
        }

        let data = store.data();
        let tracked_in_data = data.is_owned(id)
            || data.has_pending_op_by_id(id)
            || data.tunnel_accounts.iter().any(|ta| ta.tunnel_id == id);
        let tracked_in_profiles = data.config.profiles.iter().any(|p| p.target_id == id);
        let tracked_in_mem =
            self.engine.subscriptions().contains(id) || self.engine.has_pending_by_id(id);

        if !tracked_in_data && !tracked_in_profiles && !tracked_in_mem {
            return Ok(OrchestrationReport::default());
        }

        let mut report = OrchestrationReport::default();
        let owned_before = data.is_owned(id);
        let was_subscribed = self.engine.subscriptions().contains(id);

        let (data_changed, pruned_count) = if tracked_in_data {
            store.update(|d| {
                let (changed, removed) = d.remove_deleted_tunnel(id);
                (changed, removed.len())
            })?
        } else {
            (false, 0)
        };
        report.pruned_tunnel_accounts = pruned_count;

        let updated_watches = self.engine.note_tunnel_deleted(store.data(), id, at_unix);

        if owned_before {
            let owned_set = owned_set_of(store.data());
            runtime.report_owned_tunnels(&owned_set)?;
        }
        if was_subscribed {
            let next_subs = self.engine.subscriptions().clone();
            runtime.sync_pingcheck_subscriptions(&next_subs)?;
            report.subscriptions_synced = Some(next_subs);
        }

        if data_changed {
            publish_and_record(
                runtime,
                &mut report.published,
                ModuleEvent::StateInvalidated {
                    reason: "tunnel_deleted",
                },
            )?;
        }
        for ws in updated_watches {
            publish_and_record(
                runtime,
                &mut report.published,
                ModuleEvent::WatchUpdated(Box::new(ws)),
            )?;
        }
        Ok(report)
    }

    fn handle_pingcheck<S: ModuleStore>(
        &mut self,
        event: &PingCheckEvent,
        store: &mut S,
        tunnels: &mut dyn TunnelDirectory,
        scanner: &mut dyn WarpSwapScanner,
        runtime: &mut dyn CoreRuntime,
    ) -> Result<OrchestrationReport, FreeVpnError> {
        let mut report = OrchestrationReport::default();

        match event {
            PingCheckEvent::StreamReconnected => {
                let prepared =
                    self.engine
                        .prepare_event(event, true, "", store.data(), tunnels, scanner);
                let mut guard = OwnedPutGuard::new(tunnels, &store.data().owned, true);
                let outcome = prepared.execute(store.data(), &mut guard)?;
                self.engine.commit_memory(outcome.commit);
                // Фильтруем подписки строго по owned (без синтеза провалов; незавершённый pending сохраняется).
                let owned_subs: BTreeSet<String> = self
                    .engine
                    .subscriptions()
                    .iter()
                    .filter(|tid| store.data().is_owned(tid))
                    .cloned()
                    .collect();
                self.engine.set_effective_subscriptions(owned_subs.clone());
                runtime.sync_pingcheck_subscriptions(&owned_subs)?;
                report.subscriptions_synced = Some(owned_subs);
                Ok(report)
            }
            PingCheckEvent::Recovered { tunnel_id, .. } => {
                if active_profiles_for_tunnel(&store.data().config, tunnel_id).is_empty() {
                    return Ok(report);
                }
                let before_watch = self.engine.watch_statuses().clone();
                let prepared =
                    self.engine
                        .prepare_event(event, true, "", store.data(), tunnels, scanner);
                let mut guard = OwnedPutGuard::new(tunnels, &store.data().owned, true);
                let outcome = prepared.execute(store.data(), &mut guard)?;
                self.engine.commit_memory(outcome.commit);
                report.reactions = outcome.reactions;
                publish_changed_watches(
                    &before_watch,
                    self.engine.watch_statuses(),
                    runtime,
                    Some(&mut report.published),
                )?;
                Ok(report)
            }
            PingCheckEvent::Failed { tunnel_id, .. } => {
                if active_profiles_for_tunnel(&store.data().config, tunnel_id).is_empty() {
                    return Ok(report);
                }

                // Свежее чтение WAN (fail-closed при недоступности ядра).
                let wan = runtime.wan_status()?;

                // Фаза 1: подготовка (только чтение ядра и разовый скан / выбор следующего сервера).
                let prepared = self.engine.prepare_event(
                    event,
                    wan.up,
                    &wan.default_iface,
                    store.data(),
                    tunnels,
                    scanner,
                );

                // Фаза 1.5: краш-безопасная фиксация маркера PendingTunnelOp на диск ДО любого PUT.
                let recorded_ops: Vec<PendingTunnelOp> = prepared
                    .pending_ops()
                    .into_iter()
                    .cloned()
                    .collect();
                if prepared.has_pending_writes() {
                    store.try_update(|d| prepared.record_pending(d))?;
                }

                // Фаза 2: исполнение PUT под охранной обёрткой владения (require_running = true).
                let outcome = {
                    let data_ref = store.data();
                    let mut guard = OwnedPutGuard::new(tunnels, &data_ref.owned, true);
                    match prepared.execute(data_ref, &mut guard) {
                        Ok(out) => out,
                        Err(exec_err) => {
                            // Если маркер Phase 1 уже записан на диск, удерживаем его в памяти
                            // как PendingRecovery, чтобы он остался восстановимым при следующем событии.
                            for op in recorded_ops {
                                if data_ref.has_pending_op(op.target_mode, &op.target_id) {
                                    let watches = self.engine.note_manual_pending_recovery(
                                        data_ref,
                                        op,
                                        format!(
                                            "записанная операция ожидает восстановления после сбоя: {exec_err}"
                                        ),
                                    );
                                    for ws in watches {
                                        let _ = runtime.publish_event(ModuleEvent::WatchUpdated(
                                            Box::new(ws),
                                        ));
                                    }
                                }
                            }
                            return Err(exec_err);
                        }
                    }
                };

                // Фаза 3: финальное сохранение или безопасный откат в PendingRecovery.
                if outcome.needs_persist() {
                    match store.update(|d| outcome.commit.apply_to_data(d)) {
                        Ok(()) => {
                            self.engine.commit_persisted(outcome.commit);
                            report.has_unresolved_pending = !self.engine.pending_ops().is_empty();
                            publish_and_record(
                                runtime,
                                &mut report.published,
                                ModuleEvent::StateInvalidated {
                                    reason: "autopilot_swap",
                                },
                            )?;
                            for r in &outcome.reactions {
                                publish_and_record(
                                    runtime,
                                    &mut report.published,
                                    ModuleEvent::WatchUpdated(Box::new(r.watch_status.clone())),
                                )?;
                                if let Some(ev) = &r.swap_event {
                                    publish_and_record(
                                        runtime,
                                        &mut report.published,
                                        ModuleEvent::SwapRecorded(Box::new(ev.clone())),
                                    )?;
                                }
                            }
                            report.reactions = outcome.reactions;
                            Ok(report)
                        }
                        Err(persist_err) => {
                            let before_watch = self.engine.watch_statuses().clone();
                            self.engine
                                .rollback_failed_persist(outcome.commit, &persist_err);
                            for (pid, ws) in self.engine.watch_statuses() {
                                if before_watch.get(pid) != Some(ws) {
                                    let _ = runtime.publish_event(ModuleEvent::WatchUpdated(
                                        Box::new(ws.clone()),
                                    ));
                                }
                            }
                            Err(persist_err)
                        }
                    }
                } else {
                    let before_watch = self.engine.watch_statuses().clone();
                    self.engine.commit_memory(outcome.commit);
                    publish_changed_watches(
                        &before_watch,
                        self.engine.watch_statuses(),
                        runtime,
                        Some(&mut report.published),
                    )?;
                    for r in &outcome.reactions {
                        if let Some(ev) = &r.swap_event {
                            publish_and_record(
                                runtime,
                                &mut report.published,
                                ModuleEvent::SwapRecorded(Box::new(ev.clone())),
                            )?;
                        }
                    }
                    report.reactions = outcome.reactions;
                    Ok(report)
                }
            }
        }
    }

    fn observe_all_active_profiles(
        &mut self,
        data: &ModuleData,
        live_by_key: &BTreeMap<(TargetMode, String), TunnelRef>,
        at_unix: i64,
    ) -> BTreeSet<String> {
        let active: Vec<Profile> = data
            .config
            .profiles
            .iter()
            .filter(|p| is_profile_active(&data.config, p))
            .cloned()
            .collect();

        let mut next_subs = BTreeSet::new();
        for p in &active {
            let observed = live_by_key.get(&(p.target_mode, p.target_id.clone()));
            let (eligible, _) = self.engine.note_tunnel_observed(p, data, observed, at_unix);
            if eligible {
                next_subs.insert(p.target_id.clone());
            }
        }
        next_subs
    }
}

struct LiveTunnelIndex {
    alive_ids: BTreeSet<String>,
    by_key: BTreeMap<(TargetMode, String), TunnelRef>,
}

fn ensure_canonical_tunnel_id(id: &str) -> Result<(), FreeVpnError> {
    if id.is_empty() || id.trim() != id || id.chars().any(char::is_control) {
        return Err(FreeVpnError::InvalidInput(format!(
            "неканонический идентификатор туннеля {id:?}"
        )));
    }
    Ok(())
}

fn validate_and_index_live_tunnels(live: Vec<TunnelRef>) -> Result<LiveTunnelIndex, FreeVpnError> {
    let mut alive_ids = BTreeSet::new();
    let mut by_key = BTreeMap::new();
    for tun in live {
        if ensure_canonical_tunnel_id(&tun.id).is_err() {
            return Err(FreeVpnError::TunnelsUnavailable(format!(
                "ядро вернуло туннель с неканоническим id {:?}",
                tun.id
            )));
        }
        if !alive_ids.insert(tun.id.clone()) {
            return Err(FreeVpnError::TunnelsUnavailable(format!(
                "ядро вернуло дублирующийся идентификатор туннеля {:?}",
                tun.id
            )));
        }
        by_key.insert((tun.mode, tun.id.clone()), tun);
    }
    Ok(LiveTunnelIndex { alive_ids, by_key })
}

fn owned_set_of(data: &ModuleData) -> BTreeSet<String> {
    data.owned.iter().cloned().collect()
}

fn has_stale_bindings(data: &ModuleData, keep_ids: &BTreeSet<String>) -> bool {
    data.owned.iter().any(|id| !keep_ids.contains(id))
        || data
            .tunnel_accounts
            .iter()
            .any(|ta| !keep_ids.contains(&ta.tunnel_id))
        || data
            .pending_ops
            .iter()
            .any(|op| !keep_ids.contains(&op.target_id))
}

fn publish_and_record(
    runtime: &mut dyn CoreRuntime,
    published: &mut Vec<ModuleEvent>,
    event: ModuleEvent,
) -> Result<(), FreeVpnError> {
    runtime.publish_event(event.clone())?;
    published.push(event);
    Ok(())
}

fn publish_changed_watches(
    before: &BTreeMap<String, WatchStatus>,
    after: &BTreeMap<String, WatchStatus>,
    runtime: &mut dyn CoreRuntime,
    mut published: Option<&mut Vec<ModuleEvent>>,
) -> Result<(), FreeVpnError> {
    for (pid, ws) in after {
        if before.get(pid) != Some(ws) {
            let ev = ModuleEvent::WatchUpdated(Box::new(ws.clone()));
            runtime.publish_event(ev.clone())?;
            if let Some(list) = published.as_deref_mut() {
                list.push(ev);
            }
        }
    }
    Ok(())
}
