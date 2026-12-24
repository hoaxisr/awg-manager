//! Единая фоновая операция «Получить WARP»:
//! учётная запись → поиск рабочего сервера (по умолчанию без DME и LED) →
//! адаптивный подбор маскировки (при 0 находок) → создание включённого туннеля через ядро.
//!
//! Операция живёт в собственной задаче модуля (`tokio::spawn`), переживает закрытие
//! страницы/обрыв HTTP-запроса, отдаёт прогресс по стадиям (инвалидация `freevpn.state`
//! и поток `freevpn.get_warp` при наличии зрителей), отменяется по `POST /get-warp/stop`
//! и при остановке модуля, не держит `op_lock` поверх сети/ядра/событий и сохраняет
//! успешные удалённые эффекты на диск сразу после ответа Cloudflare.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;
use zeroize::Zeroize;

use crate::api::{self, St};
use crate::data::PendingCreate;
use crate::error::FreeVpnError;
use crate::fetch;
use crate::log;
use crate::module;
use crate::runtime::{self, CoreWriteError};
use crate::scanner::{
    EngineAwg, Hit, MAX_SCAN_CANDIDATES, ScanBuildContext, ScanRequest, adaptive_budget_ms,
    adaptive_candidates_for, bound_scan_error, build_scan_params_for_route, merge_preserved_awg3,
    resolve_scan_route, sort_hits,
};
use crate::scanner_exec::{
    ADAPTIVE_CANDIDATES_PER_SEC, ADAPTIVE_MIN_CANDIDATES, ADAPTIVE_MIN_TRIAL_MS,
    HARD_DEADLINE_GRACE, InFlightRegKind, ProcessOutcome, STREAM_PROGRESS_THROTTLE, ScannerRuntime,
    await_in_flight_reg, resolve_or_register_scan_account_cancellable, retire_or_queue_pending,
    run_warpscout_process, unix_now,
};
use crate::warp::{
    self, ApplyResult, AwgParams, Filters, MAX_SCAN_SIGNATURE_RAW_BYTES, Protocol, TargetMode,
    WarpAccount, WarpCreatePlan, bare_ip_host, key_owners_in_list, normalize_filters,
    pick_non_colliding_ipv4, signature_hex_runtime, valid_ipv4_endpoint, validate_awg_params,
    validate_scan_iface_name,
};
use crate::warp_http;

/// Коды дата-центров, исключаемые по умолчанию при поиске сервера «Получить WARP».
pub const DEFAULT_EXCLUDE_COLOS: &[&str] = &["DME", "LED"];

/// Общее число логических стадий операции «Получить WARP».
pub const GET_WARP_TOTAL_STEPS: u32 = 4;

const GET_WARP_MAX_HITS: u32 = 20;

fn default_target_mode() -> TargetMode {
    TargetMode::Kernel
}

/// Стадия выполнения операции «Получить WARP».
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GetWarpStage {
    #[default]
    Idle,
    Account,
    Search,
    Masking,
    Create,
    Done,
    Cancelled,
    Failed,
}

impl GetWarpStage {
    /// Номер шага (1..=4) для отображения прогресса в интерфейсе.
    pub fn step_number(self) -> u32 {
        match self {
            Self::Idle => 0,
            Self::Account => 1,
            Self::Search => 2,
            Self::Masking => 3,
            Self::Create | Self::Done => 4,
            Self::Cancelled | Self::Failed => 0,
        }
    }
}

/// Запрос запуска `POST /api/m/freevpn/get-warp/start` (пустое тело `{}` допустимо).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GetWarpRequest {
    #[serde(default = "default_target_mode")]
    pub mode: TargetMode,
    #[serde(default)]
    pub name: String,
    #[serde(default, alias = "customIpv4")]
    pub address_v4: String,
    #[serde(default)]
    pub ifname: String,
    #[serde(default, alias = "apiInterface")]
    pub api_ifname: String,
    #[serde(default)]
    pub api_dns: Vec<String>,
    #[serde(default)]
    pub relay_url: String,
    #[serde(default)]
    pub exclude_colos: Option<Vec<String>>,
    #[serde(default)]
    pub allowed_countries: Vec<String>,
    #[serde(default)]
    pub max_rtt_ms: u32,
    #[serde(default)]
    pub require_telegram: bool,
    #[serde(default)]
    pub search_seconds: u32,
    #[serde(default)]
    pub timeout_ms: u32,
    #[serde(default)]
    pub max_candidates: u32,
    #[serde(default)]
    pub endpoints: Vec<String>,
    #[serde(default)]
    pub reuse_account: Option<bool>,
}

impl Default for GetWarpRequest {
    fn default() -> Self {
        Self {
            mode: TargetMode::Kernel,
            name: String::new(),
            address_v4: String::new(),
            ifname: String::new(),
            api_ifname: String::new(),
            api_dns: Vec::new(),
            relay_url: String::new(),
            exclude_colos: None,
            allowed_countries: Vec::new(),
            max_rtt_ms: 0,
            require_telegram: false,
            search_seconds: 0,
            timeout_ms: 0,
            max_candidates: 0,
            endpoints: Vec::new(),
            reuse_account: None,
        }
    }
}

/// Публичный снимок состояния операции «Получить WARP» (без секретных полей).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetWarpStatus {
    pub run_id: u64,
    pub running: bool,
    pub stage: GetWarpStage,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_stage: Option<GetWarpStage>,
    pub step: u32,
    pub total_steps: u32,
    pub started_at_unix: i64,
    pub finished_at_unix: i64,
    pub done: u32,
    pub total: u32,
    pub hits_found: u32,
    pub mask_attempt: u32,
    pub mask_total: u32,
    pub account_created: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_hit: Option<Hit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_awg: Option<AwgParams>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<ApplyResult>,
    pub aborted: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error_code: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// Конечный автомат операции «Получить WARP» с защитой от устаревших `run_id`.
