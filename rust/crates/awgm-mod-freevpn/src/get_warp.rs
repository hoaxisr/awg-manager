//! Единая фоновая операция «Получить WARP»:
//! учётная запись → поиск рабочего сервера (без пропускаемых площадок из настроек) →
//! адаптивный подбор маскировки (если серверы почти не отвечают) → создание включённого туннеля через ядро
//! либо, с `targetId`, смена сервера у своего туннеля.
//!
//! Операция живёт в собственной задаче модуля (`tokio::spawn`), переживает закрытие
//! страницы/обрыв HTTP-запроса, отдаёт прогресс по стадиям (инвалидация `freevpn.state`
//! и поток `freevpn.get_warp` при наличии зрителей), отменяется по `POST /get-warp/stop`
//! и при остановке модуля, не держит `op_lock` поверх сети/ядра/событий и сохраняет
//! успешные удалённые эффекты на диск сразу после ответа Cloudflare.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use awgm_proto::check::CheckCause;
use awgm_proto::tunnel::{NDMS_SILENT, Tunnel, TunnelState};
use serde::{Deserialize, Serialize};
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;
use zeroize::Zeroize;

use crate::api::{self, AutoPut, St, SwapBy, SwapStep, WarpCreateOptions};
use crate::autoswap::{AutoEnd, AutoRun, Ended};
use crate::data::Place;
use crate::error::FreeVpnError;
use crate::fetch;
use crate::log;
use crate::runtime::{self, SnapshotDir};
use crate::scanner::{
    ERR_SCANNER_UNAVAILABLE, Hit, MaskSearch, ScanBuildContext, ScanParams, ScanRequest,
    adaptive_budget_ms, bound_scan_error, build_scan_params_for_route, is_false,
    merge_preserved_awg3, plan_auto_scan_account, resolve_scan_route, validate_scan_common_inputs,
};
use crate::scanner_exec::{
    AdaptivePlanner, HARD_DEADLINE_GRACE, InFlightRegKind, ProcessOutcome,
    STREAM_PROGRESS_THROTTLE, ScannerRuntime, await_in_flight_reg, redact_secrets_list,
    resolve_or_register_scan_account_cancellable, retire_pending_register_and_clear,
    run_warpscout_process, unix_now,
};
use crate::warp::{
    self, ApplyRequest, ApplyResult, AwgParams, Filters, Protocol, TargetMode, WarpAccount,
    normalize_filters, validate_awg_params,
};
use crate::warp_http;

/// Общее число логических стадий операции «Получить WARP».
pub const GET_WARP_TOTAL_STEPS: u32 = 4;

const GET_WARP_MAX_HITS: u32 = 20;
const GET_WARP_KEEP_HITS: usize = 10;

/// Сроки после записи туннеля. Отдельно от констант — чтобы тест не ждал их.
#[derive(Debug, Clone, Copy)]
pub struct Waits {
    /// Пока ядро применяет запись: на неё оно отвечает раньше.
    pub apply: Duration,
    /// Связи с одним сервером — с чтения, где ядро уже на его адресе.
    pub connect: Duration,
}

/// Связь: первое рукопожатие уходит сразу (стенд KN-1810, NDMS 5.2.2: живой сервер отвечает за
/// 0,2 с), потерянное WireGuard повторяет через 5 с — срок вмещает и ответ на повтор. Применение:
/// перебирать серверы, пока ядро занято прежней записью, незачем — срок только затем, чтобы
/// операция не повисла.
pub const WAITS: Waits = Waits {
    apply: Duration::from_secs(30),
    connect: Duration::from_secs(8),
};
/// Серверов на одну операцию — не больше.
const CONNECT_ATTEMPTS: usize = 3;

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
    Swap,
    Done,
    Cancelled,
    Failed,
    /// Ядро не подтвердило ни исход записи туннеля, ни его нынешнее состояние.
    Unknown,
}

impl GetWarpStage {
    /// Номер шага (1..=4) для отображения прогресса в интерфейсе.
    pub fn step_number(self) -> u32 {
        match self {
            Self::Idle => 0,
            Self::Account => 1,
            Self::Search => 2,
            Self::Masking => 3,
            Self::Create | Self::Swap | Self::Done => 4,
            Self::Cancelled | Self::Failed | Self::Unknown => 0,
        }
    }
}

/// Запрос запуска `POST /api/m/freevpn/get-warp/start` (пустое тело `{}` допустимо).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GetWarpRequest {
    /// Туннель, у которого меняется сервер; пусто — получение нового туннеля.
    #[serde(default)]
    pub target_id: String,
    #[serde(default)]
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

/// Публичный снимок состояния операции «Получить WARP» (без секретных полей).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetWarpStatus {
    pub run_id: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub target_id: String,
    /// Операцию начала автоподмена: `/state` и поток её не показывают.
    #[serde(skip)]
    pub auto: bool,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hits: Vec<Hit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_hit: Option<Hit>,
    /// Лучший сервер из отброшенных по площадке — только при отказе без находок.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_hit: Option<Hit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_awg: Option<AwgParams>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<ApplyResult>,
    pub aborted: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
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
    /// Последняя операция пользователя, если после неё была автоподмена.
    manual: GetWarpStatus,
}

