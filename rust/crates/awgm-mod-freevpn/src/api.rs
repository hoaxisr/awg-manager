//! HTTP API модуля `freevpn` за прокси ядра (`/api/m/freevpn/*`, WARP + сканер и маскировка).
//! Ответы — голый JSON (`camelCase`), ошибки — `{"code","message","details"?}` без секретов.
//! Все мутирующие операции вынесены в `tokio::spawn`, чтобы переживать обрыв запроса клиентом.

use std::collections::BTreeSet;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use awgm_proto::check::CheckCause;
use awgm_proto::core::Core;
use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::tunnel::{Backend, Tunnel};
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
use tokio::sync::{mpsc, watch};

use crate::autoswap::{self, Auto, LastAttempt};
use crate::data::{
    HISTORY_MAX, ModuleData, PendingCreate, Place, SwapRecord, check_exclusions, exclusions_for,
    read_store, same_account_identity, update_store,
};
use crate::error::FreeVpnError;
use crate::fetch::{self, FetchClient, FetchRoute};
use crate::get_warp::{Before, GetWarpRequest, GetWarpStatus, WAITS, Waits};
use crate::log;
use crate::module;
use crate::proton::{
    ProtonApplyRequest, ProtonImportRequest, ProviderKind, PublicProtonAccount,
};
use crate::proton_http::{
    self, PROTON_CLOCK_HINT, PROTON_ERR_CLOCK_SKEW, PROTON_ERR_NEED_KEY, ProtonRuntime,
    apply_tokens_overlay,
};
use crate::runtime::{self, CoreWriteError, IfaceIpv4, SnapshotDir};
use crate::scanner::{
    FindJunkApplyRequest, FindJunkRequest, FindJunkStatus, ScanRequest, ScanStatus,
};
use crate::scanner_exec::ScannerRuntime;
use crate::warp::{
    self, ApplyRequest, ApplyResult, AwgParams, BeforeWrite, ConfigPatch, ExportRequest, ExportResult,
    FreeVpnConfig, PreparedWarpSwap, Protocol, PublicWarpAccount, RegisterRequest, TargetMode,
    TargetsSnapshot, WarpAccount, WarpCreatePlan,
};
use crate::warp_http::{self, CreateNewParams, RegisterParams};

pub const NAME: &str = "freevpn";
pub const RESOURCE_STATE: &str = "freevpn.state";
pub const STREAM_SCAN: &str = "freevpn.scan";
pub const STREAM_FIND_JUNK: &str = "freevpn.find_junk";
pub const STREAM_GET_WARP: &str = "freevpn.get_warp";
pub const STATUS_PATH: &str = "/api/m/freevpn/status";

/// Маршрут запросов к Cloudflare: интерфейс ядра и DNS; `None` — из `config.warpApiRoute`.
pub(crate) type Route = Option<(String, Vec<String>)>;

