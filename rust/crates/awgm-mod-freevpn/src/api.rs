//! HTTP API модуля за прокси ядра (`/api/m/freevpn/*`): служебный `/status`, состояние,
//! цели, аккаунты, конфигурация, `apply` через реальные `POST/PUT /tunnels` ядра, экспорт,
//! статистика и история. Ответы — голый JSON, ошибки — `{"code","message","details"?}`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_has_atomic = "64")]
use std::sync::atomic::AtomicU64;
use std::time::{SystemTime, UNIX_EPOCH};

use awgm_proto::core::Core;
use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::{HEADER_CORE_VERSION, VERSION};
use awgm_store::{StoreHandle, UpdateError};
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::FreeVpnError;
use crate::log;
use crate::persist::DiskData;
use crate::proton::{
    ProtonApplyRequest, ProtonAutopilotAttach, ProtonConnectRequest, ProtonImportRequest,
    PublicProtonAccount, ProtonService, ProtonSource, attach_proton_autopilot_profile,
};
use crate::runtime::{self, CoreWriteError, RecordingDir, UnavailableWarpApi};
use crate::scanner::{
    FindJunkApplyRequest, FindJunkRequest, FindJunkStatus, ScanRequest, ScanStatus,
};
use crate::scanner_exec::ScannerRuntime;
use crate::store::{
    ModuleData, PENDING_CREATE_PREFIX, PendingCreateAccount, PendingOpKind, PendingTunnelOp,
};
use crate::warp::{
    self, ApplyRequest, ApplyResult, FreeVpnConfig, ProfileStats, Protocol, ProviderKind,
    PublicWarpAccount, RegisterRequest, SwapEvent, SwapExecError, TargetMode,
    TunnelDirectory, WarpService,
};

pub const NAME: &str = "freevpn";
pub const RESOURCE_STATE: &str = "freevpn.state";
pub const RESOURCE_WATCH: &str = "freevpn.watch";
pub const STREAM_SCAN: &str = "freevpn.scan";
pub const STREAM_FIND_JUNK: &str = "freevpn.find_junk";
pub const STREAM_SWAP: &str = "freevpn.swap";
pub const STATUS_PATH: &str = "/api/m/freevpn/status";

#[derive(Clone)]
pub struct St {
    pub(crate) store: StoreHandle<DiskData>,
    pub(crate) core: Core,
    pub(crate) ready: Arc<AtomicBool>,
    pub(crate) shutdown: Arc<AtomicBool>,
    pub(crate) op_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) scanner: ScannerRuntime,
    pub(crate) viewers: Arc<StdMutex<Option<bool>>>,
}

impl St {
    pub fn new(store: StoreHandle<DiskData>, core: Core, ready: Arc<AtomicBool>) -> Self {
        Self::with_module_dir(store, core, ready, PathBuf::new())
    }

    pub fn with_module_dir(
        store: StoreHandle<DiskData>,
        core: Core,
        ready: Arc<AtomicBool>,
        module_dir: PathBuf,
    ) -> Self {
        Self::with_dirs(store, core, ready, module_dir, PathBuf::new())
    }

    pub fn with_dirs(
        store: StoreHandle<DiskData>,
        core: Core,
        ready: Arc<AtomicBool>,
        module_dir: PathBuf,
        run_dir: PathBuf,
    ) -> Self {
        Self {
            store,
            core,
            ready,
            shutdown: Arc::new(AtomicBool::new(false)),
            op_lock: Arc::new(tokio::sync::Mutex::new(())),
            scanner: ScannerRuntime::with_dirs(
                module_dir,
                run_dir,
                crate::scanner_exec::DEFAULT_KILL_GRACE,
            ),
            viewers: Arc::new(StdMutex::new(None)),
        }
    }

    pub fn set_viewers(&self, present: bool) {
        if let Ok(mut g) = self.viewers.lock() {
            *g = Some(present);
        }
    }

    pub fn should_publish_streams(&self) -> bool {
        self.viewers
            .lock()
            .map(|g| *g == Some(true))
            .unwrap_or(false)
    }

    /// Текущий нормализованный снимок данных модуля.
    pub fn data(&self) -> ModuleData {
        self.store.get().to_module()
    }

    /// Чистая мутация через `awgm-store::update`: при доменной ошибке или сбое диска
    /// состояние в памяти и файл не меняются; мутатор не выполняет I/O и не ждёт.
    pub async fn update<T, F>(&self, f: F) -> Result<T, FreeVpnError>
    where
        T: Send + 'static,
        F: FnOnce(&mut ModuleData) -> Result<T, FreeVpnError> + Send + 'static,
    {
        let slot: Arc<std::sync::Mutex<Option<T>>> = Arc::new(std::sync::Mutex::new(None));
        let slot_in = slot.clone();
        let res = self
            .store
            .update(move |disk| {
                let mut data = disk.to_module();
                let out = f(&mut data)?;
                *disk = DiskData::from_module(data);
                if let Ok(mut guard) = slot_in.lock() {
                    *guard = Some(out);
                }
                Ok(())
            })
            .await;
        match res {
            Ok(_) => slot
                .lock()
                .ok()
                .and_then(|mut g| g.take())
                .ok_or_else(|| FreeVpnError::Storage("результат мутации потерян".to_owned())),
            Err(UpdateError::Rejected(e)) => Err(e),
            Err(UpdateError::Io(e)) => Err(FreeVpnError::Storage(e.to_string())),
            Err(UpdateError::Closed) => Err(FreeVpnError::Storage("хранилище закрыто".to_owned())),
        }
    }

    pub async fn publish(&self, reason: &str) {
        runtime::publish_resource(&self.core, RESOURCE_STATE, reason).await;
    }

    pub async fn publish_watch(&self, reason: &str) {
        runtime::publish_resource(&self.core, RESOURCE_WATCH, reason).await;
    }
}

pub fn router(st: St) -> Router {
    Router::new()
        .route(STATUS_PATH, get(status))
        .route("/status", get(status))
        .route("/api/m/freevpn/state", get(state_get))
        .route("/api/m/freevpn/targets", get(targets_get))
        .route("/api/m/freevpn/account/register", post(account_register))
        .route("/api/m/freevpn/account/import", post(account_import))
        .route("/api/m/freevpn/account/license", post(account_license))
        .route("/api/m/freevpn/account/address", post(account_address))
        .route("/api/m/freevpn/account/delete", post(account_delete))
        .route("/api/m/freevpn/scan/start", post(scan_start))
        .route("/api/m/freevpn/scan/stop", post(scan_stop))
        .route("/api/m/freevpn/find-junk/start", post(find_junk_start))
        .route("/api/m/freevpn/find-junk/stop", post(find_junk_stop))
        .route("/api/m/freevpn/find-junk/apply", post(find_junk_apply))
        .route("/api/m/freevpn/apply", post(apply_post))
        .route("/api/m/freevpn/export", post(export_post))
        .route("/api/m/freevpn/config", post(config_post))
        .route("/api/m/freevpn/stats/reset", post(stats_reset))
        .route("/api/m/freevpn/history/clear", post(history_clear))
        .route("/api/m/freevpn/proton/connect", post(proton_connect))
        .route("/api/m/freevpn/proton/import", post(proton_import))
        .route("/api/m/freevpn/proton/refresh", post(proton_refresh))
        .route("/api/m/freevpn/proton/delete", post(proton_delete))
        .fallback(|| async { Fail::common(Code::NotFound, "нет такого пути") })
        .method_not_allowed_fallback(|| async {
            Fail::common(Code::MethodNotAllowed, "метод не поддерживается")
        })
        .layer(middleware::from_fn(same_version))
        .with_state(st)
}