#[derive(Debug, Default)]
pub struct GetWarpCoordinator {
    next_run_id: u64,
    status: GetWarpStatus,
}

impl GetWarpCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn status(&self) -> &GetWarpStatus {
        &self.status
    }

    pub fn is_running(&self) -> bool {
        self.status.running
    }

    pub fn start(
        &mut self,
        scanner_available: bool,
        other_engine_busy: bool,
        now_unix: i64,
    ) -> Result<u64, FreeVpnError> {
        if !scanner_available {
            return Err(FreeVpnError::ScannerUnavailable(
                "модуль сканера awgm-warpscout не найден".to_owned(),
            ));
        }
        if self.status.running || other_engine_busy {
            return Err(FreeVpnError::ScannerBusy(
                "сканирование, подбор маскировки или получение WARP уже выполняется".to_owned(),
            ));
        }
        self.next_run_id += 1;
        let run_id = self.next_run_id;
        self.status = GetWarpStatus {
            run_id,
            running: true,
            stage: GetWarpStage::Account,
            failed_stage: None,
            step: GetWarpStage::Account.step_number(),
            total_steps: GET_WARP_TOTAL_STEPS,
            started_at_unix: now_unix,
            finished_at_unix: 0,
            done: 0,
            total: 0,
            hits_found: 0,
            mask_attempt: 0,
            mask_total: 0,
            account_created: false,
            selected_hit: None,
            selected_awg: None,
            result: None,
            aborted: false,
            error_code: String::new(),
            error: String::new(),
        };
        Ok(run_id)
    }

    pub fn set_stage(&mut self, run_id: u64, stage: GetWarpStage) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.stage = stage;
        let step = stage.step_number();
        if step > 0 {
            self.status.step = step;
        }
        if matches!(stage, GetWarpStage::Search | GetWarpStage::Masking) {
            self.status.done = 0;
            self.status.total = 0;
        }
        true
    }

    pub fn set_account_created(&mut self, run_id: u64) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.account_created = true;
        true
    }

    pub fn set_scan_progress(
        &mut self,
        run_id: u64,
        done: u32,
        total: u32,
        hits_found: u32,
    ) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.done = done;
        self.status.total = total;
        self.status.hits_found = hits_found;
        true
    }

    pub fn set_mask_progress(&mut self, run_id: u64, attempt: u32, total: u32) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.mask_attempt = attempt;
        self.status.mask_total = total;
        self.status.done = 0;
        self.status.total = 0;
        true
    }

    pub fn set_selection(&mut self, run_id: u64, hit: Hit, awg: AwgParams) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.selected_hit = Some(hit);
        self.status.selected_awg = Some(awg);
        true
    }

    pub fn finish_done(&mut self, run_id: u64, result: ApplyResult, now_unix: i64) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.running = false;
        self.status.stage = GetWarpStage::Done;
        self.status.step = GET_WARP_TOTAL_STEPS;
        self.status.finished_at_unix = now_unix;
        self.status.result = Some(result);
        self.status.aborted = false;
        self.status.error_code.clear();
        self.status.error.clear();
        true
    }

    pub fn finish_cancelled(&mut self, run_id: u64, now_unix: i64) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.running = false;
        self.status.stage = GetWarpStage::Cancelled;
        self.status.aborted = true;
        self.status.finished_at_unix = now_unix;
        true
    }

    pub fn finish_failed(
        &mut self,
        run_id: u64,
        failed_stage: GetWarpStage,
        code: &str,
        message: &str,
        now_unix: i64,
    ) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.running = false;
        self.status.stage = GetWarpStage::Failed;
        self.status.failed_stage = Some(failed_stage);
        self.status.finished_at_unix = now_unix;
        self.status.error_code = code.to_owned();
        self.status.error = bound_scan_error(message);
        true
    }

    pub fn stop_for_run(&mut self, run_id: u64, now_unix: i64) -> bool {
        self.finish_cancelled(run_id, now_unix)
    }

    /// Фиксирует созданный в ядре туннель, если `POST /tunnels` завершился после отмены стадии `create`.
    pub fn set_late_result(&mut self, run_id: u64, result: ApplyResult) -> bool {
        if self.status.run_id != run_id || self.status.result.is_some() {
            return false;
        }
        self.status.result = Some(result);
        true
    }
}

/// Проверяет входные поля `POST /api/m/freevpn/get-warp/start` до запуска фоновой задачи.
pub fn validate_get_warp_request(
    req: &GetWarpRequest,
) -> Result<Option<(String, Vec<String>)>, FreeVpnError> {
    if req.endpoints.len() > MAX_SCAN_CANDIDATES {
        return Err(FreeVpnError::InvalidInput(format!(
            "в списке endpoint больше {MAX_SCAN_CANDIDATES} адресов"
        )));
    }
    for ep in &req.endpoints {
        valid_ipv4_endpoint(ep)?;
    }
    if req.timeout_ms != 0 && !(100..=30_000).contains(&req.timeout_ms) {
        return Err(FreeVpnError::InvalidInput(
            "таймаут сканирования вне допустимого диапазона (100..=30000 мс)".to_owned(),
        ));
    }
    let _ = validate_scan_iface_name(&req.ifname)?;
    let api_route = fetch::validate_interface_route(&req.api_ifname, &req.api_dns)
        .map_err(FreeVpnError::InvalidInput)?;
    let _ = warp::normalize_relay_base_url(&req.relay_url)?;
    if !req.address_v4.trim().is_empty() {
        let _ = warp::normalize_tunnel_ipv4(&req.address_v4)?;
    }
    let trimmed_name = req.name.trim();
    if warp::has_control_bytes(&req.name) || trimmed_name.len() > 64 {
        return Err(FreeVpnError::InvalidInput(
            "некорректное имя туннеля WARP".to_owned(),
        ));
    }
    Ok(api_route)
}