#[derive(Clone)]
pub struct St {
    pub(crate) store: StoreHandle<ModuleData>,
    pub(crate) core: Core,
    pub(crate) ready: Arc<AtomicBool>,
    pub(crate) viewers: Arc<AtomicBool>,
    pub(crate) op_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) proton_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) fetch: FetchClient,
    pub(crate) proton_rt: Arc<ProtonRuntime>,
    pub(crate) scanner: ScannerRuntime,
    iface_ipv4: IfaceIpv4,
    /// Отметка каждого `tunnel.changed` и `tunnel.deleted` (и переподключения к `/events`): её ждёт
    /// проверка связи.
    tunnel_changes: Arc<watch::Sender<()>>,
    pub(crate) waits: Waits,
    retire_tx: Arc<std::sync::Mutex<Option<mpsc::UnboundedSender<Route>>>>,
    op_tx: Arc<std::sync::Mutex<Option<mpsc::Sender<()>>>>,
    retiring_ids: Arc<std::sync::Mutex<BTreeSet<String>>>,
    auto: Arc<std::sync::Mutex<Auto>>,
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
        Self::with_runtime(
            store,
            core,
            ready,
            fetch,
            Arc::new(AtomicBool::new(false)),
            ScannerRuntime::new(PathBuf::new()),
        )
    }

    pub fn with_runtime(
        store: StoreHandle<ModuleData>,
        core: Core,
        ready: Arc<AtomicBool>,
        fetch: FetchClient,
        viewers: Arc<AtomicBool>,
        scanner: ScannerRuntime,
    ) -> Self {
        Self::with_runtime_and_hooks(store, core, ready, fetch, viewers, scanner, None, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_runtime_and_hooks(
        store: StoreHandle<ModuleData>,
        core: Core,
        ready: Arc<AtomicBool>,
        fetch: FetchClient,
        viewers: Arc<AtomicBool>,
        scanner: ScannerRuntime,
        now_fn: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
        worker_tx: Option<watch::Sender<(u64, bool)>>,
    ) -> Self {
        Self {
            store,
            core,
            ready,
            viewers,
            op_lock: Arc::new(tokio::sync::Mutex::new(())),
            proton_lock: Arc::new(tokio::sync::Mutex::new(())),
            fetch,
            proton_rt: Arc::new(ProtonRuntime::new(now_fn, worker_tx)),
            scanner,
            iface_ipv4: Arc::new(|| Ok(Vec::new())),
            tunnel_changes: Arc::new(watch::Sender::new(())),
            waits: WAITS,
            retire_tx: Arc::new(std::sync::Mutex::new(None)),
            op_tx: Arc::new(std::sync::Mutex::new(None)),
            retiring_ids: Arc::new(std::sync::Mutex::new(BTreeSet::new())),
            auto: Arc::default(),
        }
    }

    /// Автоподмена в памяти. Замок — только на чтение и правку полей.
    pub(crate) fn auto(&self) -> std::sync::MutexGuard<'_, Auto> {
        self.auto.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Будит исполнителя автоподмены.
    pub(crate) fn signal(&self, sig: autoswap::Signal) {
        if let Some(tx) = &self.auto().tx {
            let _ = tx.send(sig);
        }
    }

    /// Откуда снимок берёт адреса интерфейсов роутера; без вызова занятыми считаются только адреса
    /// туннелей ядра.
    pub fn with_iface_ipv4(mut self, source: IfaceIpv4) -> Self {
        self.iface_ipv4 = source;
        self
    }

    /// Сроки «Получить WARP» после записи туннеля; без вызова — `WAITS`.
    pub fn with_waits(mut self, waits: Waits) -> Self {
        self.waits = waits;
        self
    }

    pub(crate) fn note_tunnel_changed(&self) {
        self.tunnel_changes.send_replace(());
    }

    pub(crate) fn tunnel_changes(&self) -> watch::Receiver<()> {
        self.tunnel_changes.subscribe()
    }

    pub fn set_viewers(&self, present: bool) {
        self.viewers.store(present, Ordering::SeqCst);
    }

    pub fn should_publish_streams(&self) -> bool {
        self.viewers.load(Ordering::SeqCst)
    }

    pub fn scanner(&self) -> &ScannerRuntime {
        &self.scanner
    }

    pub fn data(&self) -> ModuleData {
        let mut data = read_store(&self.store);
        self.proton_rt.apply_unsaved_tokens(&mut data);
        data
    }

    /// Чистая мутация через `awgm-store::update`: при ошибке файл и состояние не меняются.
    /// Несохранённые одноразовые токены ProtonVPN из памяти подмешиваются перед записью и
    /// снимаются из памяти после успешного сохранения.
    pub async fn update<T, F>(&self, f: F) -> Result<T, FreeVpnError>
    where
        T: Send + 'static,
        F: FnOnce(&mut ModuleData) -> Result<T, FreeVpnError> + Send + 'static,
    {
        let unsaved = self.proton_rt.unsaved_tokens();
        let unsaved_in = unsaved.clone();
        let res = update_store(&self.store, move |d| {
            if let Some(tokens) = &unsaved_in {
                apply_tokens_overlay(d, tokens);
            }
            f(d)
        })
        .await;
        if res.is_ok()
            && let Some(tokens) = &unsaved
        {
            self.proton_rt.clear_unsaved_tokens_if_eq(tokens);
        }
        res
    }

    pub(crate) fn set_retire_tx(&self, tx: Option<mpsc::UnboundedSender<Route>>) {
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

    /// Сигнал снять всё из `pending_retire`. Снятие остановлено — записи остаются на диске до
    /// следующего запуска модуля.
    pub(crate) fn wake_retire(&self, route: Route) {
        if let Ok(guard) = self.retire_tx.lock()
            && let Some(tx) = guard.as_ref()
        {
            let _ = tx.send(route);
        }
    }

    /// Снимает одну регистрацию вне `op_lock`: атомарно проверяет в задаче хранилища, что запись не
    /// стала рабочим аккаунтом или аккаунтом живого туннеля и всё ещё находится в `pending_retire`,
    /// помечает ID как снимаемый на время сетевого `DELETE`, и убирает из `pending_retire` только после
    /// подтверждённого 2xx / 404.
    pub(crate) async fn retire_pending_account(
        &self,
        account: &WarpAccount,
        explicit_route: Route,
    ) -> bool {
        if self.fetch.is_stopped() || !account.can_retire_remotely() {
            return false;
        }
        let check = account.clone();
        let retiring = self.retiring_ids.clone();
        let claim = self
            .update(move |d| {
                // Ставшую рабочей запись `update` на входе уже убрал (`normalize_in_place`).
                if !d.has_pending_retire(&check) {
                    return Ok(None);
                }
                let id = check.id.trim().to_owned();
                retiring
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id.clone());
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

        let context = "регистрация WARP не снята удалённо";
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

    /// Свежий `GET /tunnels`. У запросов к ядру срока нет, поэтому остановка модуля ответа не ждёт.
    pub(crate) async fn snapshot(&self, data: &ModuleData) -> Result<SnapshotDir, FreeVpnError> {
        tokio::select! {
            biased;
            () = self.fetch.stopped() => Err(FreeVpnError::TunnelsUnavailable(
                "модуль останавливается".to_owned(),
            )),
            res = runtime::snapshot(&self.core, data) => res.map(|s| self.with_router_ipv4(s)),
        }
    }

    fn with_router_ipv4(&self, mut snapshot: SnapshotDir) -> SnapshotDir {
        match (self.iface_ipv4)() {
            Ok(ips) => snapshot.add_used_ipv4(ips),
            Err(e) => log::warn(format_args!("адреса интерфейсов роутера не прочитаны: {e}")),
        }
        snapshot
    }

    /// Свежий снимок туннелей, WAN-интерфейсов и маршрута по умолчанию; остановка ответа не ждёт.
    pub(crate) async fn snapshot_with_routes(
        &self,
        data: &ModuleData,
    ) -> Result<SnapshotDir, FreeVpnError> {
        tokio::select! {
            biased;
            () = self.fetch.stopped() => Err(FreeVpnError::TunnelsUnavailable(
                "модуль останавливается".to_owned(),
            )),
            res = runtime::snapshot_with_routes(&self.core, data) => {
                res.map(|s| self.with_router_ipv4(s))
            }
        }
    }

    /// Инвалидация `freevpn.state`; остановка модуля ответа ядра не ждёт.
    pub async fn publish(&self, reason: &str) {
        tokio::select! {
            biased;
            () = self.fetch.stopped() => {}
            () = runtime::publish_resource(&self.core, RESOURCE_STATE, reason) => {}
        }
    }

    pub(crate) async fn publish_scan_stream(&self, status: &ScanStatus) {
        tokio::select! {
            biased;
            () = self.fetch.stopped() => {}
            () = runtime::publish_scan_stream(&self.core, status) => {}
        }
    }

    pub(crate) async fn publish_find_junk_stream(&self, status: &FindJunkStatus) {
        tokio::select! {
            biased;
            () = self.fetch.stopped() => {}
            () = runtime::publish_find_junk_stream(&self.core, status) => {}
        }
    }

    /// Автоподмену страница видит в `/state.autoswap`, поток — об операции пользователя.
    pub(crate) async fn publish_get_warp_stream(&self, status: &GetWarpStatus) {
        if status.auto {
            return;
        }
        tokio::select! {
            biased;
            () = self.fetch.stopped() => {}
            () = runtime::publish_get_warp_stream(&self.core, status) => {}
        }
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
        .route("/api/m/freevpn/proton/connect", post(proton_connect))
        .route("/api/m/freevpn/proton/import", post(proton_import))
        .route("/api/m/freevpn/proton/refresh", post(proton_refresh))
        .route("/api/m/freevpn/proton/delete", post(proton_delete))
        .route("/api/m/freevpn/autoswap", post(autoswap_post))
        .route("/api/m/freevpn/scan/start", post(scan_start))
        .route("/api/m/freevpn/scan/stop", post(scan_stop))
        .route("/api/m/freevpn/find-junk/start", post(find_junk_start))
        .route("/api/m/freevpn/find-junk/stop", post(find_junk_stop))
        .route("/api/m/freevpn/find-junk/apply", post(find_junk_apply))
        .route("/api/m/freevpn/get-warp/start", post(get_warp_start))
        .route("/api/m/freevpn/get-warp/stop", post(get_warp_stop))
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

fn next_seq() -> u64 {
    static SEQ: AtomicU32 = AtomicU32::new(1);
    SEQ.fetch_add(1, Ordering::Relaxed).into()
}

pub(crate) fn salt_now() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    nanos.wrapping_mul(1_000_003).wrapping_add(next_seq())
}

pub(crate) fn ensure_not_getting_warp(st: &St) -> Result<(), FreeVpnError> {
    if st.scanner.is_operation_busy_for_account() {
        return Err(FreeVpnError::ScannerBusy(
            "выполняется операция «Получить WARP» или завершается фоновая регистрация — дождитесь завершения или отмените её"
                .to_owned(),
        ));
    }
    Ok(())
}

fn ensure_key_not_scanning(st: &St, pub_key: &str) -> Result<(), FreeVpnError> {
    ensure_not_getting_warp(st)?;
    let key = pub_key.trim();
    if key.is_empty() {
        return Ok(());
    }
    if st.scanner.is_key_protected(key) {
        return Err(FreeVpnError::KeyInUse {
            message: "ключ учётной записи WARP занят активным или подготавливаемым сканером — остановите скан"
                .to_owned(),
            tunnels: Vec::new(),
        });
    }
    Ok(())
}

fn ensure_primary_key_not_scanning(st: &St, data: &ModuleData) -> Result<(), FreeVpnError> {
    ensure_not_getting_warp(st)?;
    if let Some(acct) = &data.account {
        ensure_key_not_scanning(st, &acct.public_key)?;
    }
    Ok(())
}

fn ensure_scan_slot_not_scanning(st: &St, data: &ModuleData) -> Result<(), FreeVpnError> {
    if let Some(acct) = &data.scan_account {
        ensure_key_not_scanning(st, &acct.public_key)?;
    }
    Ok(())
}

fn parse_optional_route(
    raw_ifname: &str,
    raw_dns: &[String],
) -> Result<Option<(String, Vec<String>)>, Fail> {
    fetch::validate_interface_route(raw_ifname, raw_dns)
        .map_err(|e| FreeVpnError::InvalidInput(e).into())
}

/// Маршрут берётся только из текущего запроса или из настроек `config.warpApiRoute`.
pub(crate) fn effective_warp_route(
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

/// [`spawn_op`] для операций, после которых в `pending_retire` могут остаться регистрации: при любом
/// исходе будит их снятие маршрутом запроса.
async fn spawn_account_op<T, F, Fut>(st: St, route: Route, f: F) -> Result<T, Fail>
where
    T: Send + 'static,
    F: FnOnce(St) -> Fut,
    Fut: Future<Output = Result<T, FreeVpnError>> + Send + 'static,
{
    spawn_op(st, |st| {
        let op = f(st.clone());
        async move {
            let result = op.await;
            st.wake_retire(route);
            result
        }
    })
    .await
}

/// [`spawn_op`] для операций ProtonVPN: при активной записи туннеля ProtonVPN в ядро сразу
/// возвращает `409 freevpn.conflict` без ожидания ядра; иначе берёт `proton_lock` и по завершении
/// (при любом исходе) будит фоновую задачу продления, чтобы срок сертификата всегда был взведён.
async fn spawn_proton_op<T, F, Fut>(st: St, f: F) -> Result<T, Fail>
where
    T: Send + 'static,
    F: FnOnce(St) -> Fut,
    Fut: Future<Output = Result<T, FreeVpnError>> + Send + 'static,
{
    if st.proton_rt.is_core_write_in_flight() {
        return Err(FreeVpnError::Conflict(proton_http::PROTON_CORE_WRITE_BUSY.to_owned()).into());
    }
    spawn_op(st, |st| {
        let op = f(st.clone());
        async move {
            let mut cw_rx = st.proton_rt.core_write_rx();
            if *cw_rx.borrow() {
                return Err(FreeVpnError::Conflict(
                    proton_http::PROTON_CORE_WRITE_BUSY.to_owned(),
                ));
            }
            let guard = tokio::select! {
                biased;
                () = st.fetch.stopped() => {
                    return Err(FreeVpnError::TunnelsUnavailable(
                        "модуль останавливается".to_owned(),
                    ));
                }
                is_busy = async { cw_rx.wait_for(|busy| *busy).await.is_ok() } => {
                    if is_busy {
                        return Err(FreeVpnError::Conflict(
                            proton_http::PROTON_CORE_WRITE_BUSY.to_owned(),
                        ));
                    }
                    tokio::select! {
                        biased;
                        () = st.fetch.stopped() => {
                            return Err(FreeVpnError::TunnelsUnavailable(
                                "модуль останавливается".to_owned(),
                            ));
                        }
                        guard = st.proton_lock.lock() => guard,
                    }
                }
                guard = st.proton_lock.lock() => guard,
            };
            let result = op.await;
            drop(guard);
            st.proton_rt.wake();
            result
        }
    })
    .await
}

/// Под `op_lock` сводит незавершённые `pending_create` и `pending_register` со снимком ядра
/// до проверок занятости ключа и владения, затем перечитывает состояние и снимок.
async fn reconcile_pending_if_any(
    st: &St,
    data: &mut ModuleData,
    snapshot: &mut SnapshotDir,
) -> Result<(), FreeVpnError> {
    if data.pending_create.is_some() || data.pending_register.is_some() {
        let snap_rec = snapshot.clone();
        st.update(move |d| {
            module::reconcile_pending_create(d, &snap_rec);
            module::reconcile_pending_register(d);
            Ok(())
        })
        .await?;
        *data = st.data();
        *snapshot = st.snapshot(data).await?;
    }
    Ok(())
}

/// Под `op_lock` переносит брошенный черновик `pending_register` в `pending_retire` (без `GET /tunnels`).
async fn reconcile_pending_register_if_any(
    st: &St,
    data: &mut ModuleData,
) -> Result<(), FreeVpnError> {
    if data.pending_register.is_some() {
        st.update(|d| Ok(module::reconcile_pending_register(d)))
            .await?;
        *data = st.data();
    }
    Ok(())
}

/// Единый откат неудавшегося создания туннеля: делегирует `warp_http::rollback_and_clear_pending_create`
/// и при переносе в `pendingRetire` будит фоновое снятие.
async fn abort_pending_create(
    st: &St,
    plan: &WarpCreatePlan,
    create_route: Route,
    move_to_retire_on_fail: bool,
) {
    let queued = warp_http::rollback_and_clear_pending_create(
        &st.fetch,
        &st.store,
        plan.temp_created().then(|| plan.tunnel_account()),
        create_route.clone(),
        move_to_retire_on_fail,
        move_to_retire_on_fail.then_some(&st.op_lock),
    )
    .await;
    if queued {
        st.wake_retire(create_route);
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
    /// Cloudflare не подтвердил смену ключа: на его стороне может стоять уже новый.
    key_change_unconfirmed: bool,
    tunnel_accounts: Vec<PublicTunnelAccount>,
    config: FreeVpnConfig,
    owned: Vec<String>,
    fetch_available: bool,
    scanner: ScanStatus,
    find_junk: FindJunkStatus,
    get_warp: GetWarpStatus,
    scanner_available: bool,
    ready: bool,
    proton: Option<PublicProtonAccount>,
    #[serde(skip_serializing_if = "String::is_empty")]
    proton_error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    proton_error_code: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    proton_move_error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    proton_move_error_code: String,
    autoswap: Vec<AutoswapOut>,
}

/// Автоподмена одного своего туннеля WARP.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AutoswapOut {
    tunnel_id: String,
    enabled: bool,
    phase: &'static str,
    /// Через сколько серий провалов следующий поиск; нет — туннель не лежит, поиск уже идёт либо искать
    /// нечем.
    #[serde(skip_serializing_if = "Option::is_none")]
    next_in: Option<u32>,
    /// Когда поставлен нынешний сервер, секунды Unix.
    #[serde(skip_serializing_if = "Option::is_none")]
    since: Option<u64>,
    /// Смен за всё время.
    total: u32,
    /// Последние смены, новые — первыми.
    swaps: Vec<SwapRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_attempt: Option<LastAttempt>,
}

/// `None` — у туннеля автоподмены нет: он чужой либо не WARP.
fn autoswap_out(data: &ModuleData, auto: &Auto, id: &str) -> Option<AutoswapOut> {
    let server = auto.own.get(id)?;
    let log = data.swaps.get(id);
    Some(AutoswapOut {
        tunnel_id: id.to_owned(),
        enabled: !data.autoswap_off.contains(id),
        phase: if auto.book.is_quiet(id) {
            "idle"
        } else if auto.book.is_active(id) {
            "running"
        } else if auto.book.is_queued(id) {
            "queued"
        } else {
            "idle"
        },
        next_in: auto.book.next_in(id),
        since: data.server_since(id, server),
        total: log.map_or(0, |l| l.total),
        // `unsure` — внутреннее: следующее чтение туннеля решит, есть ли запись.
        swaps: log
            .map(|l| {
                let last = l.items.iter().rev().take(HISTORY_MAX);
                last.map(|r| SwapRecord { unsure: false, ..r.clone() }).collect()
            })
            .unwrap_or_default(),
        last_attempt: auto.last.get(id).cloned(),
    })
}

async fn state_get(State(st): State<St>) -> Result<Json<StateOut>, Fail> {
    require_ready(&st)?;
    let data = st.data();
    let now = st.proton_rt.now_unix();
    let (
        mut proton_error_code,
        mut proton_error,
        mut proton_move_error_code,
        mut proton_move_error,
    ) = st.proton_rt.errors();
    if let Some(p) = &data.proton {
        if !p.need_key.is_empty() {
            proton_error = p.need_key.clone();
            proton_error_code = PROTON_ERR_NEED_KEY.to_owned();
        } else if (proton_error_code == PROTON_ERR_CLOCK_SKEW || proton_error == PROTON_CLOCK_HINT)
            && !p.is_expired(now)
        {
            proton_error.clear();
            proton_error_code.clear();
        }
        if p.old_keys.is_empty() {
            proton_move_error.clear();
            proton_move_error_code.clear();
        }
    } else {
        proton_error.clear();
        proton_error_code.clear();
        proton_move_error.clear();
        proton_move_error_code.clear();
    }
    let autoswap = {
        let auto = st.auto();
        auto.own.keys().filter_map(|id| autoswap_out(&data, &auto, id)).collect()
    };
    let out = StateOut {
        account: data.account.as_ref().map(WarpAccount::to_public),
        key_change_unconfirmed: data.pending_key.is_some(),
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
        scanner: st.scanner.scan_status(),
        find_junk: st.scanner.find_junk_status(),
        get_warp: st.scanner.get_warp_status(),
        scanner_available: st.scanner.is_available(),
        ready: true,
        proton: data.proton.as_ref().map(|p| p.to_public(now)),
        proton_error,
        proton_error_code,
        proton_move_error,
        proton_move_error_code,
        autoswap,
    };
    Ok(Json(out))
}

async fn targets_get(State(st): State<St>) -> Result<Json<TargetsSnapshot>, Fail> {
    require_ready(&st)?;
    let data = st.data();
    let snapshot = st.snapshot_with_routes(&data).await?;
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

    let public = spawn_account_op(st, explicit_route.clone(), move |st| async move {
        // Аккаунт есть, перевыпуска не просили — менять нечего, автоподмене он не мешает.
        let registers = body.force || st.data().account.is_none();
        let _turn = if registers { Some(st.scanner.yield_auto().await) } else { None };
        let public = {
            let _lock = st.op_lock.lock().await;
            let mut data = st.data();
            if let Some(existing) = &data.account
                && !body.force
            {
                return Ok(existing.to_public());
            }
            ensure_primary_key_not_scanning(&st, &data)?;
            let route = effective_warp_route(explicit_route, &data.config);
            let req = RegisterRequest {
                force: body.force,
                relay_url: body.relay_url,
            };
            let snapshot = if data.account.is_some() && req.force {
                let mut snap = st.snapshot(&data).await?;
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
                .map(SnapshotDir::tunnels)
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

        st.publish("account_registered").await;
        Ok(public)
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
        let _turn = st.scanner.yield_auto().await;
        let mut drafted = false;
        let result: Result<PublicWarpAccount, FreeVpnError> = async {
            let _lock = st.op_lock.lock().await;
            let mut data = st.data();
            ensure_primary_key_not_scanning(&st, &data)?;
            drafted = data.pending_create.is_some() || data.pending_register.is_some();
            let mut snapshot = st.snapshot(&data).await?;
            reconcile_pending_if_any(&st, &mut data, &mut snapshot).await?;
            let raw = body.raw;
            let alive: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
            let retiring_in = st.retiring_ids.clone();
            let st_chk = st.clone();
            // Маршрут, указанный при импорте, сохраняем в config.warpApiRoute.
            let save_route = explicit_route.map(|(ifname, dns)| FetchRoute { ifname, dns });
            st.update(move |d| {
                ensure_primary_key_not_scanning(&st_chk, d)?;
                let parsed = warp::parse_account_import(&raw, now)?;
                if st_chk.scanner.is_key_protected(&parsed.public_key) {
                    return Err(FreeVpnError::KeyInUse {
                        message: "ключ из импортируемых данных занят активным или подготавливаемым сканером — остановите скан"
                            .to_owned(),
                        tunnels: Vec::new(),
                    });
                }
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
                d.reconcile_owned(&alive);
                let account = warp::import_account(d, snapshot.tunnels(), &raw, now)?;
                if let Some(route) = save_route {
                    d.config.warp_api_route = Some(route);
                }
                Ok(account)
            })
            .await
        }
        .await;

        // Отклонённый импорт мог возвращать в работу ждущую снятия регистрацию — снимать её в ответ
        // нельзя. Но черновик, перенесённый в очередь этим же запросом, больше никто не разбудит.
        // Маршрут импорта уже в `config.warpApiRoute`.
        if result.is_ok() || drafted {
            st.wake_retire(None);
        }
        let account = result?;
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
        let _turn = st.scanner.yield_auto().await;
        let public = {
            let _lock = st.op_lock.lock().await;
            let data = st.data();
            ensure_primary_key_not_scanning(&st, &data)?;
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
        let _turn = st.scanner.yield_auto().await;
        let public = {
            let _lock = st.op_lock.lock().await;
            let data = st.data();
            ensure_primary_key_not_scanning(&st, &data)?;
            let snapshot = st.snapshot(&data).await?;
            let st_chk = st.clone();
            st.update(move |d| {
                ensure_primary_key_not_scanning(&st_chk, d)?;
                warp::set_address(d, snapshot.used_ipv4(), &body.address)
            })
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

    spawn_account_op(st, explicit_route, move |st| async move {
        let _turn = st.scanner.yield_auto().await;
        {
            let _lock = st.op_lock.lock().await;
            let mut data = st.data();
            ensure_primary_key_not_scanning(&st, &data)?;
            ensure_scan_slot_not_scanning(&st, &data)?;
            let mut snapshot = st.snapshot(&data).await?;
            reconcile_pending_if_any(&st, &mut data, &mut snapshot).await?;
            let alive: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
            let st_chk = st.clone();
            st.update(move |d| {
                ensure_primary_key_not_scanning(&st_chk, d)?;
                ensure_scan_slot_not_scanning(&st_chk, d)?;
                d.reconcile_owned(&alive);
                warp::delete_account(d, snapshot.tunnels())
            })
            .await?;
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
    let route_changed = patch.warp_api_route.is_some();
    let saved = spawn_op(st, move |st| async move {
        let saved = {
            let _lock = st.op_lock.lock().await;
            let new_colos = patch.exclude_colos.is_some();
            let saved = st.update(move |d| warp::apply_config_patch(d, patch)).await?;
            if new_colos {
                match st.snapshot(&st.data()).await {
                    Ok(snapshot) => sync_exclusions(&st, &snapshot).await,
                    // Настройка сохранена; проверку поправит следующее сведение.
                    Err(e) => log::warn(format_args!("проверка туннелей WARP не поправлена: {e}")),
                }
            }
            saved
        };
        if route_changed {
            st.proton_rt.note_reason_and_wake();
        }
        st.publish("config_saved").await;
        Ok(saved)
    })
    .await?;
    Ok(Json(saved))
}

fn no_autoswap() -> FreeVpnError {
    FreeVpnError::InvalidInput("автоподмена есть только у туннелей WARP, созданных здесь".to_owned())
}

/// Включает и выключает автоподмену у своего туннеля WARP.
async fn autoswap_post(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<AutoswapOut>, Fail> {
    require_ready(&st)?;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        tunnel_id: String,
        enabled: bool,
    }
    let Body { tunnel_id: id, enabled } = parse_body(b)?;
    let out = spawn_op(st, move |st| async move {
        if !st.auto().own.contains_key(&id) {
            return Err(no_autoswap());
        }
        if st.data().autoswap_off.contains(&id) == enabled {
            let key = id.clone();
            st.update(move |d| {
                if enabled {
                    d.autoswap_off.remove(&key);
                } else {
                    d.autoswap_off.insert(key);
                }
                Ok(())
            })
            .await?;
            // Включена у лежащего — ищет сразу; выключена — идущий поиск не нужен.
            st.signal(if enabled { autoswap::Signal::Sync } else { autoswap::Signal::Changed });
            st.publish("autoswap_switched").await;
        }
        let data = st.data();
        let auto = st.auto();
        // Удалён, пока переключали.
        autoswap_out(&data, &auto, &id).ok_or_else(no_autoswap)
    })
    .await?;
    Ok(Json(out))
}

/// Сверяет `check.excludeColos` своих WARP-туннелей с настройками и правит разошедшиеся — одним этим
/// полем (B65). Вызывается под `op_lock`. Отказ ядра — только в журнал и один раз: туннель работает и так,
/// а `tunnel.changed` приходит на каждый хук интерфейса.
pub(crate) async fn sync_exclusions(st: &St, snapshot: &SnapshotDir) {
    let data = st.data();
    for t in snapshot.tunnels().iter().filter(|t| t.owned && t.is_warp) {
        let Some(raw) = snapshot.raw_tunnel(t.mode, &t.id) else {
            continue;
        };
        // Операция уже записала туннель с нужным списком, а место сервера ещё нет.
        if data.colo_of(&t.id, &t.endpoint).is_none() && st.scanner.is_create_in_flight() {
            continue;
        }
        let want = check_exclusions(&data, &t.id, &t.endpoint);
        if raw.check.settings.exclude_colos == want {
            st.auto().refused.remove(&t.id);
            continue;
        }
        let again = st.auto().refused.get(&t.id).filter(|(list, _)| *list == want).cloned();
        if again.as_ref().is_some_and(|(_, definite)| *definite) {
            continue;
        }
        let body = json!({"check": {"excludeColos": want}});
        let res = tokio::select! {
            biased;
            () = st.fetch.stopped() => return,
            res = st.core.edit_tunnel(&raw.id, &body) => res,
        };
        if let Err(e) = res {
            if again.is_none() {
                log::warn(format_args!("проверка туннеля {} не поправлена: {e}", t.id));
            }
            let definite = matches!(runtime::write_error(e), CoreWriteError::Definite(_));
            st.auto().refused.insert(t.id.clone(), (want, definite));
        }
    }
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
    #[serde(default)]
    provider: ProviderKind,
}

fn default_mode() -> TargetMode {
    TargetMode::Kernel
}

fn validate_apply_protocol(mode: TargetMode, raw_protocol: &str) -> Result<Protocol, Fail> {
    let protocol = Protocol::parse(raw_protocol)?;
    if mode == TargetMode::Native && protocol == Protocol::Wg {
        return Err(FreeVpnError::IncompatibleProtocol(
            "тип Native WG требует протокол AmneziaWG".to_owned(),
        )
        .into());
    }
    Ok(protocol)
}

async fn apply_post(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<ApplyResult>, Fail> {
    require_ready(&st)?;
    let body: ApplyApiRequest = parse_body(b)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;
    let action = body.action.as_str();
    if !matches!(action, "create" | "swap") {
        return Err(
            FreeVpnError::InvalidInput("action должен быть create или swap".to_owned()).into(),
        );
    }
    warp::valid_endpoint(body.endpoint.trim())?;
    let protocol = if action == "create" || !body.protocol.trim().is_empty() {
        validate_apply_protocol(body.mode, &body.protocol)?
    } else {
        Protocol::Awg
    };

    if body.provider == ProviderKind::Proton {
        if action == "swap" && body.target_id.trim().is_empty() {
            return Err(FreeVpnError::InvalidInput(
                "не указан туннель для обновления ProtonVPN".to_owned(),
            )
            .into());
        }
        let preq = ProtonApplyRequest {
            mode: body.mode,
            target_id: body.target_id,
            name: body.name,
            endpoint: body.endpoint,
            colo: body.colo,
            protocol,
            awg: body.awg,
        };
        let is_create = action == "create";
        let result = spawn_proton_op(st, move |st| async move {
            let _turn = st.scanner.yield_auto().await;
            if is_create {
                proton_http::proton_create(&st, preq).await
            } else {
                proton_http::proton_swap(&st, preq).await
            }
        })
        .await?;
        return Ok(Json(result));
    }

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
    let result = if req.action == "create" {
        spawn_account_op(st, explicit_route.clone(), move |st| async move {
            let _turn = st.scanner.yield_auto().await;
            warp_create(&st, req, explicit_route, now).await
        })
        .await?
    } else {
        spawn_account_op(st, explicit_route, move |st| async move {
            let _turn = st.scanner.yield_auto().await;
            warp_swap_unified(&st, req, SwapBy::User)
                .await?
                .ok_or_else(|| FreeVpnError::Upstream("смена сервера отменена".to_owned()))
        })
        .await?
    };
    Ok(Json(result))
}

/// Параметры единого пути создания WARP-туннеля для `/apply` (`action="create"`) и стадии `create`
/// операции «Получить WARP».
pub(crate) struct WarpCreateOptions {
    pub req: ApplyRequest,
    pub explicit_route: Route,
    pub relay_url: String,
    pub now: i64,
    pub reuse_account: Option<bool>,
    pub hold_op_lock: bool,
    pub cancel_rx: Option<watch::Receiver<bool>>,
}

/// Единый путь создания WARP-туннеля (B16, B17, B39, B47):
/// - записывает `pendingCreate` сразу после `POST /reg` (до `PATCH` и переноса лицензии);
/// - подбирает свободный IPv4, если явный `addressV4` не задан;
/// - создаёт туннель в ядре (`"enabled": true`), обрабатывает неопределённый сбой по `createdBy`;
/// - при отмене или отказе отзывает временную регистрацию (или сохраняет токен на диске).
pub(crate) async fn warp_create_unified(
    st: &St,
    opts: WarpCreateOptions,
) -> Result<Option<ApplyResult>, FreeVpnError> {
    let move_to_retire = !opts.hold_op_lock;
    let (result, stale_queued, create_route) = {
        let _op_lock = if opts.hold_op_lock {
            Some(st.op_lock.lock().await)
        } else {
            None
        };
        if opts.hold_op_lock {
            ensure_not_getting_warp(st)?;
        }
        if opts.cancel_rx.as_ref().is_some_and(|c| *c.borrow()) {
            return Ok(None);
        }
        let mut data = st.data();
        if opts.hold_op_lock && opts.reuse_account == Some(true) {
            ensure_primary_key_not_scanning(st, &data)?;
        }
        let mut snapshot = st.snapshot(&data).await?;

        // Если на диске остался хвост pending_create от прежнего сбоя, сводим его с ядром.
        if opts.hold_op_lock {
            reconcile_pending_if_any(st, &mut data, &mut snapshot).await?;
        } else if data.pending_create.is_some() {
            let snap_rec = snapshot.clone();
            let queued = {
                let _short_lock = st.op_lock.lock().await;
                st.update(move |d| Ok(module::reconcile_pending_create(d, &snap_rec)))
                    .await?
            };
            if queued {
                st.wake_retire(opts.explicit_route.clone());
            }
            data = st.data();
            snapshot = st.snapshot(&data).await?;
        }

        let mut req = opts.req;
        req.reuse_account = match opts.reuse_account {
            Some(b) => b,
            None => {
                let primary = data.account.as_ref().ok_or_else(|| {
                    FreeVpnError::NoAccount("учётная запись WARP не зарегистрирована".to_owned())
                })?;
                warp::key_owners_in_list(
                    snapshot.tunnels(),
                    &data.tunnel_accounts,
                    &primary.public_key,
                )
                .is_empty()
            }
        };
        if opts.cancel_rx.as_ref().is_some_and(|c| *c.borrow()) {
            return Ok(None);
        }

        let create_route = effective_warp_route(opts.explicit_route, &data.config);
        let known_ids: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
        let plan = if req.reuse_account {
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
            {
                let _short_lock = if !opts.hold_op_lock {
                    Some(st.op_lock.lock().await)
                } else {
                    None
                };
                st.update(move |d| {
                    d.pending_create = Some(pending);
                    Ok(())
                })
                .await?;
            }
            plan
        } else {
            let secret = warp_http::random_secret_bytes()?;
            let prep_res = warp_http::prepare_create_new_account_with_options(
                &st.fetch,
                &st.store,
                CreateNewParams {
                    tunnels: snapshot.tunnels(),
                    used_ipv4: snapshot.used_ipv4(),
                    req: &req,
                    secret,
                    now_unix: opts.now,
                    route: create_route.clone(),
                },
                &opts.relay_url,
                opts.cancel_rx.as_ref(),
                move_to_retire,
                move_to_retire.then_some(&st.op_lock),
            )
            .await;
            if move_to_retire && !st.data().pending_retire.is_empty() {
                st.wake_retire(create_route.clone());
            }
            match prep_res? {
                Some(plan) => plan,
                None => return Ok(None),
            }
        };

        if opts.cancel_rx.as_ref().is_some_and(|c| *c.borrow()) {
            abort_pending_create(st, &plan, create_route, move_to_retire).await;
            return Ok(None);
        }

        let place = Place::new(&req.colo, &req.endpoint, unix_now() as u64, !opts.hold_op_lock);
        let exclude_colos =
            exclusions_for(&st.data().config, place.as_ref().map(|p| p.colo.as_str()));
        let body = match runtime::build_create_body(&plan, exclude_colos) {
            Ok(body) => body,
            Err(err) => {
                abort_pending_create(st, &plan, create_route, move_to_retire).await;
                return Err(err);
            }
        };

        let created = match st.core.create_tunnel(&body).await {
            Ok(id) => runtime::created_tunnel_ref(plan.mode(), &id.to_string(), plan.name()),
            Err(e) => match runtime::write_error(e) {
                CoreWriteError::Definite(err) => {
                    abort_pending_create(st, &plan, create_route, move_to_retire).await;
                    return Err(err);
                }
                CoreWriteError::Ambiguous(err) => {
                    let data_now = st.data();
                    match st.snapshot(&data_now).await {
                        Ok(fresh) => {
                            if let Some(found) = fresh
                                .find_created_tunnel(&known_ids, &plan.tunnel_account().peer_public_key)
                            {
                                found
                            } else {
                                abort_pending_create(st, &plan, create_route, move_to_retire).await;
                                return Err(err);
                            }
                        }
                        Err(read_err) => {
                            log::warn(format_args!(
                                "исход создания туннеля WARP неизвестен: {err}; {read_err}"
                            ));
                            return Err(FreeVpnError::OutcomeUnknown(
                                "неизвестно, создан ли туннель: он мог появиться — проверьте список туннелей, прежде чем создавать снова"
                                    .to_owned(),
                            ));
                        }
                    }
                }
            },
        };

        let mask = runtime::generated_mask_print(plan.awg(), Some(plan.protocol()));
        let executed = Arc::new(plan.finish(created));
        let exec_commit = executed.clone();
        let hold_op_lock = opts.hold_op_lock;
        let commit_res = {
            let _short_lock = if !hold_op_lock {
                Some(st.op_lock.lock().await)
            } else {
                None
            };
            st.update(move |d| {
                d.pending_create = None;
                let stale = if hold_op_lock {
                    d.reconcile_owned(&known_ids)
                } else {
                    false
                };
                let committed = exec_commit.commit_to_data(d);
                d.set_place(exec_commit.tunnel_id(), place);
                d.set_mask(exec_commit.tunnel_id(), mask);
                Ok::<_, FreeVpnError>((committed, stale))
            })
            .await
        };
        let (result, stale_queued) = match commit_res {
            Ok(pair) => pair,
            Err(err) => {
                log::warn(format_args!(
                    "туннель WARP создан в ядре, но финальная запись данных не удалась (ожидает сверки): {}",
                    executed.tunnel_id()
                ));
                return Err(err);
            }
        };
        (result, stale_queued, create_route)
    };

    if move_to_retire && stale_queued {
        st.wake_retire(create_route);
    }
    st.publish("apply_create").await;
    Ok(Some(result))
}

async fn warp_create(
    st: &St,
    req: ApplyRequest,
    explicit_route: Route,
    now: i64,
) -> Result<ApplyResult, FreeVpnError> {
    let reuse = req.reuse_account;
    warp_create_unified(
        st,
        WarpCreateOptions {
            req,
            explicit_route,
            relay_url: String::new(),
            now,
            reuse_account: Some(reuse),
            hold_op_lock: true,
            cancel_rx: None,
        },
    )
    .await?
    .ok_or_else(|| FreeVpnError::Upstream("создание туннеля отменено".to_owned()))
}

/// Чем запись приходится операции «Получить WARP».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SwapStep {
    First,
    /// Прежний сервер этой же операции не ответил.
    Next,
    /// То же у туннеля, который она создала: это ещё создание, и имя даёт она.
    Created,
}

/// Кто меняет сервер.
pub(crate) enum SwapBy {
    /// `/apply`.
    User,
    /// Операция «Получить WARP».
    GetWarp {
        cancel: watch::Receiver<bool>,
        ping_ms: u32,
        step: SwapStep,
        auto: Option<AutoPut>,
    },
}

/// Операцию начала автоподмена.
pub(crate) struct AutoPut {
    pub cause: Option<CheckCause>,
    pub moved_to: Option<String>,
    /// Отпечаток маскировки, с которой операция туннель застала или которую поставила сама. Другую
    /// поставил человек.
    pub mask: String,
}

/// Единый путь смены сервера для `/apply` (`action="swap"`) и стадии `swap` операции «Получить
/// WARP», B41, B47. Операция сама и есть то, чем занят поиск,
/// поэтому занятость она не проверяет и черновики регистраций не сводит: незавершённая регистрация
/// может ещё идти. От чужих правок на время `PUT` её защищает `mark_create_in_flight`, поэтому
/// `op_lock` она отпускает: остальные получают отказ сразу, а не ждут ядро (B48).
/// `None` — операция отменена до отправки `PUT`, туннель не тронут; у автоподмены — ещё и когда
/// туннель к этому времени ожил, выключен либо выключена она сама.
pub(crate) async fn warp_swap_unified(
    st: &St,
    mut put: ApplyRequest,
    by: SwapBy,
) -> Result<Option<ApplyResult>, FreeVpnError> {
    let (get_warp_cancel, ping_ms, step, auto) = match by {
        SwapBy::User => (None, 0, SwapStep::First, None),
        SwapBy::GetWarp { cancel, ping_ms, step, auto } => (Some(cancel), ping_ms, step, auto),
    };
    let created = step == SwapStep::Created;
    let result = {
        let lock = st.op_lock.lock().await;
        if get_warp_cancel.is_none() {
            ensure_not_getting_warp(st)?;
        }
        let mut data = st.data();
        if put.reuse_account {
            ensure_primary_key_not_scanning(st, &data)?;
        }
        let mut snapshot = st.snapshot(&data).await?;
        if get_warp_cancel.is_none() {
            reconcile_pending_if_any(st, &mut data, &mut snapshot).await?;
        }
        let target_id = put.target_id.trim();
        let tun = snapshot.get_tunnel(put.mode, target_id)?;
        let raw_t = snapshot.raw_tunnel(put.mode, target_id).ok_or_else(|| {
            FreeVpnError::TunnelsUnavailable("туннель исчез из снимка перед обновлением".to_owned())
        })?;
        // Маскировку за время операции поправил человек: сменится только сервер.
        if auto.as_ref().is_some_and(|a| a.mask != runtime::mask_print(&raw_t.interface.awg)) {
            put.awg = None;
            put.protocol.clear();
        }
        let prepared = PreparedWarpSwap::prepare(&data, &tun, snapshot.tunnels(), &put, created)?;
        let tunnel_id = runtime::tunnel_id(&prepared.target_id)?;
        let old = &raw_t.peer.endpoint;
        let old_colo = data.colo_of(target_id, old).map(str::to_owned);
        let found = get_warp_cancel.is_some();
        let colo = Place::new(&put.colo, &prepared.target_endpoint, 0, found)
            .map(|p| p.colo)
            .or_else(|| old_colo.clone().filter(|_| *old == prepared.target_endpoint));
        let body = runtime::build_swap_body(
            &raw_t,
            &prepared.target_endpoint,
            prepared.new_name.as_deref(),
            &prepared.swap_opts,
            exclusions_for(&data.config, colo.as_deref()),
        );
        let body = serde_json::to_value(&body)
            .map_err(|e| FreeVpnError::InvalidInput(format!("тело PUT: {e}")))?;

        if get_warp_cancel.as_ref().is_some_and(|c| *c.borrow())
            || auto.is_some()
                && !(autoswap::wanted(&data, &raw_t, step != SwapStep::First)
                    && st.auto().book.placing(target_id, old, &prepared.target_endpoint))
        {
            return Ok(None);
        }
        let lock = get_warp_cancel.is_none().then_some(lock);
        let written = match st.core.edit_tunnel(&tunnel_id, &body).await.map_err(runtime::write_error) {
            Ok(()) => Ok(()),
            Err(CoreWriteError::Definite(err)) => Err(err),
            Err(CoreWriteError::Ambiguous(err)) => {
                check_swap_applied(st, &prepared, &raw_t.peer.endpoint, err).await
            }
        };
        let unsure = match written {
            Ok(()) => None,
            // Сервер, может быть, сменён: итог скажет проверка, и ему нужна запись в истории. Не
            // сменён — исполнитель её уберёт.
            Err(e @ FreeVpnError::OutcomeUnknown(_)) if auto.is_some() => Some(e),
            Err(e) => {
                if auto.is_some() {
                    st.auto().book.not_placed(target_id);
                }
                return Err(e);
            }
        };

        // Сервер уже сменён: отказ записи истории, места и отпечатка не делает смену неудачной.
        let _lock = match lock {
            Some(lock) => lock,
            None => st.op_lock.lock().await,
        };
        let now = unix_now() as u64;
        let place = Place::new(&put.colo, &prepared.target_endpoint, now, found);
        // Место и отпечаток прежнего сервера затирать нечем: встал ли новый, неизвестно.
        let place = place.filter(|_| unsure.is_none());
        let id = prepared.target_id.clone();
        // Тот же сервер — правка одной маскировки, а не смена.
        let swapped = raw_t.peer.endpoint != prepared.target_endpoint;
        let record = (swapped && !created).then(|| SwapRecord {
            at: now,
            auto: auto.is_some(),
            cause: auto.as_ref().and_then(|a| a.cause),
            moved_to: auto.and_then(|a| a.moved_to),
            old_endpoint: raw_t.peer.endpoint.clone(),
            new_endpoint: prepared.target_endpoint.clone(),
            old_colo: old_colo.unwrap_or_default(),
            colo: colo.unwrap_or_default(),
            ping_ms,
            verdict: None,
            closed: false,
            unsure: unsure.is_some(),
        });
        // Снаружи `None` — маскировку смена не трогала.
        let opts = &prepared.swap_opts;
        let mask = match (&opts.awg, opts.protocol) {
            (Some(awg), protocol) => Some(runtime::generated_mask_print(awg, protocol)),
            // WireGuard — без маскировки, терять нечего.
            (None, Some(wg)) => Some(runtime::generated_mask_print(&AwgParams::default(), Some(wg))),
            (None, None) => None,
        };
        let mask = mask.filter(|_| unsure.is_none());
        if let Err(e) = st
            .update(move |d| {
                d.set_place(&id, place);
                if let Some(record) = record {
                    d.record_swap(&id, record, step == SwapStep::Next);
                }
                if let Some(mask) = mask {
                    d.set_mask(&id, mask);
                }
                Ok(())
            })
            .await
        {
            log::warn(format_args!(
                "история, место сервера и отпечаток маскировки туннеля {} не записаны: {e}",
                prepared.target_id
            ));
        }
        if let Some(e) = unsure {
            return Err(e);
        }

        let final_name = prepared
            .new_name
            .clone()
            .unwrap_or_else(|| prepared.current_name.clone());
        let before = BeforeWrite {
            enabled: raw_t.enabled,
            handshake: raw_t.handshake,
            reason: raw_t.reason,
        };
        prepared.finish(final_name, before)
    };

    st.publish("apply_swap").await;
    Ok(Some(result))
}

/// Возвращает туннелю сервер, маскировку и место, с которыми его застала автоподмена (B67). Не трогает
/// его, если сервер `from`, который она поставила, сменил человек либо туннель выключен или удалён.
/// Маскировка возвращается, только если нынешняя (отпечаток `mask`) — от операции, а не от человека.
/// `moved` — прежний сервер работал; иначе он нужен, только пока правка у kernel так и не применена.
/// `endpoint` этого не говорит: сервер уже новый, но маршрут к нему не встал — а в `endpoint` ещё прежний.
pub(crate) async fn return_server(
    st: &St,
    before: &Before,
    from: &str,
    mask: &str,
    moved: bool,
) -> Result<(), FreeVpnError> {
    let snapshot = st.snapshot(&st.data()).await?;
    let now = snapshot.own_warp().find(|t| t.id == before.tunnel.id);
    let needed = |t: &Tunnel| moved || (t.backend == Backend::Kernel && t.stale);
    let Some(now) = now.filter(|t| t.enabled && t.peer.endpoint == from && needed(t)) else {
        return Ok(());
    };
    let own_mask = runtime::mask_print(&now.interface.awg) == mask;
    let body = serde_json::to_value(runtime::build_return_body(now, &before.tunnel, own_mask))
        .map_err(|e| FreeVpnError::InvalidInput(format!("тело PUT: {e}")))?;
    match st.core.edit_tunnel(&now.id, &body).await.map_err(runtime::write_error) {
        Ok(()) => {}
        Err(CoreWriteError::Definite(err)) => return Err(err),
        // Исход неизвестен: один раз перечитываем туннель, как после обычной смены.
        Err(CoreWriteError::Ambiguous(err)) => {
            let old = &before.tunnel;
            let read = st.snapshot(&st.data()).await;
            let mut own = read.iter().flat_map(|s| s.own_warp());
            if !own.any(|t| t.id == old.id && t.peer.endpoint == old.peer.endpoint) {
                return Err(err);
            }
        }
    }
    let _lock = st.op_lock.lock().await;
    let (id, from) = (before.tunnel.id.to_string(), from.to_owned());
    let (place, mask) = (before.place.clone(), before.mask.clone().filter(|_| own_mask));
    st.update(move |d| {
        d.undo_swap(&id, &from, place, mask);
        Ok(())
    })
    .await
}

/// Исход `PUT` неизвестен (обрыв, 5xx): один раз перечитывает туннель. `Ok` — сервер сменён.
async fn check_swap_applied(
    st: &St,
    prepared: &PreparedWarpSwap,
    old_endpoint: &str,
    err: FreeVpnError,
) -> Result<(), FreeVpnError> {
    let unknown = |why: &str| {
        log::warn(format_args!(
            "исход смены сервера туннеля {} неизвестен: {err}; {why}",
            prepared.target_id
        ));
        FreeVpnError::OutcomeUnknown(
            "неизвестно, применилась ли смена сервера — проверьте туннель, прежде чем повторять"
                .to_owned(),
        )
    };
    let fresh = match st.snapshot(&st.data()).await {
        Ok(fresh) => fresh,
        Err(read_err) => return Err(unknown(&read_err.to_string())),
    };
    let Some(t) = fresh.raw_tunnel(prepared.target_mode, &prepared.target_id) else {
        return Err(FreeVpnError::TunnelGone(format!(
            "туннель {} не найден",
            prepared.target_id
        )));
    };
    let applied = t.peer.endpoint == prepared.target_endpoint;
    if applied && old_endpoint == prepared.target_endpoint {
        return Err(unknown("прежний и новый адрес совпадают"));
    }
    if applied { Ok(()) } else { Err(err) }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProtonRouteBody {
    #[serde(default, alias = "interface")]
    ifname: String,
    #[serde(default)]
    dns: Vec<String>,
}

async fn proton_connect(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicProtonAccount>, Fail> {
    require_ready(&st)?;
    let body: ProtonRouteBody = parse_optional_body(b)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;

    let public = spawn_proton_op(st, move |st| async move {
        proton_http::connect_or_rotate(&st, explicit_route, true).await
    })
    .await?;
    Ok(Json(public))
}

async fn proton_import(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicProtonAccount>, Fail> {
    require_ready(&st)?;
    let body: ProtonImportRequest = parse_body(b)?;

    let public = spawn_proton_op(st, move |st| async move {
        proton_http::import_proton(&st, body).await
    })
    .await?;
    Ok(Json(public))
}

async fn proton_refresh(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicProtonAccount>, Fail> {
    require_ready(&st)?;
    let body: ProtonRouteBody = parse_optional_body(b)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;

    let public = spawn_proton_op(st, move |st| async move {
        proton_http::refresh_proton(&st, explicit_route, true).await
    })
    .await?;
    Ok(Json(public))
}

async fn proton_delete(State(st): State<St>) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    spawn_proton_op(st, move |st| async move {
        proton_http::delete_proton(&st).await
    })
    .await?;
    Ok(Json(json!({"deleted": true})))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StopRunRequest {
    #[serde(default)]
    run_id: Option<u64>,
}

async fn scan_start(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<ScanStatus>, Fail> {
    require_ready(&st)?;
    let req: ScanRequest = parse_optional_body(b)?;
    let _turn = st.scanner.yield_auto().await;
    let status = st
        .scanner
        .start_scan(st.clone(), req, salt_now(), unix_now())
        .await?;
    Ok(Json(status))
}

async fn scan_stop(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    let req: StopRunRequest = parse_optional_body(b)?;
    let _ = st.scanner.stop_scan_for_run(req.run_id).await;
    Ok(Json(json!({"stopped": true})))
}

async fn find_junk_start(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<FindJunkStatus>, Fail> {
    require_ready(&st)?;
    let req: FindJunkRequest = parse_optional_body(b)?;
    let _turn = st.scanner.yield_auto().await;
    let status = st
        .scanner
        .start_find_junk(st.clone(), req, salt_now(), unix_now())
        .await?;
    Ok(Json(status))
}

async fn find_junk_stop(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    let req: StopRunRequest = parse_optional_body(b)?;
    let _ = st.scanner.stop_find_junk_for_run(req.run_id).await;
    Ok(Json(json!({"stopped": true})))
}

async fn find_junk_apply(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<AwgParams>, Fail> {
    require_ready(&st)?;
    let req: FindJunkApplyRequest = parse_body(b)?;
    let applied = spawn_op(st, move |st| async move {
        let (applied, applied_status) = {
            let _lock = st.op_lock.lock().await;
            let coord = st.scanner.find_junk_coordinator_snapshot();
            let run_id = req.run_id;
            let (awg, applied_attempt) = st.update(move |d| coord.apply(&req, d)).await?;
            let status = st.scanner.mark_find_junk_applied(run_id, applied_attempt);
            (awg, status)
        };
        st.publish("find_junk_applied").await;
        if st.should_publish_streams()
            && let Some(status) = &applied_status
        {
            st.publish_find_junk_stream(status).await;
        }
        Ok(applied)
    })
    .await?;
    Ok(Json(applied))
}

async fn get_warp_start(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<GetWarpStatus>, Fail> {
    require_ready(&st)?;
    let req: GetWarpRequest = parse_optional_body(b)?;
    let _turn = st.scanner.yield_auto().await;
    let status = st
        .scanner
        .start_get_warp(st.clone(), req, salt_now(), unix_now())
        .await?;
    Ok(Json(status))
}

async fn get_warp_stop(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    let req: StopRunRequest = parse_optional_body(b)?;
    let _ = st.scanner.stop_get_warp_for_run(req.run_id).await;
    Ok(Json(json!({"stopped": true})))
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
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
    use crate::autoswap::{AutoRun, Search};
    use crate::data::{DATA_SCHEMA_VERSION, ModuleData};
    use crate::error::FreeVpnError;
    use crate::fetch::FetchClient;
    use crate::scanner_exec::ScannerRuntime;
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
                        d.config.scan_interface = "wg0".to_owned();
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
        assert_eq!(
            st.data().config.scan_interface,
            "wg0",
            "отцепленная операция обязана довести запись в хранилище до конца"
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
        assert!(super::state_get(State(st.clone())).await.ok().unwrap().0.key_change_unconfirmed);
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
        assert!(!super::state_get(State(st.clone())).await.ok().unwrap().0.key_change_unconfirmed);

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

    // B69: история и место — одной записью файла. Мутация: `set_place` отдельным `update` → красный.
    #[tokio::test]
    async fn swap_and_place_in_one_write() {
        let (_dir, fake, st) = test_state("fv-api-one-write").await;
        let mut t: Value =
            serde_json::from_str(include_str!("../../awgm-proto/testdata/tunnel.json")).unwrap();
        t["id"] = json!("t-oneaaa");
        t["createdBy"] = json!(NAME);
        t["peer"]["publicKey"] = json!(WARP_PEER_PUBLIC_KEY);
        t["peer"]["endpoint"] = json!("162.159.192.1:2408");
        fake.rule("GET", "/tunnels", 200, json!([t]));
        fake.rule("PUT", "/tunnels/t-oneaaa", 204, Value::Null);
        st.update(|d| {
            d.mark_owned("t-oneaaa".to_owned());
            Ok(())
        })
        .await
        .unwrap();
        let mut snaps = st.store.subscribe();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_in = seen.clone();
        tokio::spawn(async move {
            while snaps.changed().await.is_ok() {
                let d = snaps.borrow_and_update().clone();
                seen_in.lock().unwrap().push((d.places.len(), d.swaps.len()));
            }
        });
        let body = json!({"action": "swap", "targetId": "t-oneaaa", "colo": "HEL",
                          "endpoint": "162.159.192.2:2408"});
        let _ = apply_post(State(st), Ok(Bytes::from(body.to_string()))).await.ok().unwrap();
        tokio::task::yield_now().await;
        assert_eq!(*seen.lock().unwrap(), [(1, 1)]);
    }

    // B67: автоподмена отменена, а поиск ещё не начат: следующий туннель из очереди не должен занять его
    // раньше пользователя. Мутация: метку не проверять → красный.
    #[tokio::test]
    async fn auto_waits_while_the_user_takes_the_search() {
        let (dir, _fake, mut st) = test_state("fv-user-turn").await;
        let bin = dir.join("bin/awgm-warpscout");
        std::fs::create_dir(dir.join("bin")).unwrap();
        // Аккаунтов нет — до запуска дело не дойдёт.
        std::fs::write(&bin, "").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        st.scanner = ScannerRuntime::new(dir.join("."));
        let start = || {
            let run =
                AutoRun { search: Search::Fast, tried: Vec::new(), cause: None, moved_to: None };
            st.scanner.start_auto_swap(st.clone(), "t-swpaaa", run, 1)
        };
        let turn = st.scanner.yield_auto().await;
        assert!(matches!(start().await, Err(FreeVpnError::ScannerBusy(_))));
        drop(turn);
        assert!(start().await.is_ok());
        st.scanner.shutdown().await;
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

        assert!(!st.retire_pending_account(&active, None).await);
        assert!(!st.retire_pending_account(&missing, None).await);
        assert!(uf.calls().is_empty());
    }
}
