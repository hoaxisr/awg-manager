//! HTTP API модуля `freevpn` за прокси ядра (`/api/m/freevpn/*`, только WARP).
//! Ответы — голый JSON (`camelCase`), ошибки — `{"code","message","details"?}` без секретов.

use std::collections::BTreeSet;
use std::sync::Arc;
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

use crate::data::{
    ModuleData, PENDING_CREATE_PREFIX, PendingCreateAccount, PendingOpKind, PendingTunnelOp,
};
use crate::error::FreeVpnError;
use crate::fetch::{self, FetchClient, FetchRoute};
use crate::log;
use crate::runtime::{self, CoreWriteError};
use crate::warp::{
    self, ApplyRequest, ApplyResult, AwgParams, ConfigPatch, ExportRequest, ExportResult,
    FreeVpnConfig, PreparedWarpSwap, Protocol, PublicWarpAccount, RegisterRequest, TargetMode,
    TargetsSnapshot, TunnelDirectory, WarpAccount,
};
use crate::warp_http;

pub const NAME: &str = "freevpn";
pub const RESOURCE_STATE: &str = "freevpn.state";
pub const STATUS_PATH: &str = "/api/m/freevpn/status";

#[derive(Clone)]
pub struct St {
    pub(crate) store: StoreHandle<ModuleData>,
    pub(crate) core: Core,
    pub(crate) ready: Arc<AtomicBool>,
    pub(crate) op_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) fetch: FetchClient,
}

impl St {
    pub fn new(
        store: StoreHandle<ModuleData>,
        core: Core,
        ready: Arc<AtomicBool>,
        fetch: FetchClient,
    ) -> Self {
        Self {
            store,
            core,
            ready,
            op_lock: Arc::new(tokio::sync::Mutex::new(())),
            fetch,
        }
    }

    pub fn data(&self) -> ModuleData {
        let mut data = (*self.store.get()).clone();
        data.normalize_in_place();
        data
    }

    pub async fn lock_op(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.op_lock.lock().await
    }

    /// Чистая мутация через `awgm-store::update`: при ошибке файл и состояние не меняются.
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
                let mut data = disk.clone();
                data.normalize_in_place();
                let out = f(&mut data)?;
                data.normalize_in_place();
                *disk = data;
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
}