/// Собирает фильтры поиска сервера для «Получить WARP» (по умолчанию без DME и LED, adaptive=true).
pub fn build_get_warp_filters(req: &GetWarpRequest) -> Filters {
    let exclude_colos = match &req.exclude_colos {
        Some(explicit) => explicit.clone(),
        None => DEFAULT_EXCLUDE_COLOS
            .iter()
            .map(|c| (*c).to_owned())
            .collect(),
    };
    normalize_filters(Filters {
        protocol: Protocol::Awg,
        exclude_colos,
        allowed_countries: req.allowed_countries.clone(),
        max_rtt_ms: req.max_rtt_ms,
        require_telegram: req.require_telegram,
        max_candidates: req.max_candidates,
        ports: Vec::new(),
        adaptive: true,
        search_seconds: req.search_seconds,
    })
}

/// Контейнер известных секретов текущей операции для вычистки из ошибок и журнала; затирается в `Drop`.
#[derive(Default)]
struct SecretScrubber {
    items: Vec<String>,
}

impl SecretScrubber {
    fn push(&mut self, value: &str) {
        let trimmed = value.trim();
        if !trimmed.is_empty() && !self.items.iter().any(|s| s == trimmed) {
            self.items.push(trimmed.to_owned());
        }
    }

    fn push_relay_url(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        self.push(trimmed);
        self.push(trimmed.trim_end_matches('/'));
        if let Ok(norm) = warp::normalize_relay_base_url(trimmed)
            && !norm.is_empty()
        {
            self.push(&norm);
            if let Some(base) = norm.strip_suffix("/v0a4005") {
                self.push(base);
            }
        }
    }

    fn push_account(&mut self, acct: &WarpAccount) {
        self.push(&acct.private_key);
        self.push(&acct.token);
        self.push(&acct.license);
    }

    fn redact(&self, raw: &str) -> String {
        let mut ordered: Vec<&str> = self.items.iter().map(String::as_str).collect();
        ordered.sort_by_key(|s| std::cmp::Reverse(s.len()));
        let mut out = raw.to_owned();
        for secret in ordered {
            out = out.replace(secret, "<redacted>");
        }
        bound_scan_error(&out)
    }
}

impl Drop for SecretScrubber {
    fn drop(&mut self) {
        for s in &mut self.items {
            s.zeroize();
        }
    }
}

pub(crate) struct GetWarpTaskArgs {
    pub runtime: ScannerRuntime,
    pub st: St,
    pub binary: PathBuf,
    pub run_id: u64,
    pub req: GetWarpRequest,
    pub explicit_api_route: Option<(String, Vec<String>)>,
    pub salt: u64,
    pub cancel_rx: watch::Receiver<bool>,
}

enum StepOutcome {
    Done(ApplyResult),
    Cancelled,
    Failed(GetWarpStage, FreeVpnError),
}

/// Исполняет полный жизненный цикл операции «Получить WARP» в фоновой задаче модуля.
pub(crate) async fn execute_get_warp_task(
    mut args: GetWarpTaskArgs,
    started_rx: oneshot::Receiver<()>,
) {
    let mut scrubber = SecretScrubber::default();
    scrubber.push_relay_url(&args.req.relay_url);
    let _ = started_rx.await;

    let outcome = run_get_warp_pipeline(&mut args, &mut scrubber).await;

    let final_status = match outcome {
        StepOutcome::Done(result) => args.runtime.update_get_warp(|gw| {
            gw.finish_done(args.run_id, result, unix_now());
            gw.status().clone()
        }),
        StepOutcome::Cancelled => args.runtime.update_get_warp(|gw| {
            gw.finish_cancelled(args.run_id, unix_now());
            gw.status().clone()
        }),
        StepOutcome::Failed(stage, err) => {
            let safe_msg = scrubber.redact(&err.to_string());
            log::warn(format_args!(
                "операция «Получить WARP» завершилась ошибкой на этапе {stage:?}: {safe_msg}"
            ));
            args.runtime.update_get_warp(|gw| {
                gw.finish_failed(args.run_id, stage, err.code(), &safe_msg, unix_now());
                gw.status().clone()
            })
        }
    };

    args.runtime.release_get_warp_slot(args.run_id);
    args.st.publish("get_warp_finished").await;
    if args.st.should_publish_streams() {
        args.st.publish_get_warp_stream(&final_status).await;
    }
}

async fn publish_stage(runtime: &ScannerRuntime, st: &St, run_id: u64, stage: GetWarpStage) {
    let snap = runtime.update_get_warp(|gw| {
        gw.set_stage(run_id, stage);
        gw.status().clone()
    });
    st.publish("get_warp_stage").await;
    if st.should_publish_streams() {
        st.publish_get_warp_stream(&snap).await;
    }
}

