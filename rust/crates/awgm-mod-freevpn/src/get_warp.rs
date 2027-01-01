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
use awgm_proto::log;
use awgm_proto::tunnel::{NDMS_SILENT, Tunnel, TunnelState};
use serde::{Deserialize, Serialize};
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;
use zeroize::Zeroize;

use crate::api::{self, AutoPut, GetWarpPut, St, SwapBy, SwapStep, WarpCreateOptions};
use crate::autoswap::{AutoEnd, AutoRun, Ended, has_link};
use crate::data::{ModuleData, Place};
use crate::error::FreeVpnError;
use crate::fetch;
use crate::runtime::{self, SnapshotDir};
use crate::scan_route;
use crate::scanner::{
    ERR_SCANNER_UNAVAILABLE, Hit, MaskRun, MaskSearch, ScanBuildContext, ScanParams, ScanRequest,
    adaptive_budget_ms, bound_scan_error, build_scan_params_for_route, is_false,
    merge_preserved_awg3, plan_auto_scan_account, validate_scan_common_inputs,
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

mod coordinator;
mod task;
mod pipeline;
mod place;
mod proton;
mod stages;
mod faster;
use stages::{Connection, await_connection, create_warp_tunnel_stage, register_primary_account_cancellable, run_get_warp_scan_step, write_tunnel_stage};
use task::{SecretScrubber, StepOutcome, publish_stage, save_picked_mask, swap_target};
use pipeline::run_get_warp_pipeline;
use place::{Found, place_found};
use proton::run_proton_swap;
pub use coordinator::GetWarpCoordinator;
pub(crate) use task::{AutoTask, Before, GetWarpTaskArgs, Undo, execute_get_warp_task};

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

/// Этап словом — для журнала.
impl std::fmt::Display for GetWarpStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Idle => "ожидание",
            Self::Account => "учётная запись",
            Self::Search => "поиск сервера",
            Self::Masking => "подбор маскировки",
            Self::Create => "создание туннеля",
            Self::Swap => "смена сервера",
            Self::Done => "готово",
            Self::Cancelled => "отмена",
            Self::Failed => "ошибка",
            Self::Unknown => "исход неизвестен",
        })
    }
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