impl GetWarpCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn status(&self) -> &GetWarpStatus {
        &self.status
    }

    /// Операция пользователя: автоподмена её итога не затирает.
    pub fn manual(&self) -> &GetWarpStatus {
        if self.status.auto { &self.manual } else { &self.status }
    }

    pub fn is_running(&self) -> bool {
        self.status.running
    }

    pub fn start(
        &mut self,
        scanner_available: bool,
        other_engine_busy: bool,
        target_id: &str,
        now_unix: i64,
    ) -> Result<u64, FreeVpnError> {
        if !scanner_available {
            return Err(FreeVpnError::ScannerUnavailable(
                ERR_SCANNER_UNAVAILABLE.to_owned(),
            ));
        }
        if self.status.running || other_engine_busy {
            return Err(FreeVpnError::ScannerBusy(
                "сканирование, подбор маскировки или получение WARP уже выполняется".to_owned(),
            ));
        }
        self.next_run_id += 1;
        let run_id = self.next_run_id;
        let status = GetWarpStatus {
            run_id,
            target_id: target_id.to_owned(),
            running: true,
            stage: GetWarpStage::Account,
            step: GetWarpStage::Account.step_number(),
            total_steps: GET_WARP_TOTAL_STEPS,
            started_at_unix: now_unix,
            ..GetWarpStatus::default()
        };
        let prev = std::mem::replace(&mut self.status, status);
        if !prev.auto {
            self.manual = prev;
        }
        Ok(run_id)
    }

    /// Помечает только что начатую операцию: её начала автоподмена.
    pub(crate) fn mark_auto(&mut self, run_id: u64, auto: bool) {
        if self.status.run_id == run_id {
            self.status.auto = auto;
        }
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
        self.status.hits_found = 0;
        true
    }

    pub fn set_selection(&mut self, run_id: u64, hits: Vec<Hit>, awg: AwgParams) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.selected_hit = hits.first().cloned();
        // Последний прогон мог победить не он: счёт — от того же, что и находки.
        self.status.hits_found = hits.len() as u32;
        self.status.hits = hits;
        self.status.hits.truncate(GET_WARP_KEEP_HITS);
        self.status.selected_awg = Some(awg);
        true
    }

    /// Запись туннеля принята, сервер `hit` проверяется.
    pub fn set_written(&mut self, run_id: u64, hit: &Hit, result: ApplyResult) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.selected_hit = Some(hit.clone());
        self.status.result = Some(result);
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
        err: &FreeVpnError,
        message: &str,
        fallback_hit: Option<Hit>,
        now_unix: i64,
    ) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.set_error(failed_stage, err, message, now_unix);
        self.status.fallback_hit = fallback_hit;
        true
    }

    fn set_error(
        &mut self,
        failed_stage: GetWarpStage,
        err: &FreeVpnError,
        message: &str,
        now_unix: i64,
    ) {
        self.status.running = false;
        self.status.stage = match err {
            FreeVpnError::OutcomeUnknown(_) => GetWarpStage::Unknown,
            _ => GetWarpStage::Failed,
        };
        self.status.failed_stage = Some(failed_stage);
        self.status.finished_at_unix = now_unix;
        self.status.error_code = err.code().to_owned();
        self.status.error = bound_scan_error(message);
    }

    /// После отмены выяснилось, что исход отправленной записи неизвестен: `cancelled` обещал бы
    /// нетронутый туннель.
    pub fn set_late_unknown(
        &mut self,
        run_id: u64,
        failed_stage: GetWarpStage,
        err: &FreeVpnError,
        message: &str,
        now_unix: i64,
    ) -> bool {
        if self.status.run_id != run_id {
            return false;
        }
        self.set_error(failed_stage, err, message, now_unix);
        self.status.aborted = false;
        true
    }

    pub fn stop_for_run(&mut self, run_id: u64, now_unix: i64) -> bool {
        self.finish_cancelled(run_id, now_unix)
    }

    /// Фиксирует созданный в ядре туннель, если `POST /tunnels` успел завершиться после отмены
    /// стадии `create`: итог становится `done` с этим туннелем (без противоречия `cancelled` + туннель).
    /// Отменён перебор серверов — туннель уже был в `result`: меняется только его сервер.
    pub fn set_late_result(
        &mut self,
        run_id: u64,
        hit: &Hit,
        result: ApplyResult,
        now_unix: i64,
    ) -> bool {
        if self.status.run_id != run_id {
            return false;
        }
        self.status.selected_hit = Some(hit.clone());
        if let Some(written) = &mut self.status.result {
            written.name = result.name;
            written.endpoint = result.endpoint;
            return true;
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
}

/// Проверяет входные поля `POST /api/m/freevpn/get-warp/start` до запуска фоновой задачи.
pub fn validate_get_warp_request(
    req: &GetWarpRequest,
) -> Result<Option<(String, Vec<String>)>, FreeVpnError> {
    let _ = validate_scan_common_inputs(&req.endpoints, req.timeout_ms, &req.ifname)?;
    let api_route = fetch::validate_interface_route(&req.api_ifname, &req.api_dns)
        .map_err(FreeVpnError::InvalidInput)?;
    let _ = warp::normalize_relay_base_url(&req.relay_url)?;
    if !req.address_v4.trim().is_empty() {
        let _ = warp::normalize_tunnel_ipv4(&req.address_v4)?;
    }
    if let Some(colos) = &req.exclude_colos {
        warp::validate_exclude_colos(colos.clone())?;
    }
    if !req.target_id.is_empty() {
        runtime::tunnel_id(&req.target_id)?;
        if !req.name.is_empty()
            || !req.address_v4.is_empty()
            || req.reuse_account.is_some()
            || !req.relay_url.is_empty()
        {
            return Err(FreeVpnError::InvalidInput(
                "name, addressV4, reuseAccount и relayUrl не сочетаются с targetId: они для нового туннеля"
                    .to_owned(),
            ));
        }
    }
    let trimmed_name = req.name.trim();
    if warp::has_control_bytes(&req.name) || trimmed_name.len() > 64 {
        return Err(FreeVpnError::InvalidInput(
            "некорректное имя туннеля WARP".to_owned(),
        ));
    }
    Ok(api_route)
}

/// Собирает фильтры поиска сервера для «Получить WARP» (adaptive=true); `saved_colos` —
/// пропускаемые площадки из настроек, действуют, если запрос своих не назвал.
pub fn build_get_warp_filters(req: &GetWarpRequest, saved_colos: &[String]) -> Filters {
    let exclude_colos = req
        .exclude_colos
        .clone()
        .unwrap_or_else(|| saved_colos.to_vec());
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
#[derive(Default, Clone)]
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
        let refs: Vec<&str> = self.items.iter().map(String::as_str).collect();
        redact_secrets_list(raw, &refs)
    }
}