async fn run_get_warp_pipeline(
    args: &mut GetWarpTaskArgs,
    scrubber: &mut SecretScrubber,
) -> StepOutcome {
    let st = args.st.clone();
    let runtime = args.runtime.clone();
    let run_id = args.run_id;

    // ── Стадия 1: аккаунт (регистрация основного слота при отсутствии + слот сканера) ──
    if *args.cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }
    let mut data = st.data();
    if let Some(acct) = &data.account {
        scrubber.push_account(acct);
    }
    if let Some(acct) = &data.scan_account {
        scrubber.push_account(acct);
    }
    let effective_api_route =
        api::effective_warp_route(args.explicit_api_route.clone(), &data.config);

    let snapshot = match st.snapshot_with_routes(&data).await {
        Ok(s) => s,
        Err(e) => return StepOutcome::Failed(GetWarpStage::Account, e),
    };
    let resolved_route = match resolve_scan_route(
        &args.req.ifname,
        &data.config.scan_interface,
        snapshot.tunnels(),
        snapshot.default_wan(),
    ) {
        Ok(r) => r,
        Err(e) => return StepOutcome::Failed(GetWarpStage::Account, e),
    };
    if *args.cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }

    if data.account.is_none() {
        let reg_res = register_primary_account_cancellable(
            &runtime,
            &st,
            &args.req.relay_url,
            effective_api_route.clone(),
            &mut args.cancel_rx,
        )
        .await;
        match reg_res {
            Ok(None) => return StepOutcome::Cancelled,
            Ok(Some(acct)) => {
                scrubber.push_account(&acct);
                runtime.update_get_warp(|gw| {
                    gw.set_account_created(run_id);
                });
                data = st.data();
            }
            Err(e) => return StepOutcome::Failed(GetWarpStage::Account, e),
        }
    }
    if *args.cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }

    let outer_warp = resolved_route.outer_tunnel;
    let scan_account = match resolve_or_register_scan_account_cancellable(
        &runtime,
        &st,
        &data,
        &snapshot,
        outer_warp.as_ref(),
        effective_api_route.clone(),
        Some(&mut args.cancel_rx),
        unix_now(),
        "получение WARP",
    )
    .await
    {
        Ok(None) => return StepOutcome::Cancelled,
        Ok(Some(acct)) => acct,
        Err(e) => return StepOutcome::Failed(GetWarpStage::Account, e),
    };
    scrubber.push_account(&scan_account);
    runtime.set_get_warp_active_key(run_id, Some(scan_account.public_key.clone()));

    if *args.cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }

    // ── Стадия 2: поиск рабочего сервера (по умолчанию без DME и LED) ──
    publish_stage(&runtime, &st, run_id, GetWarpStage::Search).await;

    let base_awg = data.config.awg.clone();
    let filters = build_get_warp_filters(&args.req);
    let scan_req = ScanRequest {
        filters: filters.clone(),
        max_hits: GET_WARP_MAX_HITS,
        max_candidates: args.req.max_candidates,
        timeout_ms: args.req.timeout_ms,
        endpoints: args.req.endpoints.clone(),
        ifname: resolved_route.ifname.clone(),
        override_awg: None,
    };
    let build_ctx = ScanBuildContext {
        ifname: &resolved_route.ifname,
        outer_warp: outer_warp.as_ref(),
        exclude_endpoints: &[],
        used_ipv4: snapshot.used_ipv4(),
        salt: args.salt,
    };
    let params = match build_scan_params_for_route(&scan_req, &scan_account, &base_awg, &build_ctx)
    {
        Ok(p) => p,
        Err(e) => return StepOutcome::Failed(GetWarpStage::Search, e),
    };

    let mut last_pub = Instant::now()
        .checked_sub(STREAM_PROGRESS_THROTTLE)
        .unwrap_or_else(Instant::now);
    let mut hits: Vec<Hit> = Vec::new();
    let step0_deadline = Instant::now()
        + Duration::from_millis(u64::from(params.deadline_ms))
        + HARD_DEADLINE_GRACE;

    let step0_res = run_get_warp_scan_step(
        &runtime,
        &st,
        &args.binary,
        run_id,
        &params,
        None,
        &mut args.cancel_rx,
        step0_deadline,
        &mut last_pub,
        &mut hits,
    )
    .await;

    match step0_res {
        Ok(ProcessOutcome::Cancelled) => return StepOutcome::Cancelled,
        Err(e) => return StepOutcome::Failed(GetWarpStage::Search, e),
        Ok(ProcessOutcome::Completed) => {}
    }
    if *args.cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }

    // ── Стадия 3: адаптивный подбор маскировки (если первичный поиск дал 0 находок) ──
    let nested = outer_warp.as_ref().is_some_and(|t| t.is_warp);
    let budget_ms = adaptive_budget_ms(&filters, nested);
    let mut ran_masking = false;
    let mut winning_adaptive_awg: Option<AwgParams> = None;

    if hits.is_empty() && budget_ms > 0 {
        let candidates = adaptive_candidates_for(&base_awg);
        if !candidates.is_empty() {
            ran_masking = true;
            publish_stage(&runtime, &st, run_id, GetWarpStage::Masking).await;
            let budget_deadline = Instant::now() + Duration::from_millis(u64::from(budget_ms));
            let total_alt = candidates.len() as u32;

            for (idx, cand) in candidates.into_iter().enumerate() {
                if *args.cancel_rx.borrow() {
                    return StepOutcome::Cancelled;
                }
                let rem_ms = budget_deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis() as u32;
                if rem_ms < 100 {
                    break;
                }
                let snap = runtime.update_get_warp(|gw| {
                    gw.set_mask_progress(run_id, (idx as u32) + 1, total_alt);
                    gw.status().clone()
                });
                if st.should_publish_streams() {
                    st.publish_get_warp_stream(&snap).await;
                }

                let sig = match signature_hex_runtime(&cand, MAX_SCAN_SIGNATURE_RAW_BYTES) {
                    Ok(s) => s,
                    Err(e) => return StepOutcome::Failed(GetWarpStage::Masking, e),
                };
                let left_slots = total_alt.saturating_sub(idx as u32).max(1);
                let share = rem_ms / left_slots;
                let trial_deadline = share.max(rem_ms.min(ADAPTIVE_MIN_TRIAL_MS));
                let mut trial_cands = ADAPTIVE_MIN_CANDIDATES
                    .max(trial_deadline.saturating_mul(ADAPTIVE_CANDIDATES_PER_SEC) / 1000);
                if params.max_candidates > 0 {
                    trial_cands = trial_cands.min(params.max_candidates);
                }
                let mut trial_params = params.clone();
                trial_params.awg = EngineAwg {
                    jc: cand.jc,
                    jmin: cand.jmin,
                    jmax: cand.jmax,
                    i: sig,
                };
                trial_params.deadline_ms = trial_deadline;
                trial_params.max_candidates = trial_cands;

                let trial_hard_deadline = (Instant::now()
                    + Duration::from_millis(u64::from(trial_deadline))
                    + HARD_DEADLINE_GRACE)
                    .min(budget_deadline + HARD_DEADLINE_GRACE);

                let step_res = run_get_warp_scan_step(
                    &runtime,
                    &st,
                    &args.binary,
                    run_id,
                    &trial_params,
                    Some(cand.clone()),
                    &mut args.cancel_rx,
                    trial_hard_deadline,
                    &mut last_pub,
                    &mut hits,
                )
                .await;
                match step_res {
                    Ok(ProcessOutcome::Cancelled) => return StepOutcome::Cancelled,
                    Ok(ProcessOutcome::Completed) => {
                        if !hits.is_empty() {
                            winning_adaptive_awg = Some(cand);
                            break;
                        }
                    }
                    Err(e) => {
                        if Instant::now() >= budget_deadline && !*args.cancel_rx.borrow() {
                            break;
                        }
                        return StepOutcome::Failed(GetWarpStage::Masking, e);
                    }
                }
            }
        }
    }

    if *args.cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }
    let Some(best_hit) = hits.into_iter().next() else {
        let failed_stage = if ran_masking {
            GetWarpStage::Masking
        } else {
            GetWarpStage::Search
        };
        return StepOutcome::Failed(
            failed_stage,
            FreeVpnError::NoWorkingAttempt("подходящий сервер WARP не найден".to_owned()),
        );
    };

    // Если адаптивный подбор нашёл рабочую маску — сохраняем её в config.awg (с сохранением AWG 3.0/3.1)
    // и используем ту же объединённую маску в статусе и POST /tunnels.
    let selected_awg = if let Some(won) = winning_adaptive_awg {
        let saved = {
            let _op_lock = st.op_lock.lock().await;
            st.update(move |d| {
                let merged = merge_preserved_awg3(won, &d.config.awg);
                let valid = validate_awg_params(merged)?;
                Ok(d.set_awg(valid))
            })
            .await
        };
        match saved {
            Ok(a) => {
                st.publish("config_saved").await;
                a
            }
            Err(e) => return StepOutcome::Failed(GetWarpStage::Masking, e),
        }
    } else {
        let raw_awg = match best_hit.awg.clone() {
            Some(hit_awg) => merge_preserved_awg3(hit_awg, &base_awg),
            None => base_awg.clone(),
        };
        match validate_awg_params(raw_awg) {
            Ok(a) => a,
            Err(e) => return StepOutcome::Failed(GetWarpStage::Masking, e),
        }
    };

    runtime.update_get_warp(|gw| {
        gw.set_selection(run_id, best_hit.clone(), selected_awg.clone());
    });

    if *args.cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }

    // ── Стадия 4: создание включённого туннеля в ядре (`POST /tunnels` с `"enabled": true`) ──
    publish_stage(&runtime, &st, run_id, GetWarpStage::Create).await;
    create_warp_tunnel_stage(
        &runtime,
        &st,
        run_id,
        &args.req,
        effective_api_route,
        &best_hit,
        &selected_awg,
        &mut args.cancel_rx,
        scrubber,
    )
    .await
}