/// Тело ошибки контракта (MODULES.md §0) со статусом.
pub struct Fail(StatusCode, ErrorBody);

impl Fail {
    pub fn common(code: Code, message: impl Into<String>) -> Fail {
        Fail(
            StatusCode::from_u16(code.status()).expect("статус Code годен"),
            ErrorBody::new(code, message),
        )
    }

    fn with_details(mut self, details: Value) -> Fail {
        self.1.details = Some(details);
        self
    }
}

impl From<FreeVpnError> for Fail {
    fn from(e: FreeVpnError) -> Self {
        let status = StatusCode::from_u16(e.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        Fail(
            status,
            ErrorBody {
                code: e.code().to_owned(),
                message: e.to_string(),
                details: None,
            },
        )
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

/// Версия ядра в заголовке прокси — только своя; нет заголовка — тоже несовпадение.
async fn same_version(req: Request, next: Next) -> Response {
    let got = req.headers().get(HEADER_CORE_VERSION).and_then(|v| v.to_str().ok());
    if got != Some(VERSION) {
        let msg = format!("версия ядра {}, модуля {VERSION}", got.unwrap_or("не указана"));
        return Fail::common(Code::VersionMismatch, msg).into_response();
    }
    next.run(req).await
}

fn require_ready(st: &St) -> Result<(), Fail> {
    if st.ready.load(Ordering::SeqCst) {
        return Ok(());
    }
    Err(
        Fail::common(Code::Unavailable, "модуль ещё не готов")
            .with_details(json!({"state": "starting"})),
    )
}

/// Тело запроса: отказ экстрактора axum — в форме контракта.
fn raw(b: Result<Bytes, BytesRejection>) -> Result<Bytes, Fail> {
    b.map_err(|e| match e.status() {
        StatusCode::PAYLOAD_TOO_LARGE => Fail::common(Code::BodyTooLarge, "тело запроса длиннее 2 МиБ"),
        _ => Fail::common(Code::InvalidBody, e.body_text()),
    })
}

fn parse_body<T: DeserializeOwned>(b: Result<Bytes, BytesRejection>) -> Result<T, Fail> {
    serde_json::from_slice(&raw(b)?).map_err(|e| Fail::common(Code::InvalidBody, e.to_string()))
}

fn parse_optional_body<T: DeserializeOwned + Default>(b: Result<Bytes, BytesRejection>) -> Result<T, Fail> {
    let bytes = raw(b)?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    serde_json::from_slice(&bytes).map_err(|e| Fail::common(Code::InvalidBody, e.to_string()))
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn salt_now() -> u64 {
    #[cfg(target_has_atomic = "64")]
    static SEQ: AtomicU64 = AtomicU64::new(1);
    #[cfg(not(target_has_atomic = "64"))]
    static SEQ: std::sync::Mutex<u64> = std::sync::Mutex::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    #[cfg(target_has_atomic = "64")]
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    #[cfg(not(target_has_atomic = "64"))]
    let seq = {
        let mut next = SEQ
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let current = *next;
        *next = current.wrapping_add(1);
        current
    };
    nanos.wrapping_mul(1_000_003).wrapping_add(seq)
}

#[derive(Serialize)]
struct StatusOut {
    module: &'static str,
    ready: bool,
}

async fn status(State(st): State<St>) -> Result<Json<StatusOut>, Fail> {
    require_ready(&st)?;
    Ok(Json(StatusOut {
        module: NAME,
        ready: true,
    }))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PublicTunnelAccount {
    tunnel_mode: TargetMode,
    tunnel_id: String,
    account: PublicWarpAccount,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StateOut {
    account: Option<PublicWarpAccount>,
    proton: Option<PublicProtonAccount>,
    tunnel_accounts: Vec<PublicTunnelAccount>,
    config: FreeVpnConfig,
    owned: Vec<String>,
    pending_ops: Vec<PendingTunnelOp>,
    history: Vec<SwapEvent>,
    stats: BTreeMap<String, ProfileStats>,
    scanner: ScanStatus,
    find_junk: FindJunkStatus,
    scanner_available: bool,
    fetch_available: bool,
    ready: bool,
}

async fn state_get(State(st): State<St>) -> Result<Json<StateOut>, Fail> {
    require_ready(&st)?;
    let data = st.data();
    let out = StateOut {
        account: data.account.as_ref().map(warp::WarpAccount::to_public),
        proton: data.proton.as_ref().map(crate::proton::ProtonAccount::to_public),
        tunnel_accounts: data
            .tunnel_accounts
            .iter()
            .map(|ta| PublicTunnelAccount {
                tunnel_mode: ta.tunnel_mode,
                tunnel_id: ta.tunnel_id.clone(),
                account: ta.account.to_public(),
            })
            .collect(),
        config: data.config.clone(),
        owned: data.owned.clone(),
        pending_ops: data.pending_ops.clone(),
        history: data.history.clone(),
        stats: data.stats.clone(),
        scanner: st.scanner.scan_status(),
        find_junk: st.scanner.find_junk_status(),
        scanner_available: st.scanner.is_available(),
        fetch_available: crate::transport::fetch_available(),
        ready: true,
    };
    Ok(Json(out))
}

async fn targets_get(State(st): State<St>) -> Result<Json<warp::TargetsSnapshot>, Fail> {
    require_ready(&st)?;
    let data = st.data();
    let snapshot = runtime::snapshot(&st.core, &data).await?;
    Ok(Json(warp::list_targets(&snapshot)?))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RegisterBody {
    #[serde(default)]
    force: bool,
    #[serde(default)]
    slot: String,
    #[serde(default)]
    relay_url: String,
    #[serde(default)]
    proxy_url: String,
    #[serde(default)]
    bypass_dpi: bool,
    #[serde(default, alias = "interface")]
    ifname: String,
    #[serde(default)]
    dns: Vec<String>,
}

fn check_primary_slot(slot: &str) -> Result<(), FreeVpnError> {
    let s = slot.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("primary") || s.eq_ignore_ascii_case("main") {
        Ok(())
    } else {
        Err(FreeVpnError::InvalidInput(
            "поддерживается только основной слот аккаунта".to_owned(),
        ))
    }
}

/// B17/B18: запрещает мутацию или повторный захват ключа WARP, которым сейчас работает сканер/find-junk.
fn ensure_key_not_scanning(st: &St, public_key: &str, message: &str) -> Result<(), FreeVpnError> {
    let key = public_key.trim();
    if !key.is_empty()
        && st
            .scanner
            .active_scan_key()
            .as_deref()
            .map(str::trim)
            .is_some_and(|active| !active.is_empty() && active == key)
    {
        return Err(FreeVpnError::KeyInUse(message.to_owned()));
    }
    Ok(())
}

fn ensure_primary_key_not_scanning(st: &St, data: &ModuleData) -> Result<(), FreeVpnError> {
    if let Some(existing) = &data.account {
        ensure_key_not_scanning(
            st,
            &existing.public_key,
            "ключом текущего аккаунта сейчас идёт скан",
        )?;
    }
    Ok(())
}

fn effective_warp_route(
    explicit: Option<(String, Vec<String>)>,
    config: &FreeVpnConfig,
    account: Option<&warp::WarpAccount>,
) -> Option<(String, Vec<String>)> {
    explicit
        .or_else(|| account.and_then(|a| a.api_route.as_ref()).map(crate::transport::FetchRoute::to_tuple))
        .or_else(|| config.warp_api_route.as_ref().map(crate::transport::FetchRoute::to_tuple))
}

/// Маршрут для новой регистрации: явный запрос -> сохранённая настройка `config.warpApiRoute` -> маршрут основного аккаунта.
fn effective_new_warp_route(
    explicit: Option<(String, Vec<String>)>,
    config: &FreeVpnConfig,
    account: Option<&warp::WarpAccount>,
) -> Option<(String, Vec<String>)> {
    explicit
        .or_else(|| config.warp_api_route.as_ref().map(crate::transport::FetchRoute::to_tuple))
        .or_else(|| account.and_then(|a| a.api_route.as_ref()).map(crate::transport::FetchRoute::to_tuple))
}

async fn account_register(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicWarpAccount>, Fail> {
    require_ready(&st)?;
    let _lock = st.op_lock.lock().await;
    let body: RegisterBody = parse_optional_body(b)?;
    check_primary_slot(&body.slot)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;
    warp::normalize_relay_base_url(&body.relay_url)?;
    let data = st.data();
    if let Some(existing) = &data.account
        && !body.force
    {
        return Ok(Json(existing.to_public()));
    }
    if body.bypass_dpi {
        return Err(FreeVpnError::InvalidInput(
            "bypassDpi не поддерживается транспортом awgm-fetch".to_owned(),
        )
        .into());
    }
    if !body.proxy_url.trim().is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "proxyUrl не поддерживается транспортом awgm-fetch".to_owned(),
        )
        .into());
    }
    if data.account.is_some() && body.force {
        ensure_primary_key_not_scanning(&st, &data)?;
    }
    let route = effective_new_warp_route(explicit_route.clone(), &data.config, data.account.as_ref());
    let req = RegisterRequest {
        force: body.force,
        relay_url: body.relay_url,
        proxy_url: body.proxy_url,
    };
    let snapshot = if data.account.is_some() && req.force {
        Some(runtime::snapshot(&st.core, &data).await?)
    } else {
        None
    };
    let secret = warp::http::random_secret_bytes()?;
    let now = unix_now();
    let dir: Option<&(dyn TunnelDirectory + Sync)> = snapshot
        .as_ref()
        .map(|s| s as &(dyn TunnelDirectory + Sync));
    let plan = warp::http::register_account_with_options(
        &data,
        dir,
        &req,
        secret,
        now,
        route.clone(),
        Some(st.shutdown.clone()),
    )
    .await?;
    let public = plan.public;
    let next = plan.account;
    let retired = plan.retired_account;
    let fresh_created = plan.fresh_created;
    let cleanup_account = next.clone();
    if let Err(err) = st
        .update(move |d| {
            d.account = Some(next);
            Ok::<_, FreeVpnError>(())
        })
        .await
    {
        if fresh_created
            && let Err(del) = warp::http::retire_account_with_options(
                &cleanup_account,
                route.clone(),
                Some(st.shutdown.clone()),
            )
            .await
        {
            log::warn(format_args!(
                "новая регистрация WARP не удалена удалённо: HTTP {}",
                del.status
            ));
        }
        return Err(err.into());
    }
    if let Some(old) = &retired {
        let retire_route = effective_warp_route(explicit_route, &data.config, Some(old));
        if let Err(err) =
            warp::http::retire_account_with_options(old, retire_route, Some(st.shutdown.clone())).await
        {
            log::warn(format_args!(
                "прежняя регистрация WARP не удалена удалённо: HTTP {}",
                err.status
            ));
        }
    }
    st.publish("account_registered").await;
    Ok(Json(public))
}

async fn account_import(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicWarpAccount>, Fail> {
    require_ready(&st)?;
    let _lock = st.op_lock.lock().await;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        raw: String,
        #[serde(default)]
        slot: String,
        #[serde(default, alias = "interface")]
        ifname: String,
        #[serde(default)]
        dns: Vec<String>,
    }
    let body: Body = parse_body(b)?;
    check_primary_slot(&body.slot)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;
    let now = unix_now();
    let parsed = warp::parse_account_import(&body.raw, now)?;
    let data = st.data();
    ensure_key_not_scanning(
        &st,
        &parsed.public_key,
        "ключом из импортируемых данных сейчас идёт скан",
    )?;
    ensure_primary_key_not_scanning(&st, &data)?;
    let snapshot = runtime::snapshot(&st.core, &data).await?;
    let raw = body.raw;
    let (account, retired) = st
        .update(move |d| {
            let out = WarpService::import_account(d, &snapshot, &raw, now)?;
            Ok((out.account, out.retired_account))
        })
        .await?;
    if let Some(old) = &retired {
        let retire_route = effective_warp_route(explicit_route, &data.config, Some(old));
        if let Err(err) =
            warp::http::retire_account_with_options(old, retire_route, Some(st.shutdown.clone())).await
        {
            log::warn(format_args!(
                "прежняя регистрация WARP не удалена удалённо: HTTP {}",
                err.status
            ));
        }
    }
    st.publish("account_imported").await;
    Ok(Json(account))
}

async fn account_license(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicWarpAccount>, Fail> {
    require_ready(&st)?;
    let _lock = st.op_lock.lock().await;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        license: String,
        #[serde(default, alias = "interface")]
        ifname: String,
        #[serde(default)]
        dns: Vec<String>,
    }
    let body: Body = parse_body(b)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;
    let data = st.data();
    ensure_primary_key_not_scanning(&st, &data)?;
    let route = effective_warp_route(explicit_route, &data.config, data.account.as_ref());
    let (next, public) = warp::http::prepare_set_license_with_options(
        &data,
        &body.license,
        route,
        Some(st.shutdown.clone()),
    )
    .await?;
    st.update(move |d| {
        d.account = Some(next);
        Ok::<_, FreeVpnError>(())
    })
    .await?;
    st.publish("account_license").await;
    Ok(Json(public))
}

async fn account_address(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicWarpAccount>, Fail> {
    require_ready(&st)?;
    let _lock = st.op_lock.lock().await;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        address: String,
    }
    let body: Body = parse_body(b)?;
    let data = st.data();
    ensure_primary_key_not_scanning(&st, &data)?;
    let snapshot = runtime::snapshot(&st.core, &data).await?;
    let public = st
        .update(move |d| WarpService::set_address(d, &snapshot, &body.address))
        .await?;
    st.publish("account_address").await;
    Ok(Json(public))
}

async fn account_delete(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    let _lock = st.op_lock.lock().await;
    #[derive(Default, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        #[serde(default)]
        slot: String,
        #[serde(default, alias = "interface")]
        ifname: String,
        #[serde(default)]
        dns: Vec<String>,
    }
    let body: Body = parse_optional_body(b)?;
    check_primary_slot(&body.slot)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;
    let data = st.data();
    ensure_primary_key_not_scanning(&st, &data)?;
    let snapshot = runtime::snapshot(&st.core, &data).await?;
    let retired = st.update(move |d| WarpService::delete_account(d, &snapshot)).await?;
    if let Some(old) = &retired {
        let retire_route = effective_warp_route(explicit_route, &data.config, Some(old));
        if let Err(err) =
            warp::http::retire_account_with_options(old, retire_route, Some(st.shutdown.clone())).await
        {
            log::warn(format_args!(
                "удалённая регистрация WARP не снята удалённо: HTTP {}",
                err.status
            ));
        }
    }
    st.publish("account_deleted").await;
    Ok(Json(json!({"deleted": true})))
}

async fn scan_start(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<ScanStatus>, Fail> {
    require_ready(&st)?;
    let req: ScanRequest = parse_optional_body(b)?;
    let status = st
        .scanner
        .start_scan(st.clone(), req, salt_now(), unix_now())
        .await?;
    Ok(Json(status))
}

async fn scan_stop(State(st): State<St>) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    let _ = st.scanner.stop_scan().await;
    Ok(Json(json!({"stopped": true})))
}

async fn find_junk_start(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<FindJunkStatus>, Fail> {
    require_ready(&st)?;
    let req: FindJunkRequest = parse_optional_body(b)?;
    let status = st
        .scanner
        .start_find_junk(st.clone(), req, salt_now(), unix_now())
        .await?;
    Ok(Json(status))
}

async fn find_junk_stop(State(st): State<St>) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    let _ = st.scanner.stop_find_junk().await;
    Ok(Json(json!({"stopped": true})))
}

async fn find_junk_apply(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    let _lock = st.op_lock.lock().await;
    let req: FindJunkApplyRequest = parse_body(b)?;
    let req_run_id = req.run_id;
    let coord = st.scanner.find_junk_coordinator_snapshot();
    let (awg, applied_attempt) = st.update(move |d| coord.apply(&req, d)).await?;
    if let Some(updated_status) = st.scanner.mark_find_junk_applied(req_run_id, applied_attempt)
        && st.should_publish_streams()
    {
        runtime::publish_find_junk_stream(&st.core, &updated_status).await;
    }
    st.publish("find_junk_applied").await;
    let value =
        serde_json::to_value(&awg).map_err(|e| Fail::from(FreeVpnError::Storage(e.to_string())))?;
    Ok(Json(value))
}

async fn export_post(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<warp::ExportResult>, Fail> {
    require_ready(&st)?;
    let _lock = st.op_lock.lock().await;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        endpoint: String,
        #[serde(default)]
        colo: String,
        #[serde(default)]
        protocol: String,
        #[serde(default)]
        mtu: u16,
        #[serde(default)]
        awg: Option<warp::AwgParams>,
        #[serde(default)]
        target_id: String,
        #[serde(default)]
        mode: Option<TargetMode>,
        #[serde(default)]
        provider: Option<ProviderKind>,
    }
    let body: Body = parse_body(b)?;
    if body.provider == Some(ProviderKind::Proton) {
        return Err(FreeVpnError::InvalidInput(
            "экспорт .conf поддерживается только для WARP".to_owned(),
        )
        .into());
    }
    let req = warp::ExportRequest {
        endpoint: body.endpoint,
        colo: body.colo,
        protocol: body.protocol,
        mtu: body.mtu,
        awg: body.awg,
    };
    let data = st.data();
    let salt = salt_now();
    let result = if body.target_id.trim().is_empty() {
        WarpService::export_conf(&data, &req, salt)?
    } else {
        WarpService::export_tunnel_conf(
            &data,
            body.mode.unwrap_or(TargetMode::Kernel),
            body.target_id.trim(),
            &req,
            salt,
        )?
    };
    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApplyApiRequest {
    action: String,
    #[serde(default)]
    provider: ProviderKind,
    endpoint: String,
    #[serde(default)]
    colo: String,
    #[serde(default = "default_mode")]
    mode: TargetMode,
    #[serde(default)]
    target_id: String,
    #[serde(default)]
    name: String,
    #[serde(default, alias = "customIpv4")]
    address_v4: String,
    #[serde(default)]
    protocol: String,
    #[serde(default)]
    awg: Option<warp::AwgParams>,
    #[serde(default)]
    enable_autopilot: bool,
    #[serde(default)]
    filters: Option<warp::Filters>,
    #[serde(default)]
    reuse_account: bool,
    #[serde(default, alias = "interface")]
    ifname: String,
    #[serde(default)]
    dns: Vec<String>,
}

fn default_mode() -> TargetMode {
    TargetMode::Kernel
}

async fn apply_post(State(st): State<St>, b: Result<Bytes, BytesRejection>) -> Result<Json<ApplyResult>, Fail> {
    require_ready(&st)?;
    let _lock = st.op_lock.lock().await;
    let body: ApplyApiRequest = parse_body(b)?;
    let ApplyApiRequest {
        action,
        provider,
        endpoint,
        colo,
        mode,
        target_id,
        name,
        address_v4,
        protocol,
        awg,
        enable_autopilot,
        filters,
        reuse_account,
        ifname,
        dns,
    } = body;
    let explicit_route = parse_optional_route(&ifname, &dns)?;
    let now = unix_now();
    let salt = salt_now();
    let result = match provider {
        ProviderKind::Warp => {
            let req = ApplyRequest {
                action,
                endpoint,
                colo,
                mode,
                target_id,
                name,
                address_v4,
                protocol,
                awg,
                enable_autopilot,
                filters,
                reuse_account,
            };
            apply_warp(&st, req, explicit_route, now, salt).await?
        }
        ProviderKind::Proton => {
            let req = ProtonApplyRequest {
                action,
                mode,
                target_id,
                name,
                endpoint,
                protocol,
                awg,
                enable_autopilot,
                filters,
            };
            apply_proton(&st, req, now, salt).await?
        }
    };
    Ok(Json(result))
}

async fn apply_warp(
    st: &St,
    req: ApplyRequest,
    explicit_route: Option<(String, Vec<String>)>,
    now: i64,
    salt: u64,
) -> Result<ApplyResult, FreeVpnError> {
    if req.action == "create" {
        warp_create(st, req, explicit_route, now, salt).await
    } else if req.action == "swap" {
        warp_swap(st, req, now, salt).await
    } else {
        Err(FreeVpnError::InvalidInput(
            "action должен быть create или swap".to_owned(),
        ))
    }
}

async fn warp_create(
    st: &St,
    req: ApplyRequest,
    explicit_route: Option<(String, Vec<String>)>,
    now: i64,
    salt: u64,
) -> Result<ApplyResult, FreeVpnError> {
    warp::valid_endpoint(&req.endpoint)?;
    let protocol = Protocol::parse(&req.protocol)?;
    if req.mode == TargetMode::Native && protocol == Protocol::Wg {
        return Err(FreeVpnError::IncompatibleProtocol(
            "тип Native WG требует протокол AmneziaWG".to_owned(),
        ));
    }
    let data = st.data();
    if data.has_pending_create(PendingOpKind::WarpCreate) {
        return Err(FreeVpnError::Conflict(
            "уже есть незавершённая операция создания туннеля WARP — дождитесь сверки с ядром".to_owned(),
        ));
    }
    let create_route = effective_new_warp_route(explicit_route.clone(), &data.config, data.account.as_ref());
    let snapshot = runtime::snapshot(&st.core, &data).await?;
    let known_ids: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
    let active_scan_key = st.scanner.active_scan_key();
    let plan = if req.reuse_account {
        let mut api = UnavailableWarpApi;
        WarpService::prepare_create(
            &data,
            &mut api,
            &snapshot,
            &req,
            warp::CreateContext {
                active_scan_key: active_scan_key.as_deref(),
                new_secret_bytes: [0u8; 32],
                salt,
                now_unix: now,
            },
        )?
    } else {
        let secret = warp::http::random_secret_bytes()?;
        warp::http::prepare_create_new_account_with_options(
            &data,
            &snapshot,
            &req,
            warp::CreateContext {
                active_scan_key: active_scan_key.as_deref(),
                new_secret_bytes: secret,
                salt,
                now_unix: now,
            },
            create_route.clone(),
            Some(st.shutdown.clone()),
        )
        .await?
    };
    let body = match runtime::conf_to_create_body(plan.name(), plan.mode(), plan.conf()) {
        Ok(body) => body,
        Err(err) => {
            warp::http::rollback_create_plan_with_options(
                &plan,
                create_route.clone(),
                Some(st.shutdown.clone()),
            )
            .await;
            return Err(err);
        }
    };
    let pending_id = format!("{PENDING_CREATE_PREFIX}{salt:016x}");
    let pending_op = PendingTunnelOp {
        kind: PendingOpKind::WarpCreate,
        target_mode: plan.mode(),
        target_id: pending_id.clone(),
        profile_id: String::new(),
        old_endpoint: String::new(),
        target_endpoint: plan.endpoint().to_owned(),
        target_peer_public_key: plan.peer_public_key().to_owned(),
        target_name: plan.name().to_owned(),
        started_at_unix: now,
        tunnel_applied: false,
    };
    let pending_acct = PendingCreateAccount {
        pending_id: pending_id.clone(),
        tunnel_mode: plan.mode(),
        account: plan.tunnel_account().clone(),
        temp_created: plan.temp_created(),
    };
    {
        let op = pending_op.clone();
        let acct = pending_acct.clone();
        if let Err(err) = st
            .update(move |d| {
                d.try_insert_pending_op(op)?;
                d.upsert_pending_create_account(acct);
                Ok(())
            })
            .await
        {
            warp::http::rollback_create_plan_with_options(
                &plan,
                create_route.clone(),
                Some(st.shutdown.clone()),
            )
            .await;
            return Err(err);
        }
    }
    let created = match st.core.create_tunnel(&body).await {
        Ok(id) => runtime::created_tunnel_ref(plan.mode(), &id.to_string(), plan.name()),
        Err(e) => match runtime::write_error(e) {
            CoreWriteError::Definite(err) => {
                warp::http::rollback_create_plan_with_options(
                    &plan,
                    create_route.clone(),
                    Some(st.shutdown.clone()),
                )
                .await;
                let op = pending_op.clone();
                let pid = pending_id.clone();
                if let Err(ce) = st
                    .update(move |d| {
                        d.clear_matching_pending_op(&op);
                        d.take_pending_create_account(&pid);
                        Ok(())
                    })
                    .await
                {
                    log::warn(format_args!("маркер pending создания не снят: {ce}"));
                }
                return Err(err);
            }
            CoreWriteError::Ambiguous(err) => {
                let data_now = st.data();
                match runtime::snapshot(&st.core, &data_now).await {
                    Ok(fresh) => {
                        if let Some(found) = fresh.find_created_tunnel(
                            plan.mode(),
                            plan.name(),
                            plan.endpoint(),
                            plan.peer_public_key(),
                            &known_ids,
                        ) {
                            found
                        } else {
                            warp::http::rollback_create_plan_with_options(
                                &plan,
                                create_route.clone(),
                                Some(st.shutdown.clone()),
                            )
                            .await;
                            let op = pending_op.clone();
                            let pid = pending_id.clone();
                            if let Err(ce) = st
                                .update(move |d| {
                                    d.clear_matching_pending_op(&op);
                                    d.take_pending_create_account(&pid);
                                    Ok(())
                                })
                                .await
                            {
                                log::warn(format_args!("маркер pending создания не снят: {ce}"));
                            }
                            return Err(err);
                        }
                    }
                    Err(_) => return Err(err),
                }
            }
        },
    };
    let executed = Arc::new(plan.finish(created));
    let retired_accounts = executed.retired_accounts().to_vec();
    let exec_commit = executed.clone();
    let op_done = pending_op.clone();
    let pid_done = pending_id.clone();
    let result = match st
        .update(move |d| {
            d.clear_matching_pending_op(&op_done);
            d.take_pending_create_account(&pid_done);
            Ok::<_, FreeVpnError>(exec_commit.commit_to_data(d, salt))
        })
        .await
    {
        Ok(result) => result,
        Err(err) => {
            // Туннель уже создан в ядре, а маркер pending и временный аккаунт уже на диске:
            // не удаляем регистрацию живого туннеля — следующее сведение (converge) завершит фиксацию.
            log::warn(format_args!(
                "туннель WARP создан в ядре, но финальная запись данных не удалась (ожидает сверки): {}",
                executed.apply_result().tunnel_id
            ));
            return Err(err);
        }
    };
    for old in &retired_accounts {
        let retire_route = effective_warp_route(explicit_route.clone(), &data.config, Some(old));
        if let Err(err) =
            warp::http::retire_account_with_options(old, retire_route, Some(st.shutdown.clone())).await
        {
            log::warn(format_args!(
                "прежняя регистрация WARP не удалена удалённо: HTTP {}",
                err.status
            ));
        }
    }
    st.publish("apply_create").await;
    Ok(result)
}

async fn warp_swap(st: &St, req: ApplyRequest, now: i64, salt: u64) -> Result<ApplyResult, FreeVpnError> {
    let data = st.data();
    let snapshot = runtime::snapshot(&st.core, &data).await?;
    let prepared = WarpService::prepare_swap(&data, &snapshot, &req, salt, now)?;
    {
        let p = prepared.clone();
        st.update(move |d| p.record_pending(d)).await?;
    }
    let data_now = st.data();
    let mut rec = RecordingDir::new(snapshot);
    let abort_exec = prepared.clone();
    let abort_put = prepared.clone();
    let executed = match prepared.execute(&data_now, &mut rec, data_now.config.auto_rename) {
        Ok(e) => e,
        Err(SwapExecError::Definite(err)) => {
            if let Err(e) = st
                .update(move |d| {
                    abort_exec.abort_pending(d);
                    Ok(())
                })
                .await
            {
                log::warn(format_args!("маркер pending не снят: {e}"));
            }
            return Err(err);
        }
        Err(SwapExecError::Ambiguous { error, .. }) => return Err(error),
    };
    let swap_call = rec
        .take_swap()
        .ok_or_else(|| FreeVpnError::Conflict("смена эндпоинта не подготовлена".to_owned()))?;
    let rename_call = rec.take_rename();
    let raw_t = rec
        .snapshot()
        .raw_tunnel(swap_call.mode, &swap_call.id)
        .ok_or_else(|| FreeVpnError::TunnelsUnavailable("туннель исчез из снимка перед PUT".to_owned()))?;
    let tunnel_id = runtime::tunnel_id(&executed.pending.target_id)?;
    let body = runtime::build_swap_body(&raw_t, &swap_call.endpoint, &swap_call.opts);
    let body = serde_json::to_value(&body).map_err(|e| FreeVpnError::InvalidInput(format!("тело PUT: {e}")))?;
    if let Err(e) = st.core.edit_tunnel(&tunnel_id, &body).await {
        return match runtime::write_error(e) {
            CoreWriteError::Definite(err) => {
                if let Err(be) = st
                    .update(move |d| {
                        abort_put.abort_pending(d);
                        Ok(())
                    })
                    .await
                {
                    log::warn(format_args!("маркер pending не снят: {be}"));
                }
                Err(err)
            }
            CoreWriteError::Ambiguous(err) => Err(err),
        };
    }
    let mut executed = executed;
    if let Some(rc) = rename_call
        && let Err(e) = st.core.edit_tunnel(&tunnel_id, &json!({"name": rc.new_name})).await
    {
        log::warn(format_args!("туннель переименован не в ядре: {e}"));
        executed.renamed = None;
        executed.result.name = raw_t.name.clone();
    }
    finish_swap(st, executed, "manual_swap", &req.colo, now).await
}

async fn apply_proton(st: &St, req: ProtonApplyRequest, now: i64, salt: u64) -> Result<ApplyResult, FreeVpnError> {
    if req.action == "create" {
        proton_create(st, req, now, salt).await
    } else if req.action == "swap" {
        proton_swap(st, req, now, salt).await
    } else {
        Err(FreeVpnError::InvalidInput(
            "action должен быть create или swap".to_owned(),
        ))
    }
}

async fn proton_create(st: &St, req: ProtonApplyRequest, now: i64, salt: u64) -> Result<ApplyResult, FreeVpnError> {
    let data = st.data();
    if data.has_pending_create(PendingOpKind::ProtonCreate) {
        return Err(FreeVpnError::Conflict(
            "уже есть незавершённая операция создания туннеля ProtonVPN — дождитесь сверки с ядром".to_owned(),
        ));
    }
    let snapshot = runtime::snapshot(&st.core, &data).await?;
    let known_ids: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
    let plan = ProtonService::prepare_create(&data, &snapshot, &req, now)?;
    let body = runtime::conf_to_create_body(plan.name(), plan.mode(), plan.conf())?;
    let pending_id = format!("{PENDING_CREATE_PREFIX}{salt:016x}");
    let pending_op = PendingTunnelOp {
        kind: PendingOpKind::ProtonCreate,
        target_mode: plan.mode(),
        target_id: pending_id,
        profile_id: String::new(),
        old_endpoint: String::new(),
        target_endpoint: plan.endpoint().to_owned(),
        target_peer_public_key: plan.peer_public_key().to_owned(),
        target_name: plan.name().to_owned(),
        started_at_unix: now,
        tunnel_applied: false,
    };
    {
        let op = pending_op.clone();
        st.update(move |d| d.try_insert_pending_op(op)).await?;
    }
    let created = match st.core.create_tunnel(&body).await {
        Ok(id) => runtime::created_tunnel_ref(plan.mode(), &id.to_string(), plan.name()),
        Err(e) => match runtime::write_error(e) {
            CoreWriteError::Definite(err) => {
                let op = pending_op.clone();
                if let Err(ce) = st
                    .update(move |d| {
                        d.clear_matching_pending_op(&op);
                        Ok(())
                    })
                    .await
                {
                    log::warn(format_args!("маркер pending создания Proton не снят: {ce}"));
                }
                return Err(err);
            }
            CoreWriteError::Ambiguous(err) => {
                let data_now = st.data();
                match runtime::snapshot(&st.core, &data_now).await {
                    Ok(fresh) => {
                        if let Some(found) = fresh.find_created_tunnel(
                            plan.mode(),
                            plan.name(),
                            plan.endpoint(),
                            plan.peer_public_key(),
                            &known_ids,
                        ) {
                            found
                        } else {
                            let op = pending_op.clone();
                            if let Err(ce) = st
                                .update(move |d| {
                                    d.clear_matching_pending_op(&op);
                                    Ok(())
                                })
                                .await
                            {
                                log::warn(format_args!(
                                    "маркер pending создания Proton не снят: {ce}"
                                ));
                            }
                            return Err(err);
                        }
                    }
                    Err(_) => return Err(err),
                }
            }
        },
    };
    let executed = plan.finish(created);
    let op_done = pending_op;
    let result = st
        .update(move |d| {
            d.clear_matching_pending_op(&op_done);
            Ok::<_, FreeVpnError>(executed.commit_to_data(d, salt))
        })
        .await?;
    st.publish("apply_create").await;
    Ok(result)
}

async fn proton_swap(st: &St, req: ProtonApplyRequest, now: i64, salt: u64) -> Result<ApplyResult, FreeVpnError> {
    let data = st.data();
    let snapshot = runtime::snapshot(&st.core, &data).await?;
    let prepared = ProtonService::prepare_swap(&data, &snapshot, &req, now)?;
    {
        let p = prepared.clone();
        st.update(move |d| p.record_pending(d)).await?;
    }
    let data_now = st.data();
    let mut rec = RecordingDir::new(snapshot);
    let abort_exec = prepared.clone();
    let abort_put = prepared.clone();
    let executed = match prepared.execute(&data_now, &mut rec) {
        Ok(e) => e,
        Err(SwapExecError::Definite(err)) => {
            if let Err(e) = st
                .update(move |d| {
                    abort_exec.abort_pending(d);
                    Ok(())
                })
                .await
            {
                log::warn(format_args!("маркер pending не снят: {e}"));
            }
            return Err(err);
        }
        Err(SwapExecError::Ambiguous { error, .. }) => return Err(error),
    };
    let swap_call = rec
        .take_swap()
        .ok_or_else(|| FreeVpnError::Conflict("смена сервера не подготовлена".to_owned()))?;
    let raw_t = rec
        .snapshot()
        .raw_tunnel(swap_call.mode, &swap_call.id)
        .ok_or_else(|| FreeVpnError::TunnelsUnavailable("туннель исчез из снимка перед PUT".to_owned()))?;
    let tunnel_id = runtime::tunnel_id(&executed.pending.target_id)?;
    let body = runtime::build_swap_body(&raw_t, &swap_call.endpoint, &swap_call.opts);
    let body = serde_json::to_value(&body).map_err(|e| FreeVpnError::InvalidInput(format!("тело PUT: {e}")))?;
    if let Err(e) = st.core.edit_tunnel(&tunnel_id, &body).await {
        return match runtime::write_error(e) {
            CoreWriteError::Definite(err) => {
                if let Err(be) = st
                    .update(move |d| {
                        abort_put.abort_pending(d);
                        Ok(())
                    })
                    .await
                {
                    log::warn(format_args!("маркер pending не снят: {be}"));
                }
                Err(err)
            }
            CoreWriteError::Ambiguous(err) => Err(err),
        };
    }
    let attach = if req.enable_autopilot {
        let protocol = if !req.protocol.trim().is_empty() {
            Protocol::parse(&req.protocol)?
        } else {
            req.filters.as_ref().map_or(Protocol::Awg, |f| f.protocol)
        };
        Some((protocol, req.filters.clone()))
    } else {
        None
    };
    let snapshot_for_attach = rec.snapshot().clone();
    let mode = executed.pending.target_mode;
    let name = executed.result.name.clone();
    let mut result = finish_swap(st, executed, "manual_swap", "", now).await?;
    if let Some((protocol, filters)) = attach {
        let tunnel_id = result.tunnel_id.clone();
        let pid = st
            .update(move |d| {
                attach_proton_autopilot_profile(
                    d,
                    Some(&snapshot_for_attach),
                    ProtonAutopilotAttach {
                        mode,
                        tunnel_id: &tunnel_id,
                        tunnel_name: &name,
                        protocol,
                        req_filters: filters.as_ref(),
                        salt,
                    },
                )
            })
            .await;
        match pid {
            Ok(pid) => {
                result.profile_id = pid;
                st.publish("autopilot_attached").await;
            }
            Err(e) => log::warn(format_args!("профиль автопилота Proton не привязан: {e}")),
        }
    }
    Ok(result)
}

async fn finish_swap(
    st: &St,
    executed: warp::ExecutedTunnelSwap,
    reason: &'static str,
    colo: &str,
    now: i64,
) -> Result<ApplyResult, FreeVpnError> {
    let mode = executed.pending.target_mode;
    let tid = executed.pending.target_id.clone();
    let old_ep = executed.pending.old_endpoint.clone();
    let new_ep = executed.result.endpoint.clone();
    let colo = colo.trim().to_ascii_uppercase();
    let reason = reason.to_owned();
    let (result, event) = st
        .update(move |d| {
            executed.commit_to_data(d);
            let result = executed.result;
            let mut event = SwapEvent {
                at_unix: now,
                profile_id: String::new(),
                profile_name: result.name.clone(),
                target_mode: mode,
                target_id: tid.clone(),
                reason,
                old_endpoint: old_ep,
                new_endpoint: new_ep.clone(),
                colo,
                loc: String::new(),
                ping_ms: 0,
                ok: true,
                error: String::new(),
            };
            if let Some(p) = d.config.profiles.iter().find(|p| p.target_mode == mode && p.target_id == tid) {
                event.profile_id = p.id.clone();
                event.profile_name = p.name.clone();
                if let Some(ps) = d.stats.get_mut(&p.id) {
                    ps.current_endpoint = new_ep;
                    ps.endpoint_since_unix = now;
                    ps.swaps_ok += 1;
                }
            }
            d.append_history(event.clone());
            Ok((result, event))
        })
        .await?;
    st.publish("manual_swap").await;
    st.publish_watch("manual_swap").await;
    if st.should_publish_streams() {
        runtime::publish_swap(&st.core, &event).await;
    }
    Ok(result)
}

async fn config_post(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<FreeVpnConfig>, Fail> {
    require_ready(&st)?;
    let _lock = st.op_lock.lock().await;
    let cfg: FreeVpnConfig = parse_body(b)?;
    let data = st.data();
    let snapshot = runtime::snapshot(&st.core, &data).await?;
    let salt = salt_now();
    let saved = st
        .update(move |d| WarpService::save_config(d, Some(&snapshot), cfg, salt))
        .await?;
    st.publish("config_saved").await;
    st.publish_watch("config_saved").await;
    Ok(Json(saved))
}

async fn stats_reset(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    let _lock = st.op_lock.lock().await;
    #[derive(Default, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        #[serde(default)]
        profile_id: String,
    }
    let body: Body = parse_optional_body(b)?;
    let now = unix_now();
    let profile = body.profile_id;
    st.update(move |d| {
        let pid = if profile.trim().is_empty() {
            None
        } else {
            Some(profile.as_str())
        };
        d.reset_stats(pid, now);
        Ok(())
    })
    .await?;
    st.publish("stats_reset").await;
    Ok(Json(json!({"reset": true})))
}

async fn history_clear(State(st): State<St>) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    let _lock = st.op_lock.lock().await;
    st.update(move |d| {
        d.clear_history();
        Ok(())
    })
    .await?;
    st.publish("history_cleared").await;
    Ok(Json(json!({"cleared": true})))
}

fn parse_optional_route(
    raw_ifname: &str,
    raw_dns: &[String],
) -> Result<Option<(String, Vec<String>)>, Fail> {
    crate::transport::validate_interface_route(raw_ifname, raw_dns).map_err(|_| {
        FreeVpnError::InvalidInput(
            "интерфейс и список DNS-серверов должны передаваться вместе и быть корректными"
                .to_owned(),
        )
        .into()
    })
}

async fn proton_connect(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicProtonAccount>, Fail> {
    require_ready(&st)?;
    let _lock = st.op_lock.lock().await;
    let req: ProtonConnectRequest = parse_optional_body(b)?;
    let route = parse_optional_route(&req.ifname, &req.dns)?;
    let data = st.data();
    // Для новой гостевой сессии всегда генерируем свежий seed: переиспользование старого ключа
    // под новым гостевым UID отклоняется Proton (Code 2500).
    let seed = crate::proton::generate_proton_seed()?;
    let expected_account = data.proton.as_ref().map(|acct| {
        (
            acct.source,
            acct.public_key.clone(),
            acct.secrets.uid.clone(),
            acct.secrets.access_token.clone(),
            acct.secrets.refresh_token.clone(),
        )
    });
    let snapshot = runtime::snapshot(&st.core, &data).await?;
    let now = unix_now();
    let cancel = st.shutdown.clone();
    let (account, public) = tokio::task::spawn_blocking(
        move || -> Result<(crate::proton::ProtonAccount, PublicProtonAccount), FreeVpnError> {
            let mut draft = data;
            let mut api = crate::proton::ProtonHttpApi::with_route_and_cancel(route, Some(cancel));
            let public = ProtonService::connect(&mut draft, &mut api, &snapshot, &req, seed, now)?;
            let account = draft.proton.ok_or_else(|| {
                FreeVpnError::Storage("аккаунт ProtonVPN не сохранён после подключения".to_owned())
            })?;
            Ok((account, public))
        },
    )
    .await
    .map_err(|e| Fail::from(FreeVpnError::Storage(format!("операция прервана: {e}"))))??;
    let public = st
        .update(move |d| {
            let current = d.proton.as_ref().map(|acct| {
                (
                    acct.source,
                    acct.public_key.clone(),
                    acct.secrets.uid.clone(),
                    acct.secrets.access_token.clone(),
                    acct.secrets.refresh_token.clone(),
                )
            });
            if current != expected_account {
                return Err(FreeVpnError::Conflict(
                    "аккаунт ProtonVPN изменился во время подключения".to_owned(),
                ));
            }
            d.proton = Some(account);
            Ok::<_, FreeVpnError>(public)
        })
        .await?;
    st.publish("proton_connected").await;
    Ok(Json(public))
}

async fn proton_import(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicProtonAccount>, Fail> {
    require_ready(&st)?;
    let _lock = st.op_lock.lock().await;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        #[serde(default)]
        raw: String,
        #[serde(default)]
        confs: Vec<String>,
    }
    let body: Body = parse_body(b)?;
    let confs = if body.raw.trim().is_empty() {
        body.confs
    } else {
        vec![body.raw]
    };
    let req = ProtonImportRequest { confs };
    let data = st.data();
    let snapshot = runtime::snapshot(&st.core, &data).await?;
    let now = unix_now();
    let public = st
        .update(move |d| ProtonService::import(d, &snapshot, &req, now))
        .await?;
    st.publish("proton_imported").await;
    Ok(Json(public))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProtonRefreshBody {
    #[serde(default, alias = "interface")]
    ifname: String,
    #[serde(default)]
    dns: Vec<String>,
}

struct ProtonRotatePersist {
    expected_uid: String,
    expected_public_key: String,
    expected_access: String,
    expected_refresh: String,
    updated_access: String,
    updated_refresh: String,
    reply: std::sync::mpsc::SyncSender<Result<(), FreeVpnError>>,
}

async fn proton_refresh(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicProtonAccount>, Fail> {
    require_ready(&st)?;
    let _lock = st.op_lock.lock().await;
    let body: ProtonRefreshBody = parse_optional_body(b)?;
    let route = parse_optional_route(&body.ifname, &body.dns)?;
    let data = st.data();
    let (expected_uid, expected_public_key, expected_access, expected_refresh) =
        match data.proton.as_ref() {
            None => {
                return Err(FreeVpnError::NoAccount("ProtonVPN не подключён".to_owned()).into());
            }
            Some(acct)
                if acct.source != ProtonSource::Free
                    || acct.secrets.uid.is_empty()
                    || acct.secrets.access_token.is_empty() =>
            {
                return Err(FreeVpnError::ProtonNoSession(
                    "импортированный аккаунт ProtonVPN не имеет сессии для обновления".to_owned(),
                )
                .into());
            }
            Some(acct) => (
                acct.secrets.uid.clone(),
                acct.public_key.clone(),
                acct.secrets.access_token.clone(),
                acct.secrets.refresh_token.clone(),
            ),
        };
    let now = unix_now();
    let cancel = st.shutdown.clone();
    let (persist_tx, mut persist_rx) = tokio::sync::mpsc::unbounded_channel::<ProtonRotatePersist>();
    let mut task = tokio::task::spawn_blocking(
        move || -> Result<(crate::proton::ProtonAccount, PublicProtonAccount), FreeVpnError> {
            let mut draft = data;
            let mut api = crate::proton::ProtonHttpApi::with_route_and_cancel(route, Some(cancel));
            let mut expected_access = expected_access;
            let mut expected_refresh = expected_refresh;
            let mut persist = move |updated: &crate::proton::ProtonAccount| -> Result<(), FreeVpnError> {
                let updated_access = updated.secrets.access_token.clone();
                let updated_refresh = updated.secrets.refresh_token.clone();
                let (reply, saved) = std::sync::mpsc::sync_channel::<Result<(), FreeVpnError>>(1);
                persist_tx
                    .send(ProtonRotatePersist {
                        expected_uid: expected_uid.clone(),
                        expected_public_key: expected_public_key.clone(),
                        expected_access: expected_access.clone(),
                        expected_refresh: expected_refresh.clone(),
                        updated_access: updated_access.clone(),
                        updated_refresh: updated_refresh.clone(),
                        reply,
                    })
                    .map_err(|_| {
                        FreeVpnError::Storage(
                            "канал сохранения ротации Proton закрыт".to_owned(),
                        )
                    })?;
                let outcome = saved.recv().map_err(|_| {
                    FreeVpnError::Storage("ответ сохранения ротации Proton потерян".to_owned())
                })?;
                if outcome.is_ok() {
                    expected_access = updated_access;
                    expected_refresh = updated_refresh;
                }
                outcome
            };
            let public =
                ProtonService::refresh_with_persist(&mut draft, &mut api, now, &mut persist)?;
            let account = draft.proton.ok_or_else(|| {
                FreeVpnError::Storage("аккаунт ProtonVPN потерян после обновления".to_owned())
            })?;
            Ok((account, public))
        },
    );
    let finished = loop {
        tokio::select! {
            joined = &mut task => break joined,
            maybe_req = persist_rx.recv() => {
                let Some(req) = maybe_req else { continue };
                let ProtonRotatePersist {
                    expected_uid,
                    expected_public_key,
                    expected_access,
                    expected_refresh,
                    updated_access,
                    updated_refresh,
                    reply,
                } = req;
                let result = st
                    .update(move |d| {
                        crate::proton::apply_proton_credential_rotation(
                            d,
                            &expected_uid,
                            &expected_public_key,
                            &expected_access,
                            &expected_refresh,
                            &updated_access,
                            &updated_refresh,
                        )
                    })
                    .await;
                let _ = reply.send(result);
            }
        }
    };
    let (account, _public) = finished
        .map_err(|e| FreeVpnError::Storage(format!("операция прервана: {e}")))?
        ?;
    let public = st
        .update(move |d| crate::proton::commit_refreshed_proton_account(d, account))
        .await?;
    st.publish("proton_refreshed").await;
    Ok(Json(public))
}

async fn proton_delete(State(st): State<St>) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    let _lock = st.op_lock.lock().await;
    let data = st.data();
    let snapshot = runtime::snapshot(&st.core, &data).await?;
    st.update(move |d| ProtonService::delete(d, &snapshot)).await?;
    st.publish("proton_deleted").await;
    Ok(Json(json!({"deleted": true})))
}