impl Drop for SecretScrubber {
    fn drop(&mut self) {
        for s in &mut self.items {
            s.zeroize();
        }
    }
}

/// Операция автоподмены: чем искать и кому сказать итог.
pub(crate) struct AutoTask {
    pub run: AutoRun,
    /// Туннель, каким он был до операции: у «переехавшего» прежний сервер работает, а запись, которую ядро
    /// не применило, его не сменила (B67).
    pub before: Option<Before>,
    /// Последний сервер, который операция поставила.
    pub written: Option<String>,
    /// Отпечаток маскировки туннеля: до операции, а потом — той, что поставила она.
    pub mask: String,
    /// Ядро не применило запись нашего сервера: туннель стоит на прежнем, возвращать нечего менять.
    pub stale: bool,
    pub done: oneshot::Sender<AutoEnd>,
}

/// Туннель и всё, что модуль о нём помнит.
pub(crate) struct Before {
    pub tunnel: Tunnel,
    pub place: Option<Place>,
    pub mask: Option<String>,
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
    pub auto: Option<AutoTask>,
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

    let mut found = MaskSearch::default();
    let outcome = run_get_warp_pipeline(&mut args, &mut scrubber, &mut found).await;
    let outcome = bring_back(&mut args, outcome).await;
    let auto = args.auto.take().map(|task| {
        let end = match &outcome {
            StepOutcome::Done(_) => AutoEnd { ended: Ended::Swapped, ..AutoEnd::cancelled() },
            StepOutcome::Cancelled => AutoEnd::cancelled(),
            StepOutcome::Failed(_, e) => AutoEnd::failed(e),
        };
        (task.done, end)
    });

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
            let (what, news) = if auto.is_some() {
                let news = args.st.auto().book.is_news(&args.req.target_id, err.code());
                ("автоподмена сервера", news)
            } else {
                ("операция «Получить WARP»", true)
            };
            if news {
                log::warn(format_args!("{what} завершилась ошибкой на этапе {stage:?}: {safe_msg}"));
            }
            let won = found.winner();
            // Запасной сервер предлагают человеку: сама автоподмена в пропускаемый город не уходит.
            let mut fallback =
                won.fallback.clone().filter(|_| won.hits.is_empty() && auto.is_none());
            // Подключение через запасной сервер — новый запуск с настройками: без этой маскировки
            // сервер мог бы и не ответить.
            if fallback.is_some()
                && let Err(e) = save_picked_mask(&args.st, &found).await
            {
                log::warn(format_args!("маскировка запасного сервера не сохранена: {e}"));
                fallback = None;
            }
            args.runtime.update_get_warp(|gw| {
                gw.finish_failed(args.run_id, stage, &err, &safe_msg, fallback, unix_now());
                gw.status().clone()
            })
        }
    };

    args.runtime.release_get_warp_slot(args.run_id);
    if let Some((done, end)) = auto {
        let _ = done.send(end);
    }
    args.st.publish("get_warp_finished").await;
    if args.st.should_publish_streams() {
        args.st.publish_get_warp_stream(&final_status).await;
    }
}