/// Регистрирует основной аккаунт WARP в координируемой отслеживаемой задаче через `pendingRegister`
/// с немедленной записью на диск, чтобы отмена или обрыв клиента не теряли регистрацию и не плодили дубли.
async fn register_primary_account_cancellable(
    runtime: &ScannerRuntime,
    st: &St,
    relay_url: &str,
    api_route: Option<(String, Vec<String>)>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<Option<WarpAccount>, FreeVpnError> {
    if *cancel_rx.borrow() {
        return Ok(None);
    }
    let st_c = st.clone();
    let relay_c = relay_url.to_owned();
    let route_c = api_route;
    let rx = runtime.start_or_join_registration(InFlightRegKind::Primary, move || async move {
        let secret = warp_http::random_secret_bytes()?;
        let acct = match warp_http::register_fresh_primary_persisted(
            &st_c.fetch,
            &st_c.store,
            &relay_c,
            secret,
            unix_now(),
            route_c.clone(),
        )
        .await
        {
            Ok(acct) => {
                if !st_c.data().pending_retire.is_empty() {
                    st_c.wake_retire(route_c.clone());
                }
                acct
            }
            Err(err) => {
                if !st_c.data().pending_retire.is_empty() {
                    st_c.wake_retire(route_c.clone());
                }
                return Err(err);
            }
        };
        let to_store = acct.clone();
        let saved = {
            let _op_lock = st_c.op_lock.lock().await;
            st_c.update(move |d| {
                d.pending_register = None;
                if d.account.is_some() {
                    return Ok(false);
                }
                d.account = Some(to_store);
                Ok(true)
            })
            .await
        };
        match saved {
            Ok(true) => {
                st_c.publish("account_registered").await;
                Ok(acct)
            }
            Ok(false) => {
                retire_or_queue_pending(
                    &st_c,
                    &acct,
                    route_c,
                    "дублирующая основная регистрация WARP",
                )
                .await;
                st_c.data().account.ok_or_else(|| {
                    FreeVpnError::NoAccount("учётная запись WARP недоступна".to_owned())
                })
            }
            Err(err) => {
                retire_or_queue_pending(
                    &st_c,
                    &acct,
                    route_c,
                    "несохранённая основная регистрация WARP",
                )
                .await;
                Err(err)
            }
        }
    });
    await_in_flight_reg(rx, Some(cancel_rx)).await
}

/// Выполняет один шаг `awgm-warpscout` для стадии `Search` или `Masking`, собирая
/// дедуплицированные и отсортированные `hits` и публикуя прогресс при наличии зрителей.
#[allow(clippy::too_many_arguments)]
// Выделенный шаг запуска движка принимает ссылки на общее состояние прогона без лишней обёртки.
async fn run_get_warp_scan_step(
    runtime: &ScannerRuntime,
    st: &St,
    binary: &Path,
    run_id: u64,
    params: &crate::scanner::ScanParams,
    winning_awg: Option<AwgParams>,
    cancel_rx: &mut watch::Receiver<bool>,
    hard_deadline: Instant,
    last_pub: &mut Instant,
    hits: &mut Vec<Hit>,
) -> Result<ProcessOutcome, FreeVpnError> {
    let (pub_tx, mut pub_rx) = tokio::sync::mpsc::unbounded_channel::<GetWarpStatus>();
    let st_pub = st.clone();
    let pub_task = tokio::spawn(async move {
        while let Some(snap) = pub_rx.recv().await {
            if st_pub.should_publish_streams() {
                st_pub.publish_get_warp_stream(&snap).await;
                st_pub.publish("get_warp_progress").await;
            }
        }
    });

    let mut cur_done = 0u32;
    let mut cur_total = 0u32;

    let res = run_warpscout_process(
        binary,
        params,
        cancel_rx,
        hard_deadline,
        runtime.kill_grace(),
        |ev| {
            let mut is_immediate = false;
            match ev.kind.as_str() {
                "start" => {
                    cur_total = ev.total;
                    is_immediate = true;
                }
                "progress" => {
                    cur_done = ev.done;
                    cur_total = ev.total;
                }
                "hit" => {
                    if !ev.endpoint.trim().is_empty() {
                        let hit = ev.to_hit(winning_awg.clone());
                        if let Some(existing) = hits.iter_mut().find(|h| h.endpoint == hit.endpoint)
                        {
                            let new_rank = if hit.ping_ms == 0 {
                                u32::MAX
                            } else {
                                hit.ping_ms
                            };
                            let old_rank = if existing.ping_ms == 0 {
                                u32::MAX
                            } else {
                                existing.ping_ms
                            };
                            if (new_rank, hit.handshake_ms) < (old_rank, existing.handshake_ms) {
                                *existing = hit;
                            }
                        } else {
                            hits.push(hit);
                        }
                        sort_hits(hits);
                        if hits.len() > GET_WARP_MAX_HITS as usize {
                            hits.truncate(GET_WARP_MAX_HITS as usize);
                        }
                        is_immediate = true;
                    }
                }
                "done" => {
                    cur_done = ev.scanned;
                    is_immediate = true;
                }
                _ => {}
            }
            let snap = runtime.update_get_warp(|gw| {
                gw.set_scan_progress(run_id, cur_done, cur_total, hits.len() as u32);
                gw.status().clone()
            });
            let now = Instant::now();
            if is_immediate || now.duration_since(*last_pub) >= STREAM_PROGRESS_THROTTLE {
                *last_pub = now;
                let _ = pub_tx.send(snap);
            }
        },
    )
    .await;

    drop(pub_tx);
    let _ = pub_task.await;
    res
}

#[allow(clippy::too_many_arguments)]
// Стадия создания туннеля получает уже подготовленный контекст без повторного чтения диска/сети.
async fn create_warp_tunnel_stage(
    runtime: &ScannerRuntime,
    st: &St,
    run_id: u64,
    req: &GetWarpRequest,
    api_route: Option<(String, Vec<String>)>,
    best_hit: &Hit,
    selected_awg: &AwgParams,
    cancel_rx: &mut watch::Receiver<bool>,
    scrubber: &mut SecretScrubber,
) -> StepOutcome {
    let data = st.data();
    let Some(primary) = data.account.clone() else {
        return StepOutcome::Failed(
            GetWarpStage::Create,
            FreeVpnError::NoAccount("учётная запись WARP не зарегистрирована".to_owned()),
        );
    };
    scrubber.push_account(&primary);

    let snapshot = match st.snapshot(&data).await {
        Ok(s) => s,
        Err(e) => return StepOutcome::Failed(GetWarpStage::Create, e),
    };
    let known_ids: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
    let primary_owners =
        key_owners_in_list(snapshot.tunnels(), &data.tunnel_accounts, &primary.public_key);

    let want_reuse = match req.reuse_account {
        Some(true) => {
            if !primary_owners.is_empty() {
                let names: Vec<String> = primary_owners.into_iter().map(|t| t.name).collect();
                return StepOutcome::Failed(
                    GetWarpStage::Create,
                    FreeVpnError::KeyInUse {
                        message: format!(
                            "ключ текущего аккаунта занят туннелями: {}",
                            names.join(", ")
                        ),
                        tunnels: names,
                    },
                );
            }
            true
        }
        Some(false) => false,
        None => primary_owners.is_empty(),
    };

    let used_ipv4 = snapshot.used_ipv4();
    let explicit_addr_v4 = if !req.address_v4.trim().is_empty() {
        let norm = match warp::normalize_tunnel_ipv4(&req.address_v4) {
            Ok(v) => v,
            Err(e) => return StepOutcome::Failed(GetWarpStage::Create, e),
        };
        if let Err(e) = warp::check_address_available(&norm, used_ipv4) {
            return StepOutcome::Failed(GetWarpStage::Create, e);
        }
        Some(norm)
    } else {
        None
    };

    let (tunnel_account, account_reused, temp_created, warnings) = if want_reuse {
        let clean = match warp::validate_account_for_conf(&primary) {
            Ok(c) => c,
            Err(e) => return StepOutcome::Failed(GetWarpStage::Create, e),
        };
        (clean, true, false, Vec::new())
    } else {
        match register_temp_tunnel_account_cancellable(
            runtime,
            st,
            &primary,
            &req.relay_url,
            api_route.clone(),
            cancel_rx,
        )
        .await
        {
            Ok(None) => return StepOutcome::Cancelled,
            Ok(Some((acct, warns))) => {
                scrubber.push_account(&acct);
                (acct, false, true, warns)
            }
            Err(e) => return StepOutcome::Failed(GetWarpStage::Create, e),
        }
    };

    let addr_v4 = match explicit_addr_v4 {
        Some(norm) => norm,
        None => {
            let preferred = bare_ip_host(&tunnel_account.address_v4)
                .unwrap_or_else(|| warp::DEFAULT_TUNNEL_IPV4.to_owned());
            pick_non_colliding_ipv4(&preferred, used_ipv4, &[])
        }
    };

    let tunnel_name = warp::resolve_create_name(&req.name, &best_hit.colo, data.config.auto_rename);
    let plan = WarpCreatePlan {
        mode: req.mode,
        name: tunnel_name,
        address_v4: addr_v4,
        protocol: Protocol::Awg,
        awg: selected_awg.clone(),
        endpoint: best_hit.endpoint.clone(),
        tunnel_account,
        account_reused,
        warnings,
        temp_created,
    };

    let body = match runtime::build_create_body(&plan) {
        Ok(b) => b,
        Err(e) => {
            if plan.temp_created() {
                retire_or_queue_pending(
                    st,
                    plan.tunnel_account(),
                    api_route,
                    "временная регистрация WARP",
                )
                .await;
            }
            return StepOutcome::Failed(GetWarpStage::Create, e);
        }
    };

    // Помечаем создание в памяти ДО записи `pendingCreate` на диск, чтобы `converge` не счёл его брошенным.
    let in_flight_guard = runtime.mark_create_in_flight();
    let rec_res = {
        let _op_lock = st.op_lock.lock().await;
        let snap_rec = snapshot.clone();
        let pending = PendingCreate {
            account: plan.tunnel_account().clone(),
            temp_created: plan.temp_created(),
        };
        st.update(move |d| {
            let queued = module::reconcile_pending_create(d, &snap_rec);
            d.pending_create = Some(pending);
            Ok(queued)
        })
        .await
    };
    match rec_res {
        Ok(true) => st.wake_retire(api_route.clone()),
        Ok(false) => {}
        Err(e) => {
            drop(in_flight_guard);
            if plan.temp_created() {
                retire_or_queue_pending(
                    st,
                    plan.tunnel_account(),
                    api_route,
                    "временная регистрация WARP",
                )
                .await;
            }
            return StepOutcome::Failed(GetWarpStage::Create, e);
        }
    }

    if *cancel_rx.borrow() {
        abort_get_warp_pending_create(st, &plan, api_route).await;
        drop(in_flight_guard);
        return StepOutcome::Cancelled;
    }

    // `POST /tunnels` и финализация выполняются в отслеживаемой задаче под `in_flight_guard`:
    // при отмене во время запроса ядра `stop_get_warp` возвращается без блокировки, а фоновая
    // задача гарантированно фиксирует созданный/усыновлённый туннель или откатывает `pendingCreate`.
    let (res_tx, mut res_rx) = oneshot::channel::<Result<ApplyResult, FreeVpnError>>();
    let st_bg = st.clone();
    let runtime_bg = runtime.clone();
    runtime.spawn_bg_task(async move {
        let _in_flight_guard = in_flight_guard;
        let outcome =
            dispatch_and_commit_core_create(&st_bg, &body, plan, known_ids, api_route).await;
        let late_commit = outcome.as_ref().ok().cloned();
        if res_tx.send(outcome).is_err()
            && let Some(commit_result) = late_commit
        {
            let snap = runtime_bg.update_get_warp(|gw| {
                gw.set_late_result(run_id, commit_result);
                gw.status().clone()
            });
            st_bg.publish("get_warp_finished").await;
            if st_bg.should_publish_streams() {
                st_bg.publish_get_warp_stream(&snap).await;
            }
        }
    });

    loop {
        if *cancel_rx.borrow() {
            res_rx.close();
            return match res_rx.try_recv() {
                Ok(Ok(result)) => StepOutcome::Done(result),
                Ok(Err(err)) => StepOutcome::Failed(GetWarpStage::Create, err),
                Err(_) => StepOutcome::Cancelled,
            };
        }
        tokio::select! {
            biased;
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() {
                    res_rx.close();
                    return match res_rx.try_recv() {
                        Ok(Ok(result)) => StepOutcome::Done(result),
                        Ok(Err(err)) => StepOutcome::Failed(GetWarpStage::Create, err),
                        Err(_) => StepOutcome::Cancelled,
                    };
                }
            }
            received = &mut res_rx => {
                return match received {
                    Ok(Ok(result)) => StepOutcome::Done(result),
                    Ok(Err(err)) => StepOutcome::Failed(GetWarpStage::Create, err),
                    Err(_) => StepOutcome::Cancelled,
                };
            }
        }
    }
}

