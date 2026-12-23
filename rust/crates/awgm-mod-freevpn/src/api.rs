//! HTTP API модуля `freevpn` за прокси ядра (`/api/m/freevpn/*`, только WARP).
//! Ответы — голый JSON (`camelCase`), ошибки — `{"code","message","details"?}` без секретов.
//! Все мутирующие операции вынесены в `tokio::spawn`, чтобы переживать обрыв запроса клиентом.

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use awgm_proto::core::Core;
use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::{HEADER_CORE_VERSION, VERSION, log};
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

use crate::data::{ModuleData, PendingCreate, read_store, same_account_identity, update_store};
use crate::error::FreeVpnError;
use crate::fetch::{self, FetchClient, FetchRoute};
use crate::module;
use crate::runtime::{self, CoreWriteError};
use crate::warp::{
    self, ApplyRequest, ApplyResult, AwgParams, ConfigPatch, ExportRequest, ExportResult,
    FreeVpnConfig, PreparedWarpSwap, Protocol, PublicWarpAccount, RegisterRequest, TargetMode,
    TargetsSnapshot, WarpAccount, WarpCreatePlan,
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
    retiring_ids: Arc<std::sync::Mutex<BTreeSet<String>>>,
}

struct RetireInFlightGuard {
    retiring_ids: Arc<std::sync::Mutex<BTreeSet<String>>>,
    id: String,
}