pub fn router(st: St) -> Router {
    Router::new()
        .route(STATUS_PATH, get(status))
        .route("/api/m/freevpn/state", get(state_get))
        .route("/api/m/freevpn/targets", get(targets_get))
        .route("/api/m/freevpn/account/register", post(account_register))
        .route("/api/m/freevpn/account/import", post(account_import))
        .route("/api/m/freevpn/account/license", post(account_license))
        .route("/api/m/freevpn/account/address", post(account_address))
        .route("/api/m/freevpn/account/delete", post(account_delete))
        .route("/api/m/freevpn/apply", post(apply_post))
        .route("/api/m/freevpn/export", post(export_post))
        .route("/api/m/freevpn/config", post(config_post))
        .fallback(|| async { Fail::common(Code::NotFound, "нет такого пути") })
        .method_not_allowed_fallback(|| async {
            Fail::common(Code::MethodNotAllowed, "метод не поддерживается")
        })
        .layer(middleware::from_fn(same_version))
        .with_state(st)
}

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
        let status =
            StatusCode::from_u16(e.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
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

async fn same_version(req: Request, next: Next) -> Response {
    let got = req
        .headers()
        .get(HEADER_CORE_VERSION)
        .and_then(|v| v.to_str().ok());
    if got != Some(VERSION) {
        let msg = format!(
            "версия ядра {}, модуля {VERSION}",
            got.unwrap_or("не указана")
        );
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

fn raw(b: Result<Bytes, BytesRejection>) -> Result<Bytes, Fail> {
    b.map_err(|e| match e.status() {
        StatusCode::PAYLOAD_TOO_LARGE => {
            Fail::common(Code::BodyTooLarge, "тело запроса длиннее 2 МиБ")
        }
        _ => Fail::common(Code::InvalidBody, e.body_text()),
    })
}

fn parse_body<T: DeserializeOwned>(b: Result<Bytes, BytesRejection>) -> Result<T, Fail> {
    serde_json::from_slice(&raw(b)?).map_err(|e| Fail::common(Code::InvalidBody, e.to_string()))
}

fn parse_optional_body<T: DeserializeOwned + Default>(
    b: Result<Bytes, BytesRejection>,
) -> Result<T, Fail> {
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

fn next_pending_id() -> String {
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
    format!(
        "{PENDING_CREATE_PREFIX}{:016x}",
        nanos.wrapping_mul(1_000_003).wrapping_add(seq)
    )
}

fn parse_optional_route(
    raw_ifname: &str,
    raw_dns: &[String],
) -> Result<Option<(String, Vec<String>)>, Fail> {
    fetch::validate_interface_route(raw_ifname, raw_dns)
        .map_err(|e| FreeVpnError::InvalidInput(e).into())
}

fn effective_warp_route(
    explicit: Option<(String, Vec<String>)>,
    config: &FreeVpnConfig,
    account: Option<&WarpAccount>,
) -> Option<(String, Vec<String>)> {
    explicit
        .or_else(|| account.and_then(|a| a.api_route.as_ref()).map(FetchRoute::to_tuple))
        .or_else(|| config.warp_api_route.as_ref().map(FetchRoute::to_tuple))
}

fn effective_new_warp_route(
    explicit: Option<(String, Vec<String>)>,
    config: &FreeVpnConfig,
    account: Option<&WarpAccount>,
) -> Option<(String, Vec<String>)> {
    explicit
        .or_else(|| config.warp_api_route.as_ref().map(FetchRoute::to_tuple))
        .or_else(|| account.and_then(|a| a.api_route.as_ref()).map(FetchRoute::to_tuple))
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
    tunnel_accounts: Vec<PublicTunnelAccount>,
    config: FreeVpnConfig,
    owned: Vec<String>,
    pending_ops: Vec<PendingTunnelOp>,
    fetch_available: bool,
    ready: bool,
}

async fn state_get(State(st): State<St>) -> Result<Json<StateOut>, Fail> {
    require_ready(&st)?;
    let data = st.data();
    let out = StateOut {
        account: data.account.as_ref().map(WarpAccount::to_public),
        tunnel_accounts: data
            .tunnel_accounts
            .iter()
            .map(|ta| PublicTunnelAccount {
                tunnel_mode: ta.tunnel_mode,
                tunnel_id: ta.tunnel_id.clone(),
                account: ta.account.to_public(),
            })
            .collect(),
        config: data.config,
        owned: data.owned,
        pending_ops: data.pending_ops,
        fetch_available: st.fetch.is_available(),
        ready: true,
    };
    Ok(Json(out))
}

async fn targets_get(State(st): State<St>) -> Result<Json<TargetsSnapshot>, Fail> {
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
    relay_url: String,
    #[serde(default, alias = "interface")]
    ifname: String,
    #[serde(default)]
    dns: Vec<String>,
}

async fn account_register(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicWarpAccount>, Fail> {
    require_ready(&st)?;
    let body: RegisterBody = parse_optional_body(b)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;
    warp::normalize_relay_base_url(&body.relay_url)?;

    let (public, retired, config_for_retire) = {
        let _lock = st.op_lock.lock().await;
        let data = st.data();
        if let Some(existing) = &data.account
            && !body.force
        {
            return Ok(Json(existing.to_public()));
        }
        let route =
            effective_new_warp_route(explicit_route.clone(), &data.config, data.account.as_ref());
        let req = RegisterRequest {
            force: body.force,
            relay_url: body.relay_url,
        };
        let snapshot = if data.account.is_some() && req.force {
            Some(runtime::snapshot(&st.core, &data).await?)
        } else {
            None
        };
        let secret = warp_http::random_secret_bytes()?;
        let now = unix_now();
        let dir: Option<&(dyn TunnelDirectory + Sync)> = snapshot
            .as_ref()
            .map(|s| s as &(dyn TunnelDirectory + Sync));
        let plan = warp_http::register_account(
            &st.fetch,
            &data,
            dir,
            &req,
            secret,
            now,
            route.clone(),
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
            drop(_lock);
            if fresh_created
                && let Err(del) = warp_http::retire_account(&st.fetch, &cleanup_account, route).await
            {
                log::warn(format_args!(
                    "новая регистрация WARP не снята удалённо после сбоя записи: {}",
                    del.short_reason()
                ));
            }
            return Err(err.into());
        }
        (public, retired, data.config)
    };

    if let Some(old) = &retired {
        let retire_route = effective_warp_route(explicit_route, &config_for_retire, Some(old));
        if let Err(err) = warp_http::retire_account(&st.fetch, old, retire_route).await {
            log::warn(format_args!(
                "прежняя регистрация WARP не снята удалённо: {}",
                err.short_reason()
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
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        raw: String,
        #[serde(default, alias = "interface")]
        ifname: String,
        #[serde(default)]
        dns: Vec<String>,
    }
    let body: Body = parse_body(b)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;
    let now = unix_now();

    let (account, retired, config_for_retire) = {
        let _lock = st.op_lock.lock().await;
        let data = st.data();
        let snapshot = runtime::snapshot(&st.core, &data).await?;
        let raw = body.raw;
        let (account, retired) = st
            .update(move |d| {
                let out = warp::import_account(d, &snapshot, &raw, now)?;
                Ok((out.account, out.retired_account))
            })
            .await?;
        (account, retired, data.config)
    };

    if let Some(old) = &retired {
        let retire_route = effective_warp_route(explicit_route, &config_for_retire, Some(old));
        if let Err(err) = warp_http::retire_account(&st.fetch, old, retire_route).await {
            log::warn(format_args!(
                "прежняя регистрация WARP не снята удалённо: {}",
                err.short_reason()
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

    let public = {
        let _lock = st.op_lock.lock().await;
        let data = st.data();
        let route = effective_warp_route(explicit_route, &data.config, data.account.as_ref());
        let (next, public) =
            warp_http::prepare_set_license(&st.fetch, &data, &body.license, route).await?;
        st.update(move |d| {
            d.account = Some(next);
            Ok::<_, FreeVpnError>(())
        })
        .await?;
        public
    };
    st.publish("account_license").await;
    Ok(Json(public))
}

async fn account_address(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicWarpAccount>, Fail> {
    require_ready(&st)?;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        address: String,
    }
    let body: Body = parse_body(b)?;

    let public = {
        let _lock = st.op_lock.lock().await;
        let data = st.data();
        let snapshot = runtime::snapshot(&st.core, &data).await?;
        st.update(move |d| warp::set_address(d, &snapshot, &body.address))
            .await?
    };
    st.publish("account_address").await;
    Ok(Json(public))
}

async fn account_delete(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    #[derive(Default, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        #[serde(default, alias = "interface")]
        ifname: String,
        #[serde(default)]
        dns: Vec<String>,
    }
    let body: Body = parse_optional_body(b)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;

    let (retired, config_for_retire) = {
        let _lock = st.op_lock.lock().await;
        let data = st.data();
        let snapshot = runtime::snapshot(&st.core, &data).await?;
        let retired = st
            .update(move |d| warp::delete_account(d, &snapshot))
            .await?;
        (retired, data.config)
    };

    if let Some(old) = &retired {
        let retire_route = effective_warp_route(explicit_route, &config_for_retire, Some(old));
        if let Err(err) = warp_http::retire_account(&st.fetch, old, retire_route).await {
            log::warn(format_args!(
                "удалённая регистрация WARP не снята удалённо: {}",
                err.short_reason()
            ));
        }
    }
    st.publish("account_deleted").await;
    Ok(Json(json!({"deleted": true})))
}

async fn config_post(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<FreeVpnConfig>, Fail> {
    require_ready(&st)?;
    let patch: ConfigPatch = parse_body(b)?;
    let saved = {
        let _lock = st.op_lock.lock().await;
        st.update(move |d| warp::apply_config_patch(d, patch)).await?
    };
    st.publish("config_saved").await;
    Ok(Json(saved))
}

async fn export_post(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<ExportResult>, Fail> {
    require_ready(&st)?;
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
        awg: Option<AwgParams>,
        #[serde(default)]
        target_id: String,
        #[serde(default)]
        mode: Option<TargetMode>,
    }
    let body: Body = parse_body(b)?;
    let req = ExportRequest {
        endpoint: body.endpoint,
        colo: body.colo,
        protocol: body.protocol,
        mtu: body.mtu,
        awg: body.awg,
    };
    let _lock = st.op_lock.lock().await;
    let data = st.data();
    let result = if body.target_id.trim().is_empty() {
        warp::export_conf(&data, &req)?
    } else {
        warp::export_tunnel_conf(
            &data,
            body.mode.unwrap_or(TargetMode::Kernel),
            body.target_id.trim(),
            &req,
        )?
    };
    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApplyApiRequest {
    action: String,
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
    awg: Option<AwgParams>,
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

async fn apply_post(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<ApplyResult>, Fail> {
    require_ready(&st)?;
    let body: ApplyApiRequest = parse_body(b)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;
    let req = ApplyRequest {
        action: body.action,
        endpoint: body.endpoint,
        colo: body.colo,
        mode: body.mode,
        target_id: body.target_id,
        name: body.name,
        address_v4: body.address_v4,
        protocol: body.protocol,
        awg: body.awg,
        reuse_account: body.reuse_account,
    };
    let now = unix_now();
    let result = match req.action.as_str() {
        "create" => warp_create(&st, req, explicit_route, now).await?,
        "swap" => warp_swap(&st, req, now).await?,
        _ => {
            return Err(FreeVpnError::InvalidInput(
                "action должен быть create или swap".to_owned(),
            )
            .into());
        }
    };
    Ok(Json(result))
}

async fn warp_create(
    st: &St,
    req: ApplyRequest,
    explicit_route: Option<(String, Vec<String>)>,
    now: i64,
) -> Result<ApplyResult, FreeVpnError> {
    warp::valid_endpoint(&req.endpoint)?;
    let protocol = Protocol::parse(&req.protocol)?;
    if req.mode == TargetMode::Native && protocol == Protocol::Wg {
        return Err(FreeVpnError::IncompatibleProtocol(
            "тип Native WG требует протокол AmneziaWG".to_owned(),
        ));
    }

    let (result, retired_accounts, config_for_retire) = {
        let _lock = st.op_lock.lock().await;
        let data = st.data();
        if data.has_pending_create() {
            return Err(FreeVpnError::Conflict(
                "уже выполняется создание туннеля WARP — дождитесь завершения".to_owned(),
            ));
        }
        let create_route =
            effective_new_warp_route(explicit_route.clone(), &data.config, data.account.as_ref());
        let snapshot = runtime::snapshot(&st.core, &data).await?;
        let known_ids: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
        let plan = if req.reuse_account {
            warp::prepare_create_reuse_account(&data, &snapshot, &req)?
        } else {
            let secret = warp_http::random_secret_bytes()?;
            warp_http::prepare_create_new_account(
                &st.fetch,
                &data,
                &snapshot,
                &req,
                secret,
                now,
                create_route.clone(),
            )
            .await?
        };

        let body = match runtime::conf_to_create_body(plan.name(), plan.mode(), plan.conf()) {
            Ok(body) => body,
            Err(err) => {
                drop(_lock);
                warp_http::rollback_create_plan(&st.fetch, &plan, create_route.clone()).await;
                return Err(err);
            }
        };

        let pending_id = next_pending_id();
        let pending_op = PendingTunnelOp {
            kind: PendingOpKind::WarpCreate,
            target_mode: plan.mode(),
            target_id: pending_id.clone(),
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
                drop(_lock);
                warp_http::rollback_create_plan(&st.fetch, &plan, create_route.clone()).await;
                return Err(err);
            }
        }

        let created = match st.core.create_tunnel(&body).await {
            Ok(id) => runtime::created_tunnel_ref(plan.mode(), &id.to_string(), plan.name()),
            Err(e) => match runtime::write_error(e) {
                CoreWriteError::Definite(err) => {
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
                    drop(_lock);
                    warp_http::rollback_create_plan(&st.fetch, &plan, create_route.clone()).await;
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
                                let pid = pending_id.clone();
                                if let Err(ce) = st
                                    .update(move |d| {
                                        d.clear_matching_pending_op(&op);
                                        d.take_pending_create_account(&pid);
                                        Ok(())
                                    })
                                    .await
                                {
                                    log::warn(format_args!(
                                        "маркер pending создания не снят: {ce}"
                                    ));
                                }
                                drop(_lock);
                                warp_http::rollback_create_plan(
                                    &st.fetch,
                                    &plan,
                                    create_route.clone(),
                                )
                                .await;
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
                Ok::<_, FreeVpnError>(exec_commit.commit_to_data(d))
            })
            .await
        {
            Ok(result) => result,
            Err(err) => {
                log::warn(format_args!(
                    "туннель WARP создан в ядре, но финальная запись данных не удалась (ожидает сверки): {}",
                    executed.tunnel_id()
                ));
                return Err(err);
            }
        };
        (result, retired_accounts, data.config)
    };

    for old in &retired_accounts {
        let retire_route = effective_warp_route(explicit_route.clone(), &config_for_retire, Some(old));
        if let Err(err) = warp_http::retire_account(&st.fetch, old, retire_route).await {
            log::warn(format_args!(
                "прежняя регистрация WARP не снята удалённо: {}",
                err.short_reason()
            ));
        }
    }
    st.publish("apply_create").await;
    Ok(result)
}

async fn warp_swap(st: &St, req: ApplyRequest, now: i64) -> Result<ApplyResult, FreeVpnError> {
    let result = {
        let _lock = st.op_lock.lock().await;
        let data = st.data();
        let snapshot = runtime::snapshot(&st.core, &data).await?;
        let prepared = PreparedWarpSwap::prepare(&data, &snapshot, &req, now)?;
        {
            let p = prepared.clone();
            st.update(move |d| p.record_pending(d)).await?;
        }

        let data_now = st.data();
        let fresh = match runtime::snapshot(&st.core, &data_now).await {
            Ok(s) => s,
            Err(err) => {
                let abort = prepared.clone();
                if let Err(ce) = st
                    .update(move |d| {
                        abort.abort_pending(d);
                        Ok(())
                    })
                    .await
                {
                    log::warn(format_args!("маркер pending не снят: {ce}"));
                }
                return Err(err);
            }
        };
        if let Err(err) = prepared.verify_fresh(&data_now, &fresh) {
            let abort = prepared.clone();
            if let Err(ce) = st
                .update(move |d| {
                    abort.abort_pending(d);
                    Ok(())
                })
                .await
            {
                log::warn(format_args!("маркер pending не снят: {ce}"));
            }
            return Err(err);
        }

        let raw_t = fresh
            .raw_tunnel(prepared.pending.target_mode, &prepared.pending.target_id)
            .ok_or_else(|| {
                FreeVpnError::TunnelsUnavailable("туннель исчез из снимка перед обновлением".to_owned())
            })?;
        let tunnel_id = runtime::tunnel_id(&prepared.pending.target_id)?;
        let body =
            runtime::build_swap_body(&raw_t, &prepared.pending.target_endpoint, &prepared.swap_opts);
        let body = serde_json::to_value(&body)
            .map_err(|e| FreeVpnError::InvalidInput(format!("тело PUT: {e}")))?;

        if let Err(e) = st.core.edit_tunnel(&tunnel_id, &body).await {
            return match runtime::write_error(e) {
                CoreWriteError::Definite(err) => {
                    let abort = prepared.clone();
                    if let Err(ce) = st
                        .update(move |d| {
                            abort.abort_pending(d);
                            Ok(())
                        })
                        .await
                    {
                        log::warn(format_args!("маркер pending не снят: {ce}"));
                    }
                    Err(err)
                }
                CoreWriteError::Ambiguous(err) => Err(err),
            };
        }

        let mut final_name = prepared.current_name.clone();
        if let Some(new_name) = &prepared.new_name {
            match st
                .core
                .edit_tunnel(&tunnel_id, &json!({"name": new_name}))
                .await
            {
                Ok(()) => final_name = new_name.clone(),
                Err(e) => log::warn(format_args!("туннель переименован не в ядре: {e}")),
            }
        }

        let op_done = prepared.pending.clone();
        st.update(move |d| {
            d.clear_matching_pending_op(&op_done);
            Ok(())
        })
        .await?;
        prepared.finish(final_name)
    };

    st.publish("apply_swap").await;
    Ok(result)
}