/// Выполняет `POST /tunnels` вне `op_lock`, сверяет неопределённый отказ по `createdBy`
/// и устойчиво фиксирует созданный туннель или снимает `pendingCreate` и временную регистрацию.
async fn dispatch_and_commit_core_create(
    st: &St,
    body: &serde_json::Value,
    plan: WarpCreatePlan,
    known_ids: BTreeSet<String>,
    api_route: Option<(String, Vec<String>)>,
) -> Result<ApplyResult, FreeVpnError> {
    let created = match st.core.create_tunnel(body).await {
        Ok(id) => runtime::created_tunnel_ref(plan.mode(), &id.to_string(), plan.name()),
        Err(e) => match runtime::write_error(e) {
            CoreWriteError::Definite(err) => {
                abort_get_warp_pending_create(st, &plan, api_route).await;
                return Err(err);
            }
            CoreWriteError::Ambiguous(err) => {
                let data_now = st.data();
                match st.snapshot(&data_now).await {
                    Ok(fresh) => {
                        if let Some(found) = fresh.find_created_tunnel(&known_ids) {
                            found
                        } else {
                            abort_get_warp_pending_create(st, &plan, api_route).await;
                            return Err(err);
                        }
                    }
                    Err(_) => return Err(err),
                }
            }
        },
    };

    let executed = Arc::new(plan.finish(created));
    let exec_commit = executed.clone();
    let commit_res = {
        let _op_lock = st.op_lock.lock().await;
        st.update(move |d| {
            d.pending_create = None;
            let stale_queued = d.reconcile_owned(&known_ids);
            Ok((exec_commit.commit_to_data(d), stale_queued))
        })
        .await
    };

    let (commit_result, stale_queued) = match commit_res {
        Ok(pair) => pair,
        Err(err) => {
            log::warn(format_args!(
                "туннель WARP создан в ядре ({}), но финальная запись данных не удалась (ожидает сверки): {err}",
                executed.tunnel_id()
            ));
            return Err(err);
        }
    };

    if stale_queued {
        st.wake_retire(api_route);
    }
    st.publish("apply_create").await;
    Ok(commit_result)
}