impl Drop for RetireInFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = self.retiring_ids.lock() {
            set.remove(&self.id);
        }
    }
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
            retiring_ids: Arc::new(std::sync::Mutex::new(BTreeSet::new())),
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
            if tx.send(account).is_err() {
                log::warn("очередь снятия регистраций WARP закрыта; снятие отложено");
            }
        } else {
            log::warn("очередь снятия регистраций WARP не запущена; снятие отложено");
        }
    }

    /// Единый безопасный путь снятия регистрации вне `op_lock` (общий для `RetireQueue` и HTTP-хвостов):
    /// атомарно проверяет в задаче хранилища, что запись не стала рабочим аккаунтом или аккаунтом
    /// живого туннеля и всё ещё находится в `pending_retire`, помечает ID как снимаемый на время
    /// сетевого `DELETE`, и убирает из `pending_retire` только после подтверждённого 2xx / 404.
    pub(crate) async fn retire_pending_account(
        &self,
        account: &WarpAccount,
        explicit_route: Option<(String, Vec<String>)>,
        context: &str,
    ) -> bool {
        if self.fetch.is_stopped() || !account.can_retire_remotely() {
            return false;
        }
        let check = account.clone();
        let retiring = self.retiring_ids.clone();
        let claim = self
            .update(move |d| {
                if d.is_primary_account(&check) || d.uses_tunnel_account(&check) {
                    d.remove_pending_retire(&check);
                    return Ok(None);
                }
                if !d.has_pending_retire(&check) {
                    return Ok(None);
                }
                let id = check.id.trim().to_owned();
                {
                    let mut set = retiring.lock().unwrap_or_else(|e| e.into_inner());
                    if !set.insert(id.clone()) {
                        return Ok(None);
                    }
                }
                let route = effective_warp_route(explicit_route, &d.config);
                Ok(Some((
                    RetireInFlightGuard {
                        retiring_ids: retiring,
                        id,
                    },
                    route,
                )))
            })
            .await;
        let Ok(Some((_in_flight, route))) = claim else {
            return false;
        };

        if !warp_http::retire_account_confirmed(&self.fetch, account, route, context).await {
            return false;
        }
        let done = account.clone();
        match self
            .update(move |d| Ok(d.remove_pending_retire(&done)))
            .await
        {
            Ok(removed) => removed,
            Err(e) => {
                log::warn(format_args!(
                    "не удалось убрать снятую регистрацию WARP из pendingRetire: {e}"
                ));
                false
            }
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
                details: match e {
                    FreeVpnError::KeyInUse { tunnels, .. } => Some(json!({"tunnels": tunnels})),
                    _ => None,
                },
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

/// Маршрут берётся только из текущего запроса или из настроек `config.warpApiRoute`.
fn effective_warp_route(
    explicit: Option<(String, Vec<String>)>,
    config: &FreeVpnConfig,
) -> Option<(String, Vec<String>)> {
    explicit.or_else(|| config.warp_api_route.as_ref().map(FetchRoute::to_tuple))
}

/// Выносит мутирующую операцию вместе с записью в отдельную задачу Tokio;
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

/// Под `op_lock` сводит незавершённые `pending_create` и `pending_register` со снимком ядра
/// до проверок занятости ключа и владения, затем перечитывает состояние и снимок.
async fn reconcile_pending_if_any(
    st: &St,
    data: &mut ModuleData,
    snapshot: &mut runtime::SnapshotDir,
) -> Result<(), FreeVpnError> {
    if data.pending_create.is_some() || data.pending_register.is_some() {
        let snap_rec = snapshot.clone();
        let retired = st
            .update(move |d| {
                let mut out = module::reconcile_pending_create(d, &snap_rec);
                out.extend(module::reconcile_pending_register(d));
                Ok(out)
            })
            .await?;
        for acct in retired {
            st.enqueue_retire(acct);
        }
        *data = st.data();
        *snapshot = runtime::snapshot(&st.core, data).await?;
    }
    Ok(())
}

/// Под `op_lock` переносит брошенный черновик `pending_register` в `pending_retire` (без `GET /tunnels`).
async fn reconcile_pending_register_if_any(
    st: &St,
    data: &mut ModuleData,
) -> Result<(), FreeVpnError> {
    if data.pending_register.is_some() {
        let retired = st
            .update(|d| Ok(module::reconcile_pending_register(d)))
            .await?;
        for acct in retired {
            st.enqueue_retire(acct);
        }
        *data = st.data();
    }
    Ok(())
}

/// Единый откат неудавшегося создания туннеля под `op_lock`: при временной регистрации сначала
/// выполняет `DELETE /reg/{id}` и стирает `pending_create` только после подтверждённого снятия;
/// при сбое `DELETE` оставляет запись на диске для последующего сведения.
async fn abort_pending_create(
    st: &St,
    lock: tokio::sync::MutexGuard<'_, ()>,
    plan: &WarpCreatePlan,
    create_route: Option<(String, Vec<String>)>,
    abandoned: Vec<WarpAccount>,
) {
    let can_clear = if plan.temp_created() && plan.tunnel_account().can_retire_remotely() {
        warp_http::rollback_create_plan(&st.fetch, plan, create_route).await
    } else {
        true
    };
    if can_clear
        && let Err(ce) = st
            .update(|d| {
                d.pending_create = None;
                Ok(())
            })
            .await
    {
        log::warn(format_args!("маркер pending создания не снят: {ce}"));
    }
    drop(lock);
    for acct in abandoned {
        st.enqueue_retire(acct);
    }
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
        let outcome = {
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
                reconcile_pending_register_if_any(&st, &mut data).await?;
                None
            };
            let secret = warp_http::random_secret_bytes()?;
            let now = unix_now();
            let tunnels = snapshot
                .as_ref()
                .map(runtime::SnapshotDir::tunnels)
                .unwrap_or(&[]);
            warp_http::register_account(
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
            .await?
        };

        for acct in outcome.abandoned {
            st.enqueue_retire(acct);
        }
        if let Some(old) = &outcome.retired_account {
            st.retire_pending_account(
                old,
                explicit_route,
                "прежняя регистрация WARP не снята удалённо",
            )
            .await;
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
        let (account, retired, stale_retired) = {
            let _lock = st.op_lock.lock().await;
            let mut data = st.data();
            let mut snapshot = runtime::snapshot(&st.core, &data).await?;
            reconcile_pending_if_any(&st, &mut data, &mut snapshot).await?;
            let raw = body.raw;
            let alive: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
            let retiring_in = st.retiring_ids.clone();
            // Маршрут, указанный при импорте, сохраняем в config.warpApiRoute.
            let save_route = explicit_route.as_ref().map(|(ifname, dns)| FetchRoute {
                ifname: ifname.clone(),
                dns: dns.clone(),
            });
            st.update(move |d| {
                let parsed = warp::parse_account_import(&raw, now)?;
                let in_flight = {
                    let retiring = retiring_in.lock().unwrap_or_else(|e| e.into_inner());
                    d.pending_retire.iter().any(|p| {
                        retiring.contains(p.id.trim()) && same_account_identity(p, &parsed)
                    })
                };
                if in_flight {
                    return Err(FreeVpnError::Conflict(
                        "снятие этой регистрации WARP ещё выполняется, повторите позже".to_owned(),
                    ));
                }
                let out = warp::import_account(d, snapshot.tunnels(), &raw, now)?;
                let stale = d.reconcile_owned(&alive);
                if let Some(prev) = &out.retired_account {
                    d.push_pending_retire(prev.clone());
                }
                if let Some(route) = save_route {
                    d.config.warp_api_route = Some(route);
                }
                Ok((out.account, out.retired_account, stale))
            })
            .await?
        };

        for acct in stale_retired {
            if retired
                .as_ref()
                .is_none_or(|r| !same_account_identity(r, &acct))
            {
                st.enqueue_retire(acct);
            }
        }
        if let Some(old) = &retired {
            st.retire_pending_account(
                old,
                explicit_route,
                "прежняя регистрация WARP не снята удалённо",
            )
            .await;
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
        let (retired, stale_retired) = {
            let _lock = st.op_lock.lock().await;
            let mut data = st.data();
            let mut snapshot = runtime::snapshot(&st.core, &data).await?;
            reconcile_pending_if_any(&st, &mut data, &mut snapshot).await?;
            let alive: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
            st.update(move |d| {
                let retired = warp::delete_account(d, snapshot.tunnels())?;
                let stale = d.reconcile_owned(&alive);
                if let Some(prev) = &retired {
                    d.push_pending_retire(prev.clone());
                }
                Ok((retired, stale))
            })
            .await?
        };

        for acct in stale_retired {
            if retired
                .as_ref()
                .is_none_or(|r| !same_account_identity(r, &acct))
            {
                st.enqueue_retire(acct);
            }
        }
        if let Some(old) = &retired {
            st.retire_pending_account(
                old,
                explicit_route,
                "удалённая регистрация WARP не снята удалённо",
            )
            .await;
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

/// `/export` только читает снимок состояния и не берёт `op_lock`.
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
    let (result, retired_accounts, abandoned_accounts) = {
        let _lock = st.op_lock.lock().await;
        let mut data = st.data();
        let mut snapshot = runtime::snapshot(&st.core, &data).await?;

        // Под op_lock другого активного создания нет — если на диске остался хвост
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
                abort_pending_create(st, _lock, &plan, create_route, abandoned).await;
                return Err(err);
            }
        };

        let created = match st.core.create_tunnel(&body).await {
            Ok(id) => runtime::created_tunnel_ref(plan.mode(), &id.to_string(), plan.name()),
            Err(e) => match runtime::write_error(e) {
                CoreWriteError::Definite(err) => {
                    abort_pending_create(st, _lock, &plan, create_route, abandoned).await;
                    return Err(err);
                }
                CoreWriteError::Ambiguous(err) => {
                    let data_now = st.data();
                    match runtime::snapshot(&st.core, &data_now).await {
                        Ok(fresh) => {
                            if let Some(found) = fresh.find_created_tunnel(&known_ids) {
                                found
                            } else {
                                abort_pending_create(st, _lock, &plan, create_route, abandoned)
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
        (result, retired_accounts, abandoned)
    };

    for acct in abandoned_accounts {
        st.enqueue_retire(acct);
    }
    for old in &retired_accounts {
        st.retire_pending_account(
            old,
            explicit_route.clone(),
            "прежняя регистрация WARP не снята удалённо",
        )
        .await;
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
        let body = runtime::build_swap_body(
            &raw_t,
            &prepared.target_endpoint,
            prepared.new_name.as_deref(),
            &prepared.swap_opts,
        );
        let body = serde_json::to_value(&body)
            .map_err(|e| FreeVpnError::InvalidInput(format!("тело PUT: {e}")))?;

        if let Err(e) = st.core.edit_tunnel(&tunnel_id, &body).await {
            return match runtime::write_error(e) {
                CoreWriteError::Definite(err) | CoreWriteError::Ambiguous(err) => Err(err),
            };
        }

        let final_name = prepared
            .new_name
            .clone()
            .unwrap_or_else(|| prepared.current_name.clone());
        prepared.finish(final_name)
    };

    st.publish("apply_swap").await;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::io::{BufRead, BufReader, Write};
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use awgm_devkit::TmpDir;
    use awgm_proto::core::Core;
    use awgm_proto::testkit::FakeCore;
    use axum::body::Bytes;
    use axum::extract::State;
    use serde_json::{Value, json};
    use tokio::sync::{mpsc, oneshot};

    use super::{NAME, St, account_register, apply_post, spawn_op};
    use crate::data::{DATA_SCHEMA_VERSION, ModuleData};
    use crate::fetch::FetchClient;
    use crate::warp::{self, TokenOrigin, WARP_PEER_PUBLIC_KEY, WarpAccount};

    async fn test_state(name: &str) -> (TmpDir, FakeCore, St) {
        test_state_with_fetch(name, FetchClient::new(None, None)).await
    }

    async fn test_state_with_fetch(name: &str, fetch: FetchClient) -> (TmpDir, FakeCore, St) {
        let dir = TmpDir::new(name);
        let fake = FakeCore::start(&dir.join("c.sock")).await;
        let core = Core::new(dir.join("c.sock"), NAME.parse().unwrap());
        let store = awgm_store::load::<ModuleData>(
            dir.join("freevpn.json"),
            DATA_SCHEMA_VERSION,
            |_| {},
        )
        .unwrap();
        let st = St::new(store, core, Arc::new(AtomicBool::new(true)), fetch);
        (dir, fake, st)
    }

    struct UnitFetch {
        _dir: TmpDir,
        client: FetchClient,
        calls: Arc<Mutex<Vec<Value>>>,
        wake_req: Option<std::fs::File>,
        worker: Option<std::thread::JoinHandle<()>>,
    }

    impl UnitFetch {
        fn new<F>(name: &str, responder: F) -> Self
        where
            F: Fn(&Value) -> (u16, String) + Send + Sync + 'static,
        {
            let dir = TmpDir::new(name);
            let req_fifo = dir.join("req.fifo");
            let resp_fifo = dir.join("resp.fifo");
            for fifo in [&req_fifo, &resp_fifo] {
                let st = Command::new("mkfifo").arg(fifo).status().expect("mkfifo");
                assert!(st.success(), "mkfifo failed");
            }
            let req_rw = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&req_fifo)
                .expect("open req.fifo");
            let wake_req = req_rw.try_clone().expect("clone req.fifo");
            let mut resp_rw = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&resp_fifo)
                .expect("open resp.fifo");

            let src = dir.join("fake-fetch.sh.src");
            let script: PathBuf = dir.join("fake-fetch.sh");
            std::fs::write(
                &src,
                format!(
                    "#!/bin/sh\n\
                     IFS= read -r line\n\
                     printf '%s\\n' \"$line\" > '{}'\n\
                     IFS= read -r rfile < '{}'\n\
                     cat \"$rfile\"\n",
                    req_fifo.display(),
                    resp_fifo.display()
                ),
            )
            .unwrap();
            let st = Command::new("install")
                .arg("-m755")
                .arg(&src)
                .arg(&script)
                .status()
                .expect("install -m755");
            assert!(st.success(), "install -m755 failed");

            let reply_dir = dir.join("replies");
            std::fs::create_dir(&reply_dir).unwrap();
            let calls = Arc::new(Mutex::new(Vec::new()));
            let calls_in = calls.clone();
            let seq = AtomicUsize::new(1);
            let worker = std::thread::spawn(move || {
                let br = BufReader::new(req_rw);
                for line in br.lines() {
                    let Ok(line) = line else { break };
                    if line == "__DONE__" {
                        break;
                    }
                    let req: Value = serde_json::from_str(&line).expect("HttpRequest JSON");
                    calls_in.lock().unwrap().push(req.clone());
                    let (status, body) = responder(&req);
                    let n = seq.fetch_add(1, Ordering::Relaxed);
                    let rfile = reply_dir.join(format!("r{n}.out"));
                    let head = json!({"status": status, "headers": {}}).to_string();
                    std::fs::write(&rfile, format!("{head}\n{body}")).unwrap();
                    let _ = writeln!(resp_rw, "{}", rfile.display());
                    let _ = resp_rw.flush();
                }
            });
            Self {
                _dir: dir,
                client: FetchClient::new(Some(script), None),
                calls,
                wake_req: Some(wake_req),
                worker: Some(worker),
            }
        }

        fn calls(&self) -> Vec<Value> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Drop for UnitFetch {
        fn drop(&mut self) {
            if let Some(mut f) = self.wake_req.take() {
                let _ = f.write_all(b"__DONE__\n");
                let _ = f.flush();
            }
            if let Some(handle) = self.worker.take() {
                let res = handle.join();
                if !std::thread::panicking() {
                    res.expect("поток UnitFetch завершился с паникой");
                }
            }
        }
    }

    fn unit_reg_ok(id: &str, token: &str) -> String {
        json!({
            "id": id,
            "token": token,
            "warp_enabled": true,
            "account": {"account_type": "free", "warp_plus": false, "license": ""},
            "config": {
                "client_id": "AQID",
                "peers": [{"public_key": WARP_PEER_PUBLIC_KEY}],
                "interface": {"addresses": {"v4": "172.16.0.2"}}
            }
        })
        .to_string()
    }

    fn sample_account(id: &str) -> WarpAccount {
        let (priv_k, pub_k) = warp::keypair_from_secret_bytes([51u8; 32]);
        WarpAccount {
            id: id.to_owned(),
            token: "tok-unit".to_owned(),
            private_key: priv_k,
            public_key: pub_k,
            peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
            address_v4: "172.16.0.2".to_owned(),
            address_v6: String::new(),
            client_id: "AQID".to_owned(),
            account_type: "free".to_owned(),
            warp_plus: false,
            license_unverified: false,
            has_token: true,
            imported: false,
            license: String::new(),
            created_at_unix: 100,
            token_origin: TokenOrigin::Official,
        }
    }

    // Отмена вызывающей HTTP-задачи не прерывает `spawn_op`, а `op_guard` удерживает
    // канал дренажа до завершения записи на диск (без `sleep`).
    #[tokio::test]
    async fn spawn_op_survives_caller_abort_and_drains_op_guard() {
        let (_dir, _fake, st) = test_state("fv-api-spawn").await;
        let (ops_tx, mut ops_rx) = mpsc::channel::<()>(1);
        st.set_op_tx(Some(ops_tx));

        let (entered_tx, entered_rx) = oneshot::channel::<()>();
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let st_call = st.clone();
        let caller = tokio::spawn(async move {
            let _ = spawn_op(st_call, move |st_in| async move {
                let _ = entered_tx.send(());
                let _ = release_rx.await;
                st_in
                    .update(|d| {
                        d.config.auto_rename = false;
                        Ok(())
                    })
                    .await
            })
            .await;
        });

        tokio::time::timeout(Duration::from_secs(5), entered_rx)
            .await
            .expect("таймаут входа в spawn_op")
            .unwrap();

        // Детерминированно отменяем ожидающий HTTP-обработчик.
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());

        // Сбрасываем ссылку на отправитель в `St`: канал должен остаться открытым,
        // пока отцепленная задача удерживает свой `op_guard`.
        st.set_op_tx(None);
        assert!(
            matches!(ops_rx.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
            "канал дренажа не должен закрываться до завершения отцепленной операции"
        );

        release_tx.send(()).unwrap();
        let drained = tokio::time::timeout(Duration::from_secs(5), ops_rx.recv())
            .await
            .expect("таймаут дренажа spawn_op");
        assert!(drained.is_none(), "после завершения задачи канал обязан закрыться");
        assert!(
            !st.data().config.auto_rename,
            "отцепленная операция обязана довести запись в хранилище до конца"
        );
    }

    // `enqueue_retire` без активной очереди или при закрытой очереди пишет предупреждение в журнал.
    #[tokio::test]
    async fn enqueue_retire_without_queue_logs_warning() {
        let (_dir, _fake, st) = test_state("fv-api-retire-log").await;
        awgm_proto::log::take_lines();
        st.enqueue_retire(sample_account("no-queue"));
        let lines1 = awgm_proto::log::take_lines();
        assert!(
            lines1
                .iter()
                .any(|l| l.starts_with("W ") && l.contains("не запущена")),
            "ожидалось предупреждение в журнале при отсутствующей очереди: {lines1:?}"
        );

        let (tx, rx) = mpsc::unbounded_channel();
        drop(rx);
        st.set_retire_tx(Some(tx));
        st.enqueue_retire(sample_account("closed-queue"));
        let lines2 = awgm_proto::log::take_lines();
        assert!(
            lines2
                .iter()
                .any(|l| l.starts_with("W ") && l.contains("закрыта")),
            "ожидалось предупреждение в журнале при закрытой очереди: {lines2:?}"
        );
    }

    // Детерминированная проверка реальных обработчиков `account_register` (пустой слот и PATCH
    // ротации) и `apply_post` (`create`, `reuseAccount=false`): явный `caller.abort()` отменяет
    // HTTP-обработчик ДО освобождения ответа Cloudflare, но `spawn_op` доводит запись до конца
    // и удерживает `op_guard` до завершения.
    #[tokio::test]
    async fn real_handlers_survive_caller_abort_and_drain_op_guard() {
        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<String>();
        let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let reg_n = AtomicUsize::new(0);

        let uf = UnitFetch::new("fv-api-abort-fetch", move |req| {
            let method = req["method"].as_str().unwrap_or("").to_owned();
            let _ = entered_tx.send(method.clone());
            let _ = release_rx.lock().unwrap().recv();
            if method == "PATCH" {
                (204, String::new())
            } else {
                let n = reg_n.fetch_add(1, Ordering::Relaxed) + 1;
                (200, unit_reg_ok(&format!("abort-{n}"), &format!("tok-ab-{n}")))
            }
        });
        let release_tx = release_tx_init;

        let (_dir, fake, st) = test_state_with_fetch("fv-api-abort-st", uf.client.clone()).await;
        fake.rule("GET", "/tunnels", 200, json!([]));
        fake.rule("POST", "/tunnels", 201, json!({"id": "t-abrt22"}));
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<String>();
        fake.on("POST", "/events", move |rec| {
            if let Some(reason) = rec.body["reason"].as_str() {
                let _ = ev_tx.send(reason.to_owned());
            }
        });
        let (ops_tx, mut ops_rx) = mpsc::channel::<()>(1);
        st.set_op_tx(Some(ops_tx));

        // 1. account_register на пустом слоте: отменяем обработчик во время POST /reg.
        let st1 = st.clone();
        let caller1 = tokio::spawn(async move {
            let _ = account_register(State(st1), Ok(Bytes::from("{}"))).await;
        });
        let m1 = tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
            .await
            .expect("таймаут POST /reg")
            .unwrap();
        assert_eq!(m1, "POST");
        caller1.abort();
        assert!(caller1.await.unwrap_err().is_cancelled());
        release_tx.send(()).unwrap();
        let ev1 = tokio::time::timeout(Duration::from_secs(5), ev_rx.recv())
            .await
            .expect("таймаут события account_registered")
            .unwrap();
        assert_eq!(ev1, "account_registered");
        let after1 = st.data().account.expect("аккаунт обязан сохраниться");
        assert_eq!(after1.id, "abort-1");
        let old_pub = after1.public_key.clone();

        // 2. account_register {force:true}: отменяем обработчик во время PATCH /reg/abort-1.
        let st2 = st.clone();
        let caller2 = tokio::spawn(async move {
            let _ = account_register(State(st2), Ok(Bytes::from(r#"{"force":true}"#))).await;
        });
        let m2 = tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
            .await
            .expect("таймаут PATCH /reg/abort-1")
            .unwrap();
        assert_eq!(m2, "PATCH");
        let mid2 = st.data();
        assert_eq!(mid2.account.as_ref().unwrap().public_key, old_pub);
        let pending_pub = mid2
            .pending_key
            .as_ref()
            .expect("pendingKey обязан быть записан до PATCH")
            .public_key
            .clone();
        assert_ne!(pending_pub, old_pub);
        caller2.abort();
        assert!(caller2.await.unwrap_err().is_cancelled());
        release_tx.send(()).unwrap();
        let ev2 = tokio::time::timeout(Duration::from_secs(5), ev_rx.recv())
            .await
            .expect("таймаут события ротации")
            .unwrap();
        assert_eq!(ev2, "account_registered");
        let after2 = st.data();
        assert_eq!(after2.account.unwrap().public_key, pending_pub);
        assert!(after2.pending_key.is_none());

        // 3. apply_post (create, reuseAccount=false): отменяем обработчик, закрываем op_tx
        //    и проверяем, что канал дренажа остаётся открытым до завершения отцепленной операции.
        let st3 = st.clone();
        let body3 = json!({
            "action": "create",
            "endpoint": "162.159.192.1:2408",
            "mode": "kernel",
            "reuseAccount": false
        })
        .to_string();
        let caller3 = tokio::spawn(async move {
            let _ = apply_post(State(st3), Ok(Bytes::from(body3))).await;
        });
        let m3 = tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
            .await
            .expect("таймаут POST /reg в apply create")
            .unwrap();
        assert_eq!(m3, "POST");
        caller3.abort();
        assert!(caller3.await.unwrap_err().is_cancelled());
        st.set_op_tx(None);
        assert!(
            matches!(ops_rx.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
            "op_guard обязан удерживать канал дренажа до завершения отцепленного apply_post"
        );
        release_tx.send(()).unwrap();
        let drained = tokio::time::timeout(Duration::from_secs(5), ops_rx.recv())
            .await
            .expect("таймаут дренажа apply_post");
        assert!(drained.is_none(), "после завершения apply_post канал обязан закрыться");
        let after3 = st.data();
        assert_eq!(after3.owned, ["t-abrt22"]);
        assert_eq!(after3.tunnel_accounts.len(), 1);
        assert_eq!(after3.tunnel_accounts[0].account.id, "abort-2");
        assert_eq!(uf.calls().len(), 3);
    }

    // `retire_pending_account` вне `op_lock` не отправляет `DELETE`, если аккаунт снова стал
    // основным или отсутствует в `pending_retire`.
    #[tokio::test]
    async fn retire_pending_account_skips_active_and_missing_pending() {
        let uf = UnitFetch::new("fv-api-retire-guard", |req| {
            panic!("DELETE не должен вызываться для активного или снятого из очереди аккаунта: {req}")
        });
        let (_dir, _fake, st) = test_state_with_fetch("fv-api-retire-guard-st", uf.client.clone()).await;

        let active = sample_account("active-1");
        let missing = sample_account("not-in-pending");
        let active_in = active.clone();
        st.update(move |d| {
            d.account = Some(active_in);
            Ok(())
        })
        .await
        .unwrap();

        assert!(!st.retire_pending_account(&active, None, "test").await);
        assert!(!st.retire_pending_account(&missing, None, "test").await);
        assert!(uf.calls().is_empty());
    }
}