/// Сохраняет в настройках победившую маскировку, если её нашёл подбор (AWG 3.0/3.1 — нынешние);
/// `None` — победила исходная, сохранять нечего.
async fn save_picked_mask(
    st: &St,
    found: &MaskSearch,
) -> Result<Option<AwgParams>, FreeVpnError> {
    let Some(picked) = found.picked().cloned() else {
        return Ok(None);
    };
    let saved = {
        let _op_lock = st.op_lock.lock().await;
        st.update(move |d| {
            let merged = merge_preserved_awg3(picked, &d.config.awg);
            let valid = validate_awg_params(merged)?;
            Ok(d.set_awg(valid))
        })
        .await?
    };
    st.publish("config_saved").await;
    Ok(Some(saved))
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

/// Сервер «переехал», но работал, а найденные туннелю не ответили: связь важнее города — туннелю
/// возвращается прежний, а исход операции остаётся. Так же, если ядро записанный сервер не применило:
/// туннель стоит на прежнем, а проверка у ждущей правки молчит, пока запись не станет равна ему.
/// Отменённая операция возвращает его, только если автоподмену выключили: иначе туннель починит
/// следующая серия провалов.
async fn bring_back(args: &mut GetWarpTaskArgs, outcome: StepOutcome) -> StepOutcome {
    let Some(task) = &mut args.auto else {
        return outcome;
    };
    // «Переехавший» сервер работал; не применённая ядром запись не работает ни у кого.
    let moved = task.run.cause == Some(CheckCause::SkippedPlace);
    if !(moved || task.stale) {
        return outcome;
    }
    let (Some(before), Some(from)) = (task.before.take(), task.written.take()) else {
        return outcome;
    };
    let cancelled = match &outcome {
        StepOutcome::Done(_)
        | StepOutcome::Failed(_, FreeVpnError::OutcomeUnknown(_) | FreeVpnError::TunnelGone(_)) => {
            return outcome;
        }
        StepOutcome::Failed(..) => false,
        StepOutcome::Cancelled => {
            let off = args.st.data().autoswap_off.contains(&args.req.target_id);
            if !off || args.runtime.is_create_in_flight() {
                return outcome;
            }
            true
        }
    };
    let mask = std::mem::take(&mut task.mask);
    let guard = args.runtime.mark_create_in_flight();
    let (tx, rx) = oneshot::channel();
    let st = args.st.clone();
    args.runtime.spawn_bg_task(async move {
        let _guard = guard;
        if let Err(e) = api::return_server(&st, &before, &from, &mask).await {
            log::warn(format_args!("прежний сервер туннеля {} не возвращён: {e}", before.tunnel.id));
        }
        let _ = tx.send(());
    });
    if cancelled {
        return outcome;
    }
    tokio::select! {
        biased;
        _ = args.cancel_rx.wait_for(|c| *c) => StepOutcome::Cancelled,
        _ = rx => outcome,
    }
}

/// Туннель, у которого операция меняет сервер.
struct SwapTarget {
    mode: TargetMode,
    /// Нынешний сервер: адрес из карточки и действующий адрес ядра (в карточке может стоять имя).
    endpoints: Vec<String>,
    /// Маскировка самого туннеля.
    awg: AwgParams,
}

fn swap_target(
    snapshot: &SnapshotDir,
    id: &str,
    owned: &[String],
) -> Result<SwapTarget, FreeVpnError> {
    let tun = snapshot
        .tunnels()
        .iter()
        .find(|t| t.id == id)
        .ok_or_else(|| FreeVpnError::TunnelGone(format!("туннель {id} не найден")))?;
    warp::check_owned_warp_target_exact(tun, tun.mode, id, owned)?;
    let mut endpoints = vec![tun.endpoint.clone()];
    let raw = snapshot.raw_tunnel(tun.mode, id);
    if let Some(actual) = raw.as_ref().and_then(|t| t.endpoint) {
        endpoints.push(actual.to_string());
    }
    // Имя и IPv6 движок не разбирает и отказал бы целиком.
    endpoints.retain(|ep| warp::valid_ipv4_endpoint(ep).is_ok());
    endpoints.dedup();
    Ok(SwapTarget {
        mode: tun.mode,
        endpoints,
        awg: raw.map(|t| runtime::warp_awg_from_proto(&t.interface.awg)).unwrap_or_default(),
    })
}

async fn run_get_warp_pipeline(
    args: &mut GetWarpTaskArgs,
    scrubber: &mut SecretScrubber,
    found: &mut MaskSearch,
) -> StepOutcome {
    let st = args.st.clone();
    let runtime = args.runtime.clone();
    let run_id = args.run_id;
    let auto = args.auto.as_ref().map(|task| task.run.clone());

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
    let mut target = if args.req.target_id.is_empty() {
        None
    } else {
        match swap_target(&snapshot, &args.req.target_id, &data.owned) {
            Ok(t) => Some(t),
            Err(e) => return StepOutcome::Failed(GetWarpStage::Account, e),
        }
    };
    let id = &args.req.target_id;
    if let (Some(task), Some(t)) = (&mut args.auto, &target)
        && let Some(tunnel) = snapshot.raw_tunnel(t.mode, id)
    {
        task.mask = runtime::mask_print(&tunnel.interface.awg);
        task.before = Some(Before {
            place: data.place_of(id, &tunnel.peer.endpoint).cloned(),
            mask: data.masks.get(id).cloned(),
            tunnel,
        });
    }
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

    if data.account.is_none() && auto.is_none() {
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
    let picked = if let Some(run) = &auto {
        let target_id = &args.req.target_id;
        let plan = plan_auto_scan_account(&data, snapshot.tunnels(), outer_warp.as_ref(), target_id);
        // Связь есть, а ключа, кроме туннельного, нет: такой поиск её рвёт, и за обрыв он один (B68).
        let link = matches!(run.cause, Some(CheckCause::SkippedPlace | CheckCause::NotWarp));
        plan.and_then(|(acct, own)| {
            if st.auto().book.key_turn(target_id, own, link) {
                return Ok(Some(acct));
            }
            Err(FreeVpnError::KeyInUse {
                message: "свободного ключа нет, а ключом самого туннеля за этот обрыв уже искали: \
                          такой поиск рвёт связь"
                    .to_owned(),
                tunnels: Vec::new(),
            })
        })
    } else {
        resolve_or_register_scan_account_cancellable(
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
    };
    let scan_account = match picked {
        Ok(None) => return StepOutcome::Cancelled,
        Ok(Some(acct)) => acct,
        Err(e) => return StepOutcome::Failed(GetWarpStage::Account, e),
    };
    scrubber.push_account(&scan_account);
    runtime.set_get_warp_active_key(run_id, Some(scan_account.public_key.clone()));

    if *args.cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }

    // ── Стадия 2: поиск рабочего сервера (без пропускаемых площадок и нынешнего сервера) ──
    publish_stage(&runtime, &st, run_id, GetWarpStage::Search).await;

    let own_awg = target.as_ref().filter(|_| auto.is_some()).map(|t| t.awg.clone());
    let mut filters = build_get_warp_filters(&args.req, &data.config.exclude_colos);
    if let Some(run) = &auto {
        filters.adaptive = run.search.masking();
        if let Some(t) = &mut target {
            t.endpoints.extend(run.tried.iter().cloned());
            t.endpoints.sort_unstable();
            t.endpoints.dedup();
        }
    }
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
        exclude_endpoints: target.as_ref().map_or(&[], |t| t.endpoints.as_slice()),
        used_ipv4: snapshot.used_ipv4(),
        salt: args.salt,
        emit_rejects: true,
    };
    let search_with = |awg: &AwgParams| {
        let awg = warp::resolve_awg_for_conf(awg, None, Protocol::Awg)?;
        let params = build_scan_params_for_route(&scan_req, &scan_account, &awg, &build_ctx)?;
        Ok::<_, FreeVpnError>((awg, params))
    };
    // С этой маскировкой идёт поиск, её же получит туннель. Автоподмена чинит туннель, а не меняет
    // его настройки: начинает с его собственной. Её движок не принимает — это то же, что «с ней не
    // ответил ни один»: сразу наборы подбора, и туннель получает сработавший.
    let mut unfit = false;
    let (base_awg, params) = match (search_with(own_awg.as_ref().unwrap_or(&data.config.awg)), &own_awg) {
        (Ok(ready), _) => ready,
        (Err(e), None) => return StepOutcome::Failed(GetWarpStage::Search, e),
        (Err(_), Some(own)) => {
            unfit = true;
            let set = AwgParams::default();
            match search_with(&merge_preserved_awg3(set.clone(), own)).or_else(|_| search_with(&set)) {
                Ok(ready) => ready,
                Err(e) => return StepOutcome::Failed(GetWarpStage::Search, e),
            }
        }
    };
    filters.adaptive |= unfit;

    let mut last_pub = Instant::now()
        .checked_sub(STREAM_PROGRESS_THROTTLE)
        .unwrap_or_else(Instant::now);
    let step0_deadline = Instant::now()
        + Duration::from_millis(u64::from(params.deadline_ms))
        + HARD_DEADLINE_GRACE;

    found.begin(Some(base_awg.clone()));
    let step0_res = run_get_warp_scan_step(
        &runtime,
        &st,
        &args.binary,
        run_id,
        &params,
        &mut args.cancel_rx,
        step0_deadline,
        &mut last_pub,
        found,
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

    // ── Стадия 3: адаптивный подбор маскировки (если с нынешней серверы почти не отвечают) ──
    let nested = outer_warp.as_ref().is_some_and(|t| t.is_warp);
    let budget_ms = adaptive_budget_ms(&filters, nested);
    let mut ran_masking = false;

    if !found.current().is_convincing() && budget_ms > 0 {
        let mut planner = AdaptivePlanner::new(&base_awg, budget_ms);
        if !planner.is_empty() {
            ran_masking = true;
            publish_stage(&runtime, &st, run_id, GetWarpStage::Masking).await;
            loop {
                if *args.cancel_rx.borrow() {
                    return StepOutcome::Cancelled;
                }
                let trial = match planner.next_trial(&params) {
                    Ok(Some(t)) => t,
                    Ok(None) => break,
                    Err(e) => return StepOutcome::Failed(GetWarpStage::Masking, e),
                };
                let snap = runtime.update_get_warp(|gw| {
                    gw.set_mask_progress(run_id, (trial.index as u32) + 1, trial.total as u32);
                    gw.status().clone()
                });
                if st.should_publish_streams() {
                    st.publish_get_warp_stream(&snap).await;
                }

                found.begin(Some(trial.candidate));
                let step_res = run_get_warp_scan_step(
                    &runtime,
                    &st,
                    &args.binary,
                    run_id,
                    &trial.params,
                    &mut args.cancel_rx,
                    trial.hard_deadline,
                    &mut last_pub,
                    found,
                )
                .await;
                match step_res {
                    Ok(ProcessOutcome::Cancelled) => return StepOutcome::Cancelled,
                    Ok(ProcessOutcome::Completed) => {
                        if found.current().is_convincing() {
                            break;
                        }
                    }
                    Err(e) => {
                        if planner.budget_expired() && !*args.cancel_rx.borrow() {
                            break;
                        }
                        if !found.winner().hits.is_empty() {
                            // Подбор не удался, но сервер уже есть.
                            log::warn(format_args!("подбор маскировки прерван: {e}"));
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
    let hits = found.winner().hits.clone();
    if hits.is_empty() {
        let failed_stage = if ran_masking {
            GetWarpStage::Masking
        } else {
            GetWarpStage::Search
        };
        return StepOutcome::Failed(
            failed_stage,
            FreeVpnError::NoWorkingAttempt("подходящий сервер WARP не найден".to_owned()),
        );
    }
    let candidates: Vec<Hit> = hits.iter().take(CONNECT_ATTEMPTS).cloned().collect();

    // Маскировку, которую нашёл подбор, получает и туннель. Найденная автоподменой — только он:
    // общие настройки меняет человек. Своя подошла — в записи её нет, туннель остаётся при ней.
    let (selected_awg, put_awg) = if auto.is_some() {
        let picked = found.picked().cloned().or_else(|| unfit.then(|| base_awg.clone()));
        let picked = picked.map(|p| validate_awg_params(merge_preserved_awg3(p, &base_awg)));
        match picked.transpose() {
            Ok(picked) => (picked.clone().unwrap_or(base_awg), picked),
            Err(e) => return StepOutcome::Failed(GetWarpStage::Masking, e),
        }
    } else {
        match save_picked_mask(&st, found).await {
            Ok(picked) => {
                let awg = picked.unwrap_or(base_awg);
                (awg.clone(), Some(awg))
            }
            Err(e) => return StepOutcome::Failed(GetWarpStage::Masking, e),
        }
    };

    runtime.update_get_warp(|gw| {
        gw.set_selection(run_id, hits, selected_awg.clone());
    });

    if *args.cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }

    // ── Стадия 4: смена сервера у туннеля `targetId` либо создание включённого туннеля. Сервер, с
    // которым туннель не соединился, сменяет следующая находка — у того же туннеля ──
    let (stage, mode) = match &target {
        Some(t) => (GetWarpStage::Swap, t.mode),
        None => (GetWarpStage::Create, args.req.mode),
    };
    publish_stage(&runtime, &st, run_id, stage).await;
    let mut written: Option<ApplyResult> = None;
    for hit in candidates {
        // Подписка — до записи: событие, пришедшее раньше её ответа, не теряется.
        let mut changes = st.tunnel_changes();
        let target_id = written
            .as_ref()
            .map_or(args.req.target_id.as_str(), |w| w.tunnel_id.as_str());
        let outcome = if target_id.is_empty() {
            create_warp_tunnel_stage(
                &runtime,
                &st,
                run_id,
                &args.req,
                effective_api_route.clone(),
                &hit,
                &selected_awg,
                scrubber.clone(),
                &mut args.cancel_rx,
            )
            .await
        } else {
            let req = ApplyRequest {
                action: "swap".to_owned(),
                endpoint: hit.endpoint.clone(),
                colo: hit.colo.clone(),
                mode,
                target_id: target_id.to_owned(),
                name: String::new(),
                address_v4: String::new(),
                protocol: if put_awg.is_some() { "awg".to_owned() } else { String::new() },
                awg: put_awg.clone(),
                reuse_account: false,
            };
            let st_put = st.clone();
            let by = SwapBy::GetWarp {
                cancel: args.cancel_rx.clone(),
                ping_ms: hit.ping_ms,
                step: match (&target, &written) {
                    (None, _) => SwapStep::Created,
                    (_, None) => SwapStep::First,
                    (_, Some(_)) => SwapStep::Next,
                },
                auto: args.auto.as_ref().map(|task| AutoPut {
                    cause: task.run.cause,
                    moved_to: task.run.moved_to.clone(),
                    mask: task.mask.clone(),
                }),
            };
            write_tunnel_stage(
                &runtime,
                &st,
                run_id,
                stage,
                &hit,
                async move { api::warp_swap_unified(&st_put, req, by).await },
                scrubber.clone(),
                &mut args.cancel_rx,
            )
            .await
        };
        let StepOutcome::Done(mut result) = outcome else {
            return outcome;
        };
        if let Some(task) = &mut args.auto {
            task.written = Some(result.endpoint.clone());
            if let Some(awg) = &put_awg {
                let awg = runtime::proto_awg_from_warp(awg, Some(Protocol::Awg));
                task.mask = runtime::mask_print(&awg);
            }
        }
        // Смена сервера о создании не знает: это из первой записи.
        if let Some(first) = written.take() {
            result.account_reused = first.account_reused;
            result.warnings = first.warnings;
            result.before.enabled = first.before.enabled;
        }
        let snap = runtime.update_get_warp(|gw| {
            gw.set_written(run_id, &hit, result.clone());
            gw.status().clone()
        });
        st.publish("get_warp_stage").await;
        if st.should_publish_streams() {
            st.publish_get_warp_stream(&snap).await;
        }
        match await_connection(&st, &result, &mut changes, &mut args.cancel_rx).await {
            Ok(Connection::Up) => return StepOutcome::Done(result),
            Ok(Connection::Cancelled) => return StepOutcome::Cancelled,
            // Автоподмена повторяет поиск, пока туннель лежит: о неудаче говорит строка об операции.
            Ok(Connection::Silent) if auto.is_some() => {}
            Ok(Connection::NotApplied(why)) => {
                if let Some(task) = &mut args.auto {
                    task.stale = true;
                }
                return StepOutcome::Failed(stage, FreeVpnError::TunnelError(why));
            }
            Ok(Connection::Silent) => log::warn(format_args!(
                "туннель {} не подключился к серверу {}",
                result.tunnel_id, result.endpoint
            )),
            Err(e) => return StepOutcome::Failed(stage, e),
        }
        written = Some(result);
    }
    StepOutcome::Failed(
        stage,
        FreeVpnError::NotConnected(
            "серверы нашлись, но туннель ни к одному не подключился".to_owned(),
        ),
    )
}

/// Чем кончилась проверка сервера после записи туннеля.
enum Connection {
    Up,
    Silent,
    /// Ядро не применило запись за срок; текст — для пользователя.
    NotApplied(String),
    /// Операцию отменили, либо туннелем занялся пользователь.
    Cancelled,
}

/// Ждёт связи туннеля с только что записанным сервером: перечитывает его по `tunnel.changed`, а
/// по сроку — ещё раз (у kernel события о рукопожатии нет). Опроса нет. Срок связи идёт с чтения,
/// где ядро уже на новом адресе: применение записи сервера не касается.
async fn await_connection(
    st: &St,
    written: &ApplyResult,
    changes: &mut watch::Receiver<()>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<Connection, FreeVpnError> {
    let mut deadline = Instant::now() + st.waits.apply;
    let mut applied = false;
    let mut last = false;
    loop {
        let read = tokio::select! {
            biased;
            _ = cancel_rx.wait_for(|c| *c) => return Ok(Connection::Cancelled),
            r = st.core.tunnels() => r,
        };
        match read {
            Ok(tunnels) => match look(&tunnels, written, last)? {
                Seen::Connected => return Ok(Connection::Up),
                Seen::Taken => {
                    log::warn(format_args!(
                        "туннель {} изменён или выключен во время «Получить WARP»: операция закончена",
                        written.tunnel_id
                    ));
                    return Ok(Connection::Cancelled);
                }
                Seen::Applied if !applied => {
                    applied = true;
                    last = false;
                    deadline = Instant::now() + st.waits.connect;
                }
                Seen::Applied | Seen::Pending => {}
            },
            Err(e) if last => return Err(FreeVpnError::TunnelsUnavailable(e.to_string())),
            // Решит чтение по следующему событию или по сроку.
            Err(_) => {}
        }
        if last && applied {
            return Ok(Connection::Silent);
        }
        if last {
            return Ok(Connection::NotApplied(format!(
                "Роутер не применил настройки за {} с",
                st.waits.apply.as_secs()
            )));
        }
        tokio::select! {
            biased;
            _ = cancel_rx.wait_for(|c| *c) => return Ok(Connection::Cancelled),
            () = tokio::time::sleep_until(deadline) => last = true,
            Ok(()) = changes.changed() => {}
        }
    }
}

/// Туннель после записи `written`, как его показывает ядро.
enum Seen {
    /// Запись ещё не применена.
    Pending,
    /// Ядро на новом адресе, рукопожатия нет.
    Applied,
    Connected,
    /// Туннелем занялся пользователь: в записи другой сервер, либо включённый туннель выключен.
    Taken,
}

/// Связь доказывает рукопожатие, которого до записи не было, при ядре уже на новом адресе: до
/// применения рукопожатие — прежнего сервера. `state` не спрашивается: `running` у nativewg ставит
/// NDMS через несколько секунд после рукопожатия (стенд KN-1810, NDMS 5.2.2), и работающий туннель
/// казался бы молчащим.
///
/// Ошибка ядра кончает операцию сразу. Кроме двух: прежняя причина (правка её, может быть, снимет) и
/// «NDMS не отвечает» (это не о туннеле) — ошибки, лишь если пережили срок (`last`).
///
/// У выключенного до операции туннеля связи не бывает — ждать нечего.
fn look(tunnels: &[Tunnel], written: &ApplyResult, last: bool) -> Result<Seen, FreeVpnError> {
    let id = &written.tunnel_id;
    let before = &written.before;
    let t = tunnels
        .iter()
        .find(|t| t.id.to_string() == *id)
        .ok_or_else(|| FreeVpnError::TunnelGone(format!("туннель {id} не найден")))?;
    // Запись ложится в хранилище ядра до его ответа: другой адрес — уже не наш.
    if t.peer.endpoint != written.endpoint || (before.enabled && !t.enabled) {
        return Ok(Seen::Taken);
    }
    if !t.enabled {
        return Ok(Seen::Connected);
    }
    let failed = t.state == TunnelState::Error;
    let passing = t.reason == before.reason || t.reason.as_deref() == Some(NDMS_SILENT);
    let error = || FreeVpnError::TunnelError(t.reason.clone().unwrap_or_default());
    if failed && !passing {
        return Err(error());
    }
    let moved = written
        .endpoint
        .parse::<SocketAddr>()
        .is_ok_and(|ep| t.endpoint == Some(ep));
    if moved && t.handshake.is_some() && t.handshake != before.handshake {
        return Ok(Seen::Connected);
    }
    if failed && last {
        return Err(error());
    }
    Ok(if moved { Seen::Applied } else { Seen::Pending })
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
    let st_check = st.clone();
    let st_c = st.clone();
    let relay_c = relay_url.to_owned();
    let route_c = api_route;
    let rx = runtime.start_or_join_registration(
        InFlightRegKind::Primary,
        move || {
            st_check
                .data()
                .account
                .filter(|a| !a.private_key.trim().is_empty() && !a.public_key.trim().is_empty())
        },
        move || async move {
            let secret = warp_http::random_secret_bytes()?;
            let reg_res = warp_http::register_persisted_slot(
                &st_c.fetch,
                &st_c.store,
                &relay_c,
                secret,
                unix_now(),
                route_c.clone(),
            )
            .await;
            if !st_c.data().pending_retire.is_empty() {
                st_c.wake_retire(route_c.clone());
            }
            let acct = reg_res?;
            let to_store = acct.clone();
            let saved = {
                let _op_lock = st_c.op_lock.lock().await;
                st_c.update(move |d| {
                    if d.account.is_some() {
                        return Ok(false);
                    }
                    d.pending_register = None;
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
                    retire_pending_register_and_clear(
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
                    retire_pending_register_and_clear(
                        &st_c,
                        &acct,
                        route_c,
                        "несохранённая основная регистрация WARP",
                    )
                    .await;
                    Err(err)
                }
            }
        },
    );
    await_in_flight_reg(rx, Some(cancel_rx)).await
}

/// Выполняет один шаг `awgm-warpscout` для стадии `Search` или `Masking`, собирая
/// дедуплицированные и отсортированные `hits` и публикуя ход в поток при наличии зрителей.
#[allow(clippy::too_many_arguments)]
async fn run_get_warp_scan_step(
    runtime: &ScannerRuntime,
    st: &St,
    binary: &Path,
    run_id: u64,
    params: &ScanParams,
    cancel_rx: &mut watch::Receiver<bool>,
    hard_deadline: Instant,
    last_pub: &mut Instant,
    found: &mut MaskSearch,
) -> Result<ProcessOutcome, FreeVpnError> {
    let (pub_tx, mut pub_rx) = tokio::sync::mpsc::unbounded_channel::<GetWarpStatus>();
    let st_pub = st.clone();
    let pub_task = tokio::spawn(async move {
        while let Some(snap) = pub_rx.recv().await {
            if st_pub.should_publish_streams() {
                st_pub.publish_get_warp_stream(&snap).await;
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
            found.on_event(&ev, params);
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
                "hit" => is_immediate = true,
                "reject" => return,
                "done" => {
                    cur_done = ev.scanned;
                    is_immediate = true;
                }
                _ => {}
            }
            let snap = runtime.update_get_warp(|gw| {
                gw.set_scan_progress(run_id, cur_done, cur_total, found.current().hits.len() as u32);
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

/// Стадия 4 получения: создание включённого туннеля общим путём `api::warp_create_unified`.
#[allow(clippy::too_many_arguments)]
async fn create_warp_tunnel_stage(
    runtime: &ScannerRuntime,
    st: &St,
    run_id: u64,
    req: &GetWarpRequest,
    api_route: Option<(String, Vec<String>)>,
    best_hit: &Hit,
    selected_awg: &AwgParams,
    scrubber: SecretScrubber,
    cancel_rx: &mut watch::Receiver<bool>,
) -> StepOutcome {
    if *cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }
    let apply_req = ApplyRequest {
        action: "create".to_owned(),
        endpoint: best_hit.endpoint.clone(),
        colo: best_hit.colo.clone(),
        mode: req.mode,
        target_id: String::new(),
        name: req.name.clone(),
        address_v4: req.address_v4.clone(),
        protocol: "awg".to_owned(),
        awg: Some(selected_awg.clone()),
        reuse_account: req.reuse_account.unwrap_or(false),
    };
    let opts = WarpCreateOptions {
        req: apply_req,
        explicit_route: api_route,
        relay_url: req.relay_url.clone(),
        now: unix_now(),
        reuse_account: req.reuse_account,
        hold_op_lock: false,
        cancel_rx: Some(cancel_rx.clone()),
    };
    let st_post = st.clone();
    write_tunnel_stage(
        runtime,
        st,
        run_id,
        GetWarpStage::Create,
        best_hit,
        async move { api::warp_create_unified(&st_post, opts).await },
        scrubber,
        cancel_rx,
    )
    .await
}

/// Выполняет запись туннеля в ядро (стадии `create` и `swap`) в отслеживаемой фоновой задаче под
/// `in_flight_guard`. `stop_get_warp` не блокируется на ответе ядра (в это время новые мутации
/// отклоняются `409 scanner_busy` через `in_flight_creates > 0`); если ядро запись всё же приняло,
/// `set_late_result` переводит итог в `done`, поздняя ошибка уходит в журнал.
#[allow(clippy::too_many_arguments)]
async fn write_tunnel_stage(
    runtime: &ScannerRuntime,
    st: &St,
    run_id: u64,
    stage: GetWarpStage,
    hit: &Hit,
    write: impl Future<Output = Result<Option<ApplyResult>, FreeVpnError>> + Send + 'static,
    scrubber: SecretScrubber,
    cancel_rx: &mut watch::Receiver<bool>,
) -> StepOutcome {
    let in_flight_guard = runtime.mark_create_in_flight();
    let (res_tx, mut res_rx) = oneshot::channel::<Result<Option<ApplyResult>, FreeVpnError>>();
    let st_bg = st.clone();
    let runtime_bg = runtime.clone();
    let hit = hit.clone();
    runtime.spawn_bg_task(async move {
        let _in_flight_guard = in_flight_guard;
        let Err(late) = res_tx.send(write.await) else {
            return;
        };
        match late {
            Ok(None) => return,
            Ok(Some(result)) => {
                runtime_bg.update_get_warp(|gw| gw.set_late_result(run_id, &hit, result, unix_now()));
            }
            Err(err) => {
                let msg = scrubber.redact(&err.to_string());
                log::warn(format_args!(
                    "операция «Получить WARP» отменена на этапе {stage:?}, запись туннеля кончилась ошибкой: {msg}"
                ));
                if !matches!(err, FreeVpnError::OutcomeUnknown(_)) {
                    return;
                }
                runtime_bg.update_get_warp(|gw| {
                    gw.set_late_unknown(run_id, stage, &err, &msg, unix_now())
                });
            }
        }
        st_bg.publish("get_warp_finished").await;
        if st_bg.should_publish_streams() {
            let snap = runtime_bg.update_get_warp(|gw| gw.status().clone());
            st_bg.publish_get_warp_stream(&snap).await;
        }
    });

    let map_res = |r: Result<Option<ApplyResult>, FreeVpnError>| match r {
        Ok(Some(result)) => StepOutcome::Done(result),
        Err(err) => StepOutcome::Failed(stage, err),
        Ok(None) => StepOutcome::Cancelled,
    };
    loop {
        if *cancel_rx.borrow() {
            res_rx.close();
            return res_rx.try_recv().map(map_res).unwrap_or(StepOutcome::Cancelled);
        }
        tokio::select! {
            biased;
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() {
                    res_rx.close();
                    return res_rx.try_recv().map(map_res).unwrap_or(StepOutcome::Cancelled);
                }
            }
            received = &mut res_rx => {
                return received.map(map_res).unwrap_or(StepOutcome::Cancelled);
            }
        }
    }
}