async fn abort_get_warp_pending_create(
    st: &St,
    plan: &WarpCreatePlan,
    api_route: Option<(String, Vec<String>)>,
) {
    let retired = warp_http::rollback_create_plan(&st.fetch, plan, api_route.clone()).await;
    let _op_lock = st.op_lock.lock().await;
    let res = st
        .update(move |d| {
            let pending = d.pending_create.take();
            if !retired
                && let Some(p) = pending
                && p.temp_created
            {
                return Ok(d.push_pending_retire(p.account));
            }
            Ok(false)
        })
        .await;
    match res {
        Ok(true) => st.wake_retire(api_route),
        Ok(false) => {}
        Err(ce) => log::warn(format_args!("маркер pending создания не снят: {ce}")),
    }
}

type TempAccountResult = Result<(WarpAccount, Vec<warp::LicenseWarning>), FreeVpnError>;

/// Регистрирует отдельный аккаунт туннеля и переносит лицензию лучшим усилием в отслеживаемой задаче.
/// Передача владения через `oneshot` с `close()` + `try_recv()` исключает утечку на границе отмены.
async fn register_temp_tunnel_account_cancellable(
    runtime: &ScannerRuntime,
    st: &St,
    primary: &WarpAccount,
    relay_url: &str,
    api_route: Option<(String, Vec<String>)>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<Option<(WarpAccount, Vec<warp::LicenseWarning>)>, FreeVpnError> {
    if *cancel_rx.borrow() {
        return Ok(None);
    }
    let st_bg = st.clone();
    let primary_c = primary.clone();
    let relay_c = relay_url.to_owned();
    let route_c = api_route.clone();
    let cancel_bg = cancel_rx.clone();
    let (res_tx, mut res_rx) = oneshot::channel::<TempAccountResult>();

    runtime.spawn_bg_task(async move {
        let secret = match warp_http::random_secret_bytes() {
            Ok(s) => s,
            Err(e) => {
                let _ = res_tx.send(Err(e));
                return;
            }
        };
        let mut fresh = match warp_http::register_temp_account(
            &st_bg.fetch,
            &st_bg.store,
            &relay_c,
            secret,
            unix_now(),
            route_c.clone(),
        )
        .await
        {
            Ok(a) => {
                if !st_bg.data().pending_retire.is_empty() {
                    st_bg.wake_retire(route_c.clone());
                }
                a
            }
            Err(e) => {
                if !st_bg.data().pending_retire.is_empty() {
                    st_bg.wake_retire(route_c.clone());
                }
                let _ = res_tx.send(Err(e));
                return;
            }
        };
        if *cancel_bg.borrow() || res_tx.is_closed() {
            retire_or_queue_pending(
                &st_bg,
                &fresh,
                route_c,
                "временная регистрация WARP (отмена)",
            )
            .await;
            return;
        }
        let warnings = warp_http::carry_license_best_effort(
            &st_bg.fetch,
            &primary_c,
            &mut fresh,
            route_c.clone(),
        )
        .await;
        if *cancel_bg.borrow() || res_tx.is_closed() {
            retire_or_queue_pending(
                &st_bg,
                &fresh,
                route_c,
                "временная регистрация WARP (отмена после переноса лицензии)",
            )
            .await;
            return;
        }
        if let Err(Ok((undelivered, _))) = res_tx.send(Ok((fresh, warnings))) {
            retire_or_queue_pending(
                &st_bg,
                &undelivered,
                route_c,
                "временная регистрация WARP (отмена на границе завершения)",
            )
            .await;
        }
    });

    let retire_buffered_on_cancel = |rx: &mut oneshot::Receiver<TempAccountResult>| {
        rx.close();
        if let Ok(Ok((fresh, _))) = rx.try_recv() {
            let st_retire = st.clone();
            let route_retire = api_route.clone();
            runtime.spawn_bg_task(async move {
                retire_or_queue_pending(
                    &st_retire,
                    &fresh,
                    route_retire,
                    "временная регистрация WARP (отмена при получении)",
                )
                .await;
            });
        }
    };

    loop {
        if *cancel_rx.borrow() {
            retire_buffered_on_cancel(&mut res_rx);
            return Ok(None);
        }
        tokio::select! {
            biased;
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() {
                    retire_buffered_on_cancel(&mut res_rx);
                    return Ok(None);
                }
            }
            received = &mut res_rx => {
                return match received {
                    Ok(Ok((fresh, warnings))) => {
                        if *cancel_rx.borrow() {
                            let st_retire = st.clone();
                            let route_retire = api_route.clone();
                            runtime.spawn_bg_task(async move {
                                retire_or_queue_pending(
                                    &st_retire,
                                    &fresh,
                                    route_retire,
                                    "временная регистрация WARP (поздняя отмена)",
                                )
                                .await;
                            });
                            Ok(None)
                        } else {
                            Ok(Some((fresh, warnings)))
                        }
                    }
                    Ok(Err(e)) => Err(e),
                    Err(_) => Ok(None),
                };
            }
        }
    }
}
