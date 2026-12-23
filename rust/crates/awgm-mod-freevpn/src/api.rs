//! HTTP API модуля `freevpn` за прокси ядра (`/api/m/freevpn/*`, только WARP).
//! Ответы — голый JSON (`camelCase`), ошибки — `{"code","message","details"?}` без секретов.
//! Все мутирующие операции вынесены в `tokio::spawn`, чтобы переживать обрыв запроса клиентом (п. 1).

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use awgm_proto::core::Core;
use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::{HEADER_CORE_VERSION, VERSION};
use awgm_store::StoreHandle;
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
use tokio::sync::mpsc;

use crate::data::{ModuleData, PendingCreate, read_store, update_store};
use crate::error::FreeVpnError;
use crate::fetch::{self, FetchClient, FetchRoute};
use crate::log;
use crate::module;
use crate::runtime::{self, CoreWriteError};
use crate::warp::{
    self, ApplyRequest, ApplyResult, AwgParams, ConfigPatch, ExportRequest, ExportResult,
    FreeVpnConfig, PreparedWarpSwap, Protocol, PublicWarpAccount, RegisterRequest, TargetMode,
    TargetsSnapshot, WarpAccount,
};
use crate::warp_http::{self, CreateNewParams, RegisterParams};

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
    retire_tx: Arc<std::sync::Mutex<Option<mpsc::UnboundedSender<WarpAccount>>>>,
    op_tx: Arc<std::sync::Mutex<Option<mpsc::Sender<()>>>>,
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
            retire_tx: Arc::new(std::sync::Mutex::new(None)),
            op_tx: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    pub fn data(&self) -> ModuleData {
        read_store(&self.store)
    }

    /// Чистая мутация через `awgm-store::update`: при ошибке файл и состояние не меняются.
    pub async fn update<T, F>(&self, f: F) -> Result<T, FreeVpnError>
    where
        T: Send + 'static,
        F: FnOnce(&mut ModuleData) -> Result<T, FreeVpnError> + Send + 'static,
    {
        update_store(&self.store, f).await
    }

    pub(crate) fn set_retire_tx(&self, tx: Option<mpsc::UnboundedSender<WarpAccount>>) {
        if let Ok(mut guard) = self.retire_tx.lock() {
            *guard = tx;
        }
    }

    pub(crate) fn set_op_tx(&self, tx: Option<mpsc::Sender<()>>) {
        if let Ok(mut guard) = self.op_tx.lock() {
            *guard = tx;
        }
    }

    fn op_guard(&self) -> Option<mpsc::Sender<()>> {
        self.op_tx.lock().ok().and_then(|guard| guard.clone())
    }

    pub(crate) fn enqueue_retire(&self, account: WarpAccount) {
        if let Ok(guard) = self.retire_tx.lock()
            && let Some(tx) = guard.as_ref()
        {
            let _ = tx.send(account);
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

fn parse_optional_route(
    raw_ifname: &str,
    raw_dns: &[String],
) -> Result<Option<(String, Vec<String>)>, Fail> {
    fetch::validate_interface_route(raw_ifname, raw_dns)
        .map_err(|e| FreeVpnError::InvalidInput(e).into())
}

/// П. 4: маршрут берётся только из текущего запроса или из настроек `config.warpApiRoute`.
fn effective_warp_route(
    explicit: Option<(String, Vec<String>)>,
    config: &FreeVpnConfig,
) -> Option<(String, Vec<String>)> {
    explicit.or_else(|| config.warp_api_route.as_ref().map(FetchRoute::to_tuple))
}

/// П. 1: выносит мутирующую операцию вместе с записью в отдельную задачу Tokio;
/// закрытие HTTP-соединения клиентом отбрасывает только ожидание `JoinHandle`.
/// Удерживает `op_guard`, чтобы остановка модуля дождалась завершения отцепленной операции.
async fn spawn_op<T, F, Fut>(st: St, f: F) -> Result<T, Fail>
where
    T: Send + 'static,
    F: FnOnce(St) -> Fut,
    Fut: Future<Output = Result<T, FreeVpnError>> + Send + 'static,
{
    let guard = st.op_guard();
    let fut = f(st);
    tokio::spawn(async move {
        let _guard = guard;
        fut.await
    })
    .await
    .map_err(|_| Fail::common(Code::Internal, "внутренняя ошибка операции"))?
    .map_err(Fail::from)
}

/// Под `op_lock` сводит незавершённое `pending_create` со снимком ядра до проверок
/// занятости ключа и владения, затем перечитывает состояние и снимок.
async fn reconcile_pending_if_any(
    st: &St,
    data: &mut ModuleData,
    snapshot: &mut runtime::SnapshotDir,
) -> Result<(), FreeVpnError> {
    if data.pending_create.is_some() {
        let snap_rec = snapshot.clone();
        let retired = st
            .update(move |d| Ok(module::reconcile_pending_create(d, &snap_rec)))
            .await?;
        for acct in retired {
            st.enqueue_retire(acct);
        }
        *data = st.data();
        *snapshot = runtime::snapshot(&st.core, data).await?;
    }
    Ok(())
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
        fetch_available: st.fetch.is_available(),
        ready: true,
    };
    Ok(Json(out))
}

async fn targets_get(State(st): State<St>) -> Result<Json<TargetsSnapshot>, Fail> {
    require_ready(&st)?;
    let data = st.data();
    let snapshot = runtime::snapshot(&st.core, &data).await?;
    Ok(Json(snapshot.into_targets_snapshot()))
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

    let public = spawn_op(st, move |st| async move {
        let (outcome, config_for_retire) = {
            let _lock = st.op_lock.lock().await;
            let mut data = st.data();
            if let Some(existing) = &data.account
                && !body.force
            {
                return Ok(existing.to_public());
            }
            let route = effective_warp_route(explicit_route.clone(), &data.config);
            let req = RegisterRequest {
                force: body.force,
                relay_url: body.relay_url,
            };
            let snapshot = if data.account.is_some() && req.force {
                let mut snap = runtime::snapshot(&st.core, &data).await?;
                reconcile_pending_if_any(&st, &mut data, &mut snap).await?;
                Some(snap)
            } else {
                None
            };
            let secret = warp_http::random_secret_bytes()?;
            let now = unix_now();
            let tunnels = snapshot
                .as_ref()
                .map(runtime::SnapshotDir::tunnels)
                .unwrap_or(&[]);
            let outcome = warp_http::register_account(
                &st.fetch,
                &st.store,
                RegisterParams {
                    tunnels,
                    req: &req,
                    secret,
                    now_unix: now,
                    route,
                },
            )
            .await?;
            (outcome, data.config)
        };

        for acct in outcome.abandoned {
            st.enqueue_retire(acct);
        }
        if let Some(old) = &outcome.retired_account {
            let retire_route = effective_warp_route(explicit_route, &config_for_retire);
            if let Err(err) = warp_http::retire_account(&st.fetch, old, retire_route).await {
                log::warn(format_args!(
                    "прежняя регистрация WARP не снята удалённо: {}",
                    err.short_reason()
                ));
            }
        }
        st.publish("account_registered").await;
        Ok(outcome.account)
    })
    .await?;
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

    let account = spawn_op(st, move |st| async move {
        let (account, retired, config_for_retire) = {
            let _lock = st.op_lock.lock().await;
            let mut data = st.data();
            let mut snapshot = runtime::snapshot(&st.core, &data).await?;
            reconcile_pending_if_any(&st, &mut data, &mut snapshot).await?;
            let raw = body.raw;
            // П. 4: маршрут, указанный при импорте, сохраняем в config.warpApiRoute.
            let save_route = explicit_route.as_ref().map(|(ifname, dns)| FetchRoute {
                ifname: ifname.clone(),
                dns: dns.clone(),
            });
            st.update(move |d| {
                let out = warp::import_account(d, snapshot.tunnels(), &raw, now)?;
                if let Some(route) = save_route {
                    d.config.warp_api_route = Some(route);
                }
                Ok((out.account, out.retired_account, d.config.clone()))
            })
            .await?
        };

        if let Some(old) = &retired {
            let retire_route = effective_warp_route(explicit_route, &config_for_retire);
            if let Err(err) = warp_http::retire_account(&st.fetch, old, retire_route).await {
                log::warn(format_args!(
                    "прежняя регистрация WARP не снята удалённо: {}",
                    err.short_reason()
                ));
            }
        }
        st.publish("account_imported").await;
        Ok(account)
    })
    .await?;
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

    let public = spawn_op(st, move |st| async move {
        let public = {
            let _lock = st.op_lock.lock().await;
            let data = st.data();
            let route = effective_warp_route(explicit_route, &data.config);
            warp_http::set_license(&st.fetch, &st.store, &body.license, route).await?
        };
        st.publish("account_license").await;
        Ok(public)
    })
    .await?;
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

    let public = spawn_op(st, move |st| async move {
        let public = {
            let _lock = st.op_lock.lock().await;
            let data = st.data();
            let snapshot = runtime::snapshot(&st.core, &data).await?;
            st.update(move |d| warp::set_address(d, snapshot.used_ipv4(), &body.address))
                .await?
        };
        st.publish("account_address").await;
        Ok(public)
    })
    .await?;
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

    spawn_op(st, move |st| async move {
        let (retired, config_for_retire) = {
            let _lock = st.op_lock.lock().await;
            let mut data = st.data();
            let mut snapshot = runtime::snapshot(&st.core, &data).await?;
            reconcile_pending_if_any(&st, &mut data, &mut snapshot).await?;
            let retired = st
                .update(move |d| warp::delete_account(d, snapshot.tunnels()))
                .await?;
            (retired, data.config)
        };

        if let Some(old) = &retired {
            let retire_route = effective_warp_route(explicit_route, &config_for_retire);
            if let Err(err) = warp_http::retire_account(&st.fetch, old, retire_route).await {
                log::warn(format_args!(
                    "удалённая регистрация WARP не снята удалённо: {}",
                    err.short_reason()
                ));
            }
        }
        st.publish("account_deleted").await;
        Ok(())
    })
    .await?;
    Ok(Json(json!({"deleted": true})))
}

async fn config_post(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<FreeVpnConfig>, Fail> {
    require_ready(&st)?;
    let patch: ConfigPatch = parse_body(b)?;
    let saved = spawn_op(st, move |st| async move {
        let saved = {
            let _lock = st.op_lock.lock().await;
            st.update(move |d| warp::apply_config_patch(d, patch)).await?
        };
        st.publish("config_saved").await;
        Ok(saved)
    })
    .await?;
    Ok(Json(saved))
}

/// П. 5: `/export` только читает снимок состояния и не берёт `op_lock`.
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
        "create" => {
            warp::valid_endpoint(&req.endpoint)?;
            let protocol = Protocol::parse(&req.protocol)?;
            if req.mode == TargetMode::Native && protocol == Protocol::Wg {
                return Err(FreeVpnError::IncompatibleProtocol(
                    "тип Native WG требует протокол AmneziaWG".to_owned(),
                )
                .into());
            }
            spawn_op(st, move |st| async move {
                warp_create(&st, req, explicit_route, now).await
            })
            .await?
        }
        "swap" => {
            warp::valid_endpoint(&req.endpoint)?;
            spawn_op(st, move |st| async move { warp_swap(&st, req).await }).await?
        }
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
    let (result, retired_accounts, abandoned_accounts, config_for_retire) = {
        let _lock = st.op_lock.lock().await;
        let mut data = st.data();
        let mut snapshot = runtime::snapshot(&st.core, &data).await?;

        // П. 1: под op_lock другого активного создания нет — если на диске остался хвост
        // pending_create от прежнего сбоя, сводим его с ядром вместо ложного 409.
        reconcile_pending_if_any(st, &mut data, &mut snapshot).await?;

        let create_route = effective_warp_route(explicit_route.clone(), &data.config);
        let known_ids: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
        let (plan, abandoned) = if req.reuse_account {
            let plan = warp::prepare_create_reuse_account(
                &data,
                snapshot.tunnels(),
                snapshot.used_ipv4(),
                &req,
            )?;
            let pending = PendingCreate {
                tunnel_mode: plan.mode(),
                account: plan.tunnel_account().clone(),
                temp_created: false,
            };
            st.update(move |d| {
                d.pending_create = Some(pending);
                Ok(())
            })
            .await?;
            (plan, Vec::new())
        } else {
            let secret = warp_http::random_secret_bytes()?;
            warp_http::prepare_create_new_account(
                &st.fetch,
                &st.store,
                CreateNewParams {
                    tunnels: snapshot.tunnels(),
                    used_ipv4: snapshot.used_ipv4(),
                    req: &req,
                    secret,
                    now_unix: now,
                    route: create_route.clone(),
                },
            )
            .await?
        };

        let body = match runtime::build_create_body(&plan) {
            Ok(body) => body,
            Err(err) => {
                let _ = st
                    .update(|d| {
                        d.pending_create = None;
                        Ok(())
                    })
                    .await;
                drop(_lock);
                for acct in abandoned {
                    st.enqueue_retire(acct);
                }
                warp_http::rollback_create_plan(&st.fetch, &plan, create_route).await;
                return Err(err);
            }
        };

        let created = match st.core.create_tunnel(&body).await {
            Ok(id) => runtime::created_tunnel_ref(plan.mode(), &id.to_string(), plan.name()),
            Err(e) => match runtime::write_error(e) {
                CoreWriteError::Definite(err) => {
                    if let Err(ce) = st
                        .update(|d| {
                            d.pending_create = None;
                            Ok(())
                        })
                        .await
                    {
                        log::warn(format_args!("маркер pending создания не снят: {ce}"));
                    }
                    drop(_lock);
                    for acct in abandoned {
                        st.enqueue_retire(acct);
                    }
                    warp_http::rollback_create_plan(&st.fetch, &plan, create_route).await;
                    return Err(err);
                }
                CoreWriteError::Ambiguous(err) => {
                    let data_now = st.data();
                    match runtime::snapshot(&st.core, &data_now).await {
                        Ok(fresh) => {
                            if let Some(found) = fresh.find_created_tunnel(&known_ids) {
                                found
                            } else {
                                if let Err(ce) = st
                                    .update(|d| {
                                        d.pending_create = None;
                                        Ok(())
                                    })
                                    .await
                                {
                                    log::warn(format_args!(
                                        "маркер pending создания не снят: {ce}"
                                    ));
                                }
                                drop(_lock);
                                for acct in abandoned {
                                    st.enqueue_retire(acct);
                                }
                                warp_http::rollback_create_plan(&st.fetch, &plan, create_route)
                                    .await;
                                return Err(err);
                            }
                        }
                        Err(_) => {
                            drop(_lock);
                            for acct in abandoned {
                                st.enqueue_retire(acct);
                            }
                            return Err(err);
                        }
                    }
                }
            },
        };

        let executed = Arc::new(plan.finish(created));
        let retired_accounts = executed.retired_accounts().to_vec();
        let exec_commit = executed.clone();
        let result = match st
            .update(move |d| {
                d.pending_create = None;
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
        (result, retired_accounts, abandoned, data.config)
    };

    for acct in abandoned_accounts {
        st.enqueue_retire(acct);
    }
    for old in &retired_accounts {
        let retire_route = effective_warp_route(explicit_route.clone(), &config_for_retire);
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

async fn warp_swap(st: &St, req: ApplyRequest) -> Result<ApplyResult, FreeVpnError> {
    let result = {
        let _lock = st.op_lock.lock().await;
        let mut data = st.data();
        let mut snapshot = runtime::snapshot(&st.core, &data).await?;
        reconcile_pending_if_any(st, &mut data, &mut snapshot).await?;
        let target_id = req.target_id.trim();
        let tun = snapshot.get_tunnel(req.mode, target_id)?;
        let prepared = PreparedWarpSwap::prepare(&data, &tun, &req)?;

        let raw_t = snapshot
            .raw_tunnel(prepared.target_mode, &prepared.target_id)
            .ok_or_else(|| {
                FreeVpnError::TunnelsUnavailable("туннель исчез из снимка перед обновлением".to_owned())
            })?;
        let tunnel_id = runtime::tunnel_id(&prepared.target_id)?;
        let body =
            runtime::build_swap_body(&raw_t, &prepared.target_endpoint, &prepared.swap_opts);
        let body = serde_json::to_value(&body)
            .map_err(|e| FreeVpnError::InvalidInput(format!("тело PUT: {e}")))?;

        if let Err(e) = st.core.edit_tunnel(&tunnel_id, &body).await {
            return match runtime::write_error(e) {
                CoreWriteError::Definite(err) | CoreWriteError::Ambiguous(err) => Err(err),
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
        prepared.finish(final_name)
    };

    st.publish("apply_swap").await;
    Ok(result)
}
