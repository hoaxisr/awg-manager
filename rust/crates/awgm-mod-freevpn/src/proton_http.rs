//! Единый асинхронный рабочий путь ProtonVPN поверх [`crate::fetch::FetchClient`],
//! `awgm-store` и `awgm_proto::Core`:
//! - официальный гостевой поток `https://vpn-api.proton.me` (`sessions` → `credentialless` → `certificate` → `logicals`);
//! - `Mode: "persistent"`, `Duration: "10080 min"`, `Renew: true` для уже зарегистрированного ключа;
//! - немедленная запись токенов после `/auth/v4/refresh` (с 5 с доведением при остановке и
//!   удержанием новых токенов в памяти при сбое диска) и срока сертификата до списка серверов;
//! - смена ключа без удаления собственных туннелей (`oldKeys` + `PUT /tunnels/{id}`);
//! - автопродление по `timerfd` (`CLOCK_REALTIME`, `TFD_TIMER_ABSTIME`) и целевым событиям
//!   (маршрут / WAN и туннели ProtonVPN) без таймерных повторов и опроса.

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use awgm_proto::tunnel::WanRef;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use zeroize::Zeroize;

use crate::api::{Route, St, effective_warp_route};
use crate::data::ModuleData;
use crate::error::FreeVpnError;
use crate::fetch::{FetchClient, FetchError, FetchRequest};
use crate::log;
use crate::proton::{
    PROTON_CERT_DURATION, PROTON_TUNNEL_IPV4, ParsedLogicals, ProtonAccount, ProtonApiError,
    ProtonApplyRequest, ProtonImportRequest, ProtonSecrets, ProtonSource, PublicProtonAccount,
    apply_cert_times, check_owned_proton_target, check_proton_key_free_for_delete,
    check_proton_key_moveable, generate_proton_keys, merge_proton_servers, parse_import_confs,
    proton_cert_public_pem, proton_key_owners, proton_used_servers, stream_parse_free_servers,
};
use crate::runtime::{self, CoreWriteError, SnapshotDir, TunnelCreateSpec};
use crate::warp::{self, ApplyResult, TunnelRef};
use crate::warp_http::random_secret_bytes;

/// Официальный API ProtonVPN.
pub const PROTON_API_BASE: &str = "https://vpn-api.proton.me";
/// Заголовок `x-pm-appversion`, без которого API Proton отвечает 422.
pub const PROTON_APP_VERSION: &str = "android-vpn@5.22.38.0";
/// Заголовок `user-agent` клиента API Proton.
pub const PROTON_USER_AGENT: &str = "AWGM/3.0.0";

const PROTON_ACCEPT: &str = "application/vnd.protonmail.v1+json";
/// Предел тела и срок для коротких управляющих вызовов API Proton.
pub const PROTON_CTRL_MAX_BYTES: u64 = 4 << 20;
pub const PROTON_CTRL_TIMEOUT_SEC: u64 = 30;
/// Предел тела и срок для каталога `/vpn/v2/logicals` (8 МиБ для роутеров со 128 МБ ОЗУ).
pub const PROTON_LOGICALS_MAX_BYTES: u64 = 8 << 20;
pub const PROTON_LOGICALS_TIMEOUT_SEC: u64 = 60;
/// Время на завершение уже отправленного `/auth/v4/refresh` при остановке модуля (как в 2.x).
pub const PROTON_REFRESH_STOP_GRACE: Duration = Duration::from_secs(5);

const PROTON_LOGICALS_PATH: &str =
    "/vpn/v2/logicals?WithEntriesForProtocols=WireGuardUDP&WithState=true";
pub(crate) const PROTON_CLOCK_HINT: &str =
    "по часам роутера ключ истёк сразу после продления — проверьте время роутера";

/// Одноразовые токены, выданные `/auth/v4/refresh`, но не попавшие на диск из-за сбоя записи.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct UnsavedProtonTokens {
    pub public_key: String,
    pub uid: String,
    pub access_token: String,
    pub refresh_token: String,
}

impl Drop for UnsavedProtonTokens {
    fn drop(&mut self) {
        self.public_key.zeroize();
        self.uid.zeroize();
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

/// Наблюдаемое состояние ProtonVPN в памяти (не хранится в `AWGM_DATA_FILE`).
pub(crate) struct ProtonRuntime {
    inner: Mutex<ProtonRuntimeInner>,
    now_fn: Arc<dyn Fn() -> i64 + Send + Sync>,
    custom_clock: bool,
    worker_tx: watch::Sender<(u64, bool)>,
}

struct ProtonRuntimeInner {
    proton_error: String,
    proton_move_error: String,
    tried_renew_key: String,
    tried_move_reason: Option<u64>,
    reason_seq: u64,
    wake_tx: Option<mpsc::UnboundedSender<()>>,
    unsaved_tokens: Option<UnsavedProtonTokens>,
}

impl ProtonRuntime {
    pub(crate) fn new(
        now_fn: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
        worker_tx: Option<watch::Sender<(u64, bool)>>,
    ) -> Self {
        let custom_clock = now_fn.is_some();
        let clock = now_fn.unwrap_or_else(|| {
            Arc::new(|| {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0)
            })
        });
        let worker_tx = worker_tx.unwrap_or_else(|| watch::channel((0, false)).0);
        Self {
            inner: Mutex::new(ProtonRuntimeInner {
                proton_error: String::new(),
                proton_move_error: String::new(),
                tried_renew_key: String::new(),
                tried_move_reason: None,
                reason_seq: 0,
                wake_tx: None,
                unsaved_tokens: None,
            }),
            now_fn: clock,
            custom_clock,
            worker_tx,
        }
    }

    pub(crate) fn now_unix(&self) -> i64 {
        (self.now_fn)()
    }

    pub(crate) fn uses_custom_clock(&self) -> bool {
        self.custom_clock
    }

    pub(crate) fn set_wake_tx(&self, tx: Option<mpsc::UnboundedSender<()>>) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.wake_tx = tx;
    }

    pub(crate) fn errors(&self) -> (String, String) {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        (g.proton_error.clone(), g.proton_move_error.clone())
    }

    pub(crate) fn wake(&self) {
        let tx = {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.wake_tx.clone()
        };
        if let Some(tx) = tx {
            let _ = tx.send(());
        }
    }

    /// Фиксирует целевую внешнюю причину повторить неудавшееся продление или перевод и будит
    /// фоновую задачу.
    pub(crate) fn note_reason_and_wake(&self) {
        let tx = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.reason_seq = g.reason_seq.wrapping_add(1);
            g.wake_tx.clone()
        };
        if let Some(tx) = tx {
            let _ = tx.send(());
        }
    }

    fn mark_worker_busy(&self, busy: bool) {
        self.worker_tx.send_modify(|state| {
            state.1 = busy;
        });
    }

    fn mark_worker_pass_done(&self) {
        self.worker_tx.send_modify(|state| {
            state.0 = state.0.saturating_add(1);
            state.1 = false;
        });
    }

    fn reason_seq(&self) -> u64 {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.reason_seq
    }

    fn clear_renew_error(&self, tried_key: String) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.proton_error.clear();
        g.tried_renew_key = tried_key;
    }

    fn set_renew_error(&self, tried_key: String, msg: String) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.proton_error = msg;
        g.tried_renew_key = tried_key;
    }

    fn mark_renew_tried(&self, tried_key: String) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.tried_renew_key = tried_key;
    }

    fn should_skip_renew(&self, why: &str) -> bool {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.tried_renew_key == why
    }

    fn clear_move_error(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.proton_move_error.clear();
        g.tried_move_reason = None;
    }

    fn set_move_error(&self, reason: Option<u64>, msg: String) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.proton_move_error = msg;
        g.tried_move_reason = reason;
    }

    fn should_skip_move(&self, reason: u64) -> bool {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.tried_move_reason == Some(reason)
    }

    pub(crate) fn set_unsaved_tokens(&self, tokens: UnsavedProtonTokens) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.unsaved_tokens = Some(tokens);
    }

    pub(crate) fn unsaved_tokens(&self) -> Option<UnsavedProtonTokens> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.unsaved_tokens.clone()
    }

    pub(crate) fn clear_unsaved_tokens_if_eq(&self, expected: &UnsavedProtonTokens) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.unsaved_tokens.as_ref() == Some(expected) {
            g.unsaved_tokens = None;
        }
    }

    pub(crate) fn clear_unsaved_tokens(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.unsaved_tokens = None;
    }

    pub(crate) fn apply_unsaved_tokens(&self, data: &mut ModuleData) {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tokens) = &g.unsaved_tokens {
            apply_tokens_overlay(data, tokens);
        }
    }

    fn clear_all(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.proton_error.clear();
        g.proton_move_error.clear();
        g.tried_renew_key.clear();
        g.tried_move_reason = None;
        g.unsaved_tokens = None;
    }
}

pub(crate) fn apply_tokens_overlay(data: &mut ModuleData, tokens: &UnsavedProtonTokens) {
    if let Some(cur) = data.proton.as_mut()
        && cur.public_key == tokens.public_key
        && cur.secrets.uid == tokens.uid
    {
        cur.secrets.access_token = tokens.access_token.clone();
        cur.secrets.refresh_token = tokens.refresh_token.clone();
    }
}

struct GuestSession {
    uid: String,
    access_token: String,
    refresh_token: String,
}

struct CertInfo {
    expiration_unix: i64,
    refresh_unix: i64,
}

struct ProtonCall<'a> {
    method: &'a str,
    path: &'a str,
    uid: &'a str,
    access_token: &'a str,
    body: Option<&'a str>,
    route: Option<&'a (String, Vec<String>)>,
    timeout_sec: u64,
    max_bytes: u64,
    stop_grace: Option<Duration>,
}

async fn send_proton_raw(
    fetch: &FetchClient,
    call: ProtonCall<'_>,
) -> Result<(u16, String), ProtonApiError> {
    let url = format!("{}{}", PROTON_API_BASE.trim_end_matches('/'), call.path);
    let mut headers: Vec<(&str, String)> = Vec::with_capacity(6);
    headers.push(("x-pm-appversion", PROTON_APP_VERSION.to_owned()));
    headers.push(("user-agent", PROTON_USER_AGENT.to_owned()));
    headers.push(("accept", PROTON_ACCEPT.to_owned()));
    if call.body.is_some() {
        headers.push(("content-type", "application/json".to_owned()));
    }
    if !call.uid.is_empty() {
        headers.push(("x-pm-uid", call.uid.to_owned()));
    }
    if !call.access_token.is_empty() {
        headers.push(("authorization", format!("Bearer {}", call.access_token)));
    }
    let header_refs: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let (status, _hdrs, reply) = fetch
        .request_with_stop_grace(
            FetchRequest {
                method: call.method,
                url: &url,
                headers: &header_refs,
                body: call.body.unwrap_or(""),
                route: call.route,
                timeout_sec: Some(call.timeout_sec),
                max_bytes: Some(call.max_bytes),
            },
            call.stop_grace,
        )
        .await
        .map_err(|e| {
            let cancelled = matches!(e, FetchError::Cancelled);
            ProtonApiError::transport(e.message().to_owned(), cancelled)
        })?;
    Ok((status, reply))
}

async fn send_proton(
    fetch: &FetchClient,
    call: ProtonCall<'_>,
) -> Result<(u16, Value), ProtonApiError> {
    let (status, reply_body) = send_proton_raw(fetch, call).await?;
    let val = parse_envelope(status, &reply_body)?;
    Ok((status, val))
}

impl<'a> ProtonCall<'a> {
    fn ctrl(
        method: &'a str,
        path: &'a str,
        uid: &'a str,
        access_token: &'a str,
        body: Option<&'a str>,
        route: Option<&'a (String, Vec<String>)>,
    ) -> Self {
        Self {
            method,
            path,
            uid,
            access_token,
            body,
            route,
            timeout_sec: PROTON_CTRL_TIMEOUT_SEC,
            max_bytes: PROTON_CTRL_MAX_BYTES,
            stop_grace: None,
        }
    }
}

fn parse_envelope(status: u16, body: &str) -> Result<Value, ProtonApiError> {
    let value: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(e) => {
            if status != 200 {
                return Err(ProtonApiError {
                    status,
                    code: 0,
                    message: format!("HTTP {status}"),
                    session_dead: false,
                    cancelled: false,
                });
            }
            return Err(ProtonApiError {
                status,
                code: 0,
                message: format!(
                    "API Proton: разбор ответа: строка {}, колонка {}",
                    e.line(),
                    e.column()
                ),
                session_dead: false,
                cancelled: false,
            });
        }
    };
    let code = value.get("Code").and_then(Value::as_i64).unwrap_or(0);
    let message = value
        .get("Error")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if status != 200 || code != 1000 {
        let code = i32::try_from(code).unwrap_or(if code < 0 { i32::MIN } else { i32::MAX });
        return Err(ProtonApiError {
            status,
            code,
            message,
            session_dead: false,
            cancelled: false,
        });
    }
    Ok(value)
}

fn clean_json_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn required_json_field(status: u16, value: &Value, key: &str) -> Result<String, ProtonApiError> {
    clean_json_field(value, key).ok_or_else(|| ProtonApiError {
        status,
        code: 0,
        message: format!("API Proton: в ответе нет обязательного поля {key}"),
        session_dead: false,
        cancelled: false,
    })
}

async fn fetch_guest_session(
    fetch: &FetchClient,
    route: Option<&(String, Vec<String>)>,
) -> Result<GuestSession, ProtonApiError> {
    let (init_status, init) = send_proton(
        fetch,
        ProtonCall::ctrl("POST", "/auth/v4/sessions", "", "", Some("{}"), route),
    )
    .await?;
    let init_uid = required_json_field(init_status, &init, "UID")?;
    let init_access = required_json_field(init_status, &init, "AccessToken")?;
    let init_refresh = clean_json_field(&init, "RefreshToken").unwrap_or_default();

    let (guest_status, guest) = send_proton(
        fetch,
        ProtonCall::ctrl(
            "POST",
            "/auth/v4/credentialless",
            &init_uid,
            &init_access,
            Some("{}"),
            route,
        ),
    )
    .await?;
    let uid = clean_json_field(&guest, "UID").unwrap_or(init_uid);
    let access_token = clean_json_field(&guest, "AccessToken").unwrap_or(init_access);
    let refresh_token = clean_json_field(&guest, "RefreshToken").unwrap_or(init_refresh);
    if uid.is_empty() || access_token.is_empty() {
        return Err(ProtonApiError {
            status: guest_status,
            code: 0,
            message: "API Proton: сервис вернул неполную гостевую сессию".to_owned(),
            session_dead: false,
            cancelled: false,
        });
    }
    Ok(GuestSession {
        uid,
        access_token,
        refresh_token,
    })
}

async fn refresh_access_token(
    fetch: &FetchClient,
    secrets: &ProtonSecrets,
    route: Option<&(String, Vec<String>)>,
) -> Result<(String, Option<String>), ProtonApiError> {
    if secrets.refresh_token.trim().is_empty() {
        return Err(ProtonApiError::session_dead(
            401,
            0,
            "сессия устарела".to_owned(),
        ));
    }
    #[derive(Serialize)]
    struct RefreshBody<'a> {
        #[serde(rename = "UID")]
        uid: &'a str,
        #[serde(rename = "RefreshToken")]
        refresh_token: &'a str,
        #[serde(rename = "ResponseType")]
        response_type: &'static str,
        #[serde(rename = "GrantType")]
        grant_type: &'static str,
        #[serde(rename = "RedirectURI")]
        redirect_uri: &'static str,
    }
    #[derive(Deserialize, Default)]
    struct RefreshResp {
        #[serde(rename = "AccessToken", default)]
        access_token: Option<String>,
        #[serde(rename = "RefreshToken", default)]
        refresh_token: Option<String>,
    }

    let body = serde_json::to_string(&RefreshBody {
        uid: &secrets.uid,
        refresh_token: &secrets.refresh_token,
        response_type: "token",
        grant_type: "refresh_token",
        redirect_uri: "https://protonmail.ch",
    })
    .map_err(|e| ProtonApiError::transport(format!("API Proton: тело запроса: {e}"), false))?;

    // Токен одноразовый: остановка модуля не обрывает уже отправленный запрос сразу,
    // давая ему короткий срок (5 с) дойти и сохраниться.
    let mut call = ProtonCall::ctrl(
        "POST",
        "/auth/v4/refresh",
        &secrets.uid,
        "",
        Some(&body),
        route,
    );
    call.stop_grace = Some(PROTON_REFRESH_STOP_GRACE);
    let (status, value) = match send_proton(fetch, call).await {
        Ok(v) => v,
        Err(err) if matches!(err.status, 400 | 401 | 422) => {
            return Err(ProtonApiError::session_dead(
                err.status,
                err.code,
                err.message,
            ));
        }
        Err(err) => return Err(err),
    };
    let resp: RefreshResp = serde_json::from_value(value).map_err(|e| ProtonApiError {
        status,
        code: 0,
        message: format!("API Proton: разбор refresh: {e}"),
        session_dead: false,
        cancelled: false,
    })?;
    let access_token = resp.access_token.unwrap_or_default();
    if access_token.is_empty() {
        return Err(ProtonApiError {
            status,
            code: 0,
            message: "API Proton: пустой токен".to_owned(),
            session_dead: false,
            cancelled: false,
        });
    }
    let refresh_token = resp.refresh_token.filter(|t| !t.is_empty());
    Ok((access_token, refresh_token))
}

async fn register_certificate(
    fetch: &FetchClient,
    secrets: &ProtonSecrets,
    cert_pem: &str,
    renew: bool,
    route: Option<&(String, Vec<String>)>,
) -> Result<CertInfo, ProtonApiError> {
    #[derive(Serialize)]
    struct CertBody<'a> {
        #[serde(rename = "ClientPublicKey")]
        client_public_key: &'a str,
        #[serde(rename = "Mode")]
        mode: &'static str,
        #[serde(rename = "DeviceName")]
        device_name: &'static str,
        #[serde(rename = "Duration")]
        duration: &'static str,
        #[serde(rename = "Renew", skip_serializing_if = "std::ops::Not::not")]
        renew: bool,
    }
    #[derive(Deserialize, Default)]
    struct CertResp {
        #[serde(rename = "ExpirationTime", default)]
        expiration_time: Option<Value>,
        #[serde(rename = "RefreshTime", default)]
        refresh_time: Option<Value>,
    }

    let body = serde_json::to_string(&CertBody {
        client_public_key: cert_pem,
        mode: "persistent",
        device_name: "AWG Manager",
        duration: PROTON_CERT_DURATION,
        renew,
    })
    .map_err(|e| ProtonApiError::transport(format!("API Proton: тело запроса: {e}"), false))?;

    let (status, value) = send_proton(
        fetch,
        ProtonCall::ctrl(
            "POST",
            "/vpn/v1/certificate",
            &secrets.uid,
            &secrets.access_token,
            Some(&body),
            route,
        ),
    )
    .await?;
    let resp: CertResp = serde_json::from_value(value).map_err(|e| ProtonApiError {
        status,
        code: 0,
        message: format!("API Proton: разбор сертификата: {e}"),
        session_dead: false,
        cancelled: false,
    })?;
    let expiration_unix = resp
        .expiration_time
        .as_ref()
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let refresh_unix = resp
        .refresh_time
        .as_ref()
        .and_then(Value::as_i64)
        .unwrap_or(0);
    Ok(CertInfo {
        expiration_unix,
        refresh_unix,
    })
}

async fn fetch_free_servers(
    fetch: &FetchClient,
    secrets: &ProtonSecrets,
    watched_endpoints: &BTreeSet<String>,
    route: Option<&(String, Vec<String>)>,
) -> Result<ParsedLogicals, ProtonApiError> {
    let (status, reply_body) = send_proton_raw(
        fetch,
        ProtonCall {
            method: "GET",
            path: PROTON_LOGICALS_PATH,
            uid: &secrets.uid,
            access_token: &secrets.access_token,
            body: None,
            route,
            timeout_sec: PROTON_LOGICALS_TIMEOUT_SEC,
            max_bytes: PROTON_LOGICALS_MAX_BYTES,
            stop_grace: None,
        },
    )
    .await?;
    stream_parse_free_servers(status, &reply_body, watched_endpoints)
}

enum AuthedError {
    Api(ProtonApiError),
    Domain(FreeVpnError),
}

impl AuthedError {
    fn needs_new_key(&self) -> bool {
        matches!(self, Self::Api(e) if e.needs_new_key())
    }

    fn is_cancelled(&self) -> bool {
        matches!(self, Self::Api(e) if e.cancelled)
    }

    fn into_domain(self) -> FreeVpnError {
        match self {
            Self::Api(e) => e.to_domain_error(),
            Self::Domain(e) => e,
        }
    }
}

/// Выполняет `call` с сессией `acct`; на `401` однократно обновляет токен через
/// `/auth/v4/refresh` (не обрывая запрос сразу по остановке), держит новые токены в памяти
/// при сбое записи на диск и немедленно сохраняет их на диск до повтора.
async fn proton_authed<T, F, Fut>(
    st: &St,
    acct: &mut ProtonAccount,
    route: Option<&(String, Vec<String>)>,
    mut call: F,
) -> Result<T, AuthedError>
where
    F: FnMut(ProtonSecrets) -> Fut,
    Fut: Future<Output = Result<T, ProtonApiError>>,
{
    match call(acct.secrets.clone()).await {
        Ok(v) => Ok(v),
        Err(err) if err.is_unauthorized() => {
            let (new_access, new_refresh) =
                refresh_access_token(&st.fetch, &acct.secrets, route)
                    .await
                    .map_err(AuthedError::Api)?;
            let expected_pub = acct.public_key.clone();
            let expected_uid = acct.secrets.uid.clone();
            acct.secrets.access_token = new_access.clone();
            if let Some(rt) = &new_refresh {
                acct.secrets.refresh_token = rt.clone();
            }
            // Refresh-токен одноразовый: держим в памяти до успешной записи на диск, чтобы
            // сбой I/O не откатил память на уже погашенный токен.
            st.proton_rt.set_unsaved_tokens(UnsavedProtonTokens {
                public_key: expected_pub.clone(),
                uid: expected_uid.clone(),
                access_token: acct.secrets.access_token.clone(),
                refresh_token: acct.secrets.refresh_token.clone(),
            });
            let rt_save = new_refresh.clone();
            st.update(move |d| {
                if let Some(cur) = d.proton.as_mut()
                    && cur.public_key == expected_pub
                    && cur.secrets.uid == expected_uid
                {
                    cur.secrets.access_token = new_access;
                    if let Some(rt) = rt_save {
                        cur.secrets.refresh_token = rt;
                    }
                }
                Ok(())
            })
            .await
            .map_err(AuthedError::Domain)?;
            if st.fetch.is_stopped() {
                return Err(AuthedError::Api(ProtonApiError::transport(
                    "операция прервана при остановке модуля".to_owned(),
                    true,
                )));
            }
            call(acct.secrets.clone()).await.map_err(AuthedError::Api)
        }
        Err(err) => Err(AuthedError::Api(err)),
    }
}

/// Загружает `/vpn/v2/logicals`, сливает с рабочими серверами своих туннелей от прежней записи
/// Free (`prev_free`) и сохраняет обновлённый список серверов в `d.proton`.
async fn load_and_save_servers(
    st: &St,
    acct: &mut ProtonAccount,
    prev_free: Option<&ProtonAccount>,
    route: Option<&(String, Vec<String>)>,
) -> Result<(), AuthedError> {
    let fresh_data = st.data();
    let snapshot = st.snapshot(&fresh_data).await.map_err(AuthedError::Domain)?;
    let watched = watched_proton_endpoints(snapshot.tunnels());
    let parsed = proton_authed(st, acct, route, |sec| {
        let f = st.fetch.clone();
        let w = watched.clone();
        let r = route.cloned();
        async move { fetch_free_servers(&f, &sec, &w, r.as_ref()).await }
    })
    .await?;

    if parsed.servers.is_empty() {
        return Err(AuthedError::Domain(FreeVpnError::Upstream(
            "список серверов: бесплатных серверов в работе нет — повторите позже".to_owned(),
        )));
    }

    let used = proton_used_servers(
        snapshot.tunnels(),
        &fresh_data.proton_tunnels,
        prev_free,
        &parsed.servers,
        &parsed.down_endpoints,
    );
    let merged = merge_proton_servers(parsed.servers, used);
    let now_list = st.proton_rt.now_unix();
    acct.servers = merged.clone();
    acct.servers_at_unix = now_list;
    let expected_pub = acct.public_key.clone();
    st.update(move |d| {
        if let Some(cur) = d.proton.as_mut()
            && cur.public_key == expected_pub
        {
            cur.servers = merged;
            cur.servers_at_unix = now_list;
        }
        Ok(())
    })
    .await
    .map_err(AuthedError::Domain)?;
    Ok(())
}

/// Останавливает автозамену ключа при отказе автоматической регистрации нового аккаунта.
async fn stop_auto_replace(st: &St, err: &FreeVpnError) {
    let msg = format!(
        "ключ больше не действует, а новый зарегистрировать не удалось: {err} — нажмите «Сменить ключ»"
    );
    log::warn(format_args!("ProtonVPN: {msg}"));
    st.proton_rt.set_renew_error(String::new(), msg.clone());
    let msg_save = msg;
    if let Err(se) = st
        .update(move |d| {
            if let Some(a) = d.proton.as_mut() {
                a.need_key = msg_save;
            }
            Ok(())
        })
        .await
    {
        log::warn(format_args!(
            "ProtonVPN: состояние needKey не сохранено: {se}"
        ));
    }
    st.publish("proton_need_key").await;
}

/// Подключение новой гостевой учётной записи ProtonVPN Free или «Смена ключа» с переводом
/// собственных туннелей без их удаления. Выполняется под `st.proton_lock`.
pub(crate) async fn connect_or_rotate(
    st: &St,
    explicit_route: Route,
    by_user: bool,
) -> Result<PublicProtonAccount, FreeVpnError> {
    let data = st.data();
    // Снимаем прежнюю запись Free ДО сохранения новой: серверы своих конфигов (`custom`)
    // никогда не переносятся в список Free.
    let prev_free = data
        .proton
        .clone()
        .filter(|p| p.source == ProtonSource::Free);
    let route = effective_warp_route(explicit_route, &data.config);
    let snapshot = st.snapshot(&data).await?;
    check_proton_key_moveable(snapshot.tunnels(), &data, &data.proton_keys(), "")?;

    let keys = generate_proton_keys(random_secret_bytes()?);
    check_proton_key_moveable(snapshot.tunnels(), &data, &[], &keys.wg_public_key)?;

    let session = match fetch_guest_session(&st.fetch, route.as_ref()).await {
        Ok(s) => s,
        Err(err) => {
            let dom = err.to_domain_error();
            if !by_user && !err.cancelled && !st.fetch.is_stopped() {
                stop_auto_replace(st, &dom).await;
            }
            return Err(dom);
        }
    };

    let secrets = ProtonSecrets {
        private_key: keys.wg_private_key.clone(),
        uid: session.uid,
        access_token: session.access_token,
        refresh_token: session.refresh_token,
    };

    let cert = match register_certificate(
        &st.fetch,
        &secrets,
        &keys.cert_public_pem,
        false,
        route.as_ref(),
    )
    .await
    {
        Ok(c) => c,
        Err(err) => {
            let dom = err.to_domain_error();
            if !by_user && !err.cancelled && !st.fetch.is_stopped() {
                stop_auto_replace(st, &dom).await;
            }
            return Err(dom);
        }
    };

    let now = st.proton_rt.now_unix();
    let mut promoted = ProtonAccount {
        source: ProtonSource::Free,
        public_key: keys.wg_public_key.clone(),
        cert_expires_unix: 0,
        cert_refresh_unix: 0,
        servers: prev_free
            .as_ref()
            .map(|p| p.servers.clone())
            .unwrap_or_default(),
        servers_at_unix: 0,
        old_keys: Vec::new(),
        need_key: String::new(),
        secrets,
    };
    apply_cert_times(&mut promoted, cert.expiration_unix, cert.refresh_unix, now);

    // П. 17: сохраняем новый аккаунт, токены, срок сертификата и `oldKeys` СРАЗУ после
    // `/vpn/v1/certificate`, до загрузки `/vpn/v2/logicals`.
    let mut active = st
        .update(move |d| {
            let mut next = promoted;
            next.old_keys = d
                .proton_keys()
                .into_iter()
                .filter(|k| k != &next.public_key)
                .collect();
            d.proton = Some(next.clone());
            Ok(next)
        })
        .await?;
    st.proton_rt.clear_unsaved_tokens();
    st.proton_rt.clear_renew_error(String::new());

    if let Err(err) = load_and_save_servers(st, &mut active, prev_free.as_ref(), route.as_ref()).await {
        let cancelled = err.is_cancelled();
        let dom = err.into_domain();
        let now_fail = st.proton_rt.now_unix();
        let why_fail = renew_why(
            st.proton_rt.reason_seq(),
            &route_key_from_config(&st.data()),
            &active,
            now_fail,
        );
        // Помечаем текущую причину исчерпанной: фоновая задача проснётся, взведёт срок
        // сертификата и не уйдёт в мгновенный повтор без нового события.
        st.proton_rt.mark_renew_tried(why_fail);
        // Переводим туннели на новый ключ, только если уже есть рабочие серверы Free
        // (при переходе с custom без списка Free сервер из конфига не подходит).
        if !active.old_keys.is_empty()
            && !active.servers.is_empty()
            && !cancelled
            && !st.fetch.is_stopped()
        {
            let _ = move_proton_tunnels(st, &mut active, Some(st.proton_rt.reason_seq())).await;
        }
        st.publish("proton_connected").await;
        return Err(dom);
    }

    let move_res = move_proton_tunnels(st, &mut active, Some(st.proton_rt.reason_seq())).await;
    st.publish("proton_connected").await;
    // Автозамена: аккаунт уже новый, ошибка перевода видна в `protonMoveError`.
    if let Err(err) = move_res
        && by_user
    {
        return Err(err);
    }
    let final_acct = st.data().proton.unwrap_or(active);
    log::info(format_args!(
        "ProtonVPN: зарегистрирован ключ, серверов: {}",
        final_acct.servers.len()
    ));
    Ok(final_acct.to_public(st.proton_rt.now_unix()))
}

/// Продление сертификата и обновление серверов ProtonVPN Free (ручное и автоматическое).
/// Выполняется под `st.proton_lock`.
pub(crate) async fn refresh_proton(
    st: &St,
    explicit_route: Route,
    by_user: bool,
) -> Result<PublicProtonAccount, FreeVpnError> {
    let data = st.data();
    let mut acct = data
        .proton
        .clone()
        .ok_or_else(|| FreeVpnError::NoAccount("ProtonVPN не подключён".to_owned()))?;
    if acct.source != ProtonSource::Free || !acct.has_session() {
        return Err(FreeVpnError::ProtonNoSession(
            "импортированный аккаунт ProtonVPN не имеет сессии для обновления".to_owned(),
        ));
    }

    let route = effective_warp_route(explicit_route.clone(), &data.config);
    let now = st.proton_rt.now_unix();
    let need_cert = by_user || acct.needs_cert_refresh(now);
    let need_servers = by_user || need_cert || acct.needs_initial_servers();

    if need_cert {
        let cert_pem = proton_cert_public_pem(&acct.secrets.private_key).map_err(|_| {
            FreeVpnError::Storage("повреждённый ключ учётной записи ProtonVPN".to_owned())
        })?;
        let renew_flag = acct.cert_expires_unix > 0;
        let cert_res = proton_authed(st, &mut acct, route.as_ref(), |sec| {
            let f = st.fetch.clone();
            let pem = cert_pem.clone();
            let r = route.clone();
            async move { register_certificate(&f, &sec, &pem, renew_flag, r.as_ref()).await }
        })
        .await;

        let cert = match cert_res {
            Ok(c) => c,
            Err(err) if err.needs_new_key() => {
                let dom = err.into_domain();
                log::warn(format_args!(
                    "ProtonVPN: прежний ключ продлить нельзя, регистрирую новый: {dom}"
                ));
                return connect_or_rotate(st, explicit_route, by_user).await;
            }
            Err(err) => return Err(err.into_domain()),
        };

        apply_cert_times(&mut acct, cert.expiration_unix, cert.refresh_unix, now);
        acct.need_key.clear();

        // П. 17: срок сертификата сохраняется СРАЗУ после `/vpn/v1/certificate`,
        // до загрузки `/vpn/v2/logicals`.
        let exp = acct.cert_expires_unix;
        let ref_t = acct.cert_refresh_unix;
        let expected_pub = acct.public_key.clone();
        st.update(move |d| {
            if let Some(cur) = d.proton.as_mut()
                && cur.public_key == expected_pub
            {
                cur.cert_expires_unix = exp;
                cur.cert_refresh_unix = ref_t;
                cur.need_key.clear();
            }
            Ok(())
        })
        .await?;
    }

    if need_servers {
        let prev_for_merge = acct.clone();
        if let Err(err) =
            load_and_save_servers(st, &mut acct, Some(&prev_for_merge), route.as_ref()).await
        {
            if err.needs_new_key() {
                let dom = err.into_domain();
                log::warn(format_args!(
                    "ProtonVPN: сессия недействительна при загрузке серверов, регистрирую новый ключ: {dom}"
                ));
                return connect_or_rotate(st, explicit_route, by_user).await;
            }
            if by_user {
                let why_fail = renew_why(
                    st.proton_rt.reason_seq(),
                    &route_key_from_config(&st.data()),
                    &acct,
                    st.proton_rt.now_unix(),
                );
                st.proton_rt.mark_renew_tried(why_fail);
            }
            return Err(err.into_domain());
        }
    }

    if by_user {
        st.proton_rt.clear_renew_error(String::new());
    }
    let move_res = move_proton_tunnels(st, &mut acct, Some(st.proton_rt.reason_seq())).await;
    st.publish("proton_refreshed").await;
    if let Err(err) = move_res
        && by_user
    {
        return Err(err);
    }
    let final_acct = st.data().proton.unwrap_or(acct);
    Ok(final_acct.to_public(st.proton_rt.now_unix()))
}

/// Импорт пользовательских `.conf` ProtonVPN (с переводом собственных туннелей на новый ключ).
/// Выполняется под `st.proton_lock`.
pub(crate) async fn import_proton(
    st: &St,
    req: ProtonImportRequest,
) -> Result<PublicProtonAccount, FreeVpnError> {
    let (priv_key, pub_key, servers) = parse_import_confs(&req)?;
    let now = st.proton_rt.now_unix();

    let data = st.data();
    let snapshot = st.snapshot(&data).await?;
    let old_keys: Vec<String> = data
        .proton_keys()
        .into_iter()
        .filter(|k| k != &pub_key)
        .collect();
    check_proton_key_moveable(snapshot.tunnels(), &data, &old_keys, &pub_key)?;

    let mut acct = ProtonAccount {
        source: ProtonSource::Custom,
        public_key: pub_key,
        cert_expires_unix: 0,
        cert_refresh_unix: 0,
        servers,
        servers_at_unix: now,
        old_keys,
        need_key: String::new(),
        secrets: ProtonSecrets {
            private_key: priv_key,
            uid: String::new(),
            access_token: String::new(),
            refresh_token: String::new(),
        },
    };
    let save = acct.clone();
    st.update(move |d| {
        d.proton = Some(save);
        Ok(())
    })
    .await?;
    st.proton_rt.clear_unsaved_tokens();
    st.proton_rt.clear_renew_error(String::new());

    let move_res = move_proton_tunnels(st, &mut acct, Some(st.proton_rt.reason_seq())).await;
    st.publish("proton_imported").await;
    move_res?;
    let final_acct = st.data().proton.unwrap_or(acct);
    Ok(final_acct.to_public(now))
}

/// Удаление учётной записи ProtonVPN (только если её ключ не занят ни одним туннелем).
/// Выполняется под `st.proton_lock`.
pub(crate) async fn delete_proton(st: &St) -> Result<(), FreeVpnError> {
    {
        let _op = st.op_lock.lock().await;
        let data = st.data();
        let snapshot = st.snapshot(&data).await?;
        check_proton_key_free_for_delete(snapshot.tunnels(), &data)?;
        st.update(|d| {
            d.proton = None;
            d.proton_tunnels.clear();
            Ok(())
        })
        .await?;
    }
    st.proton_rt.clear_all();
    st.publish("proton_deleted").await;
    Ok(())
}

/// Переводит собственные туннели ProtonVPN с `acct.old_keys` на `acct.public_key` через
/// `PUT /tunnels/{id}` без удаления туннелей. Выполняется под `st.proton_lock`.
pub(crate) async fn move_proton_tunnels(
    st: &St,
    acct: &mut ProtonAccount,
    reason_for_retry: Option<u64>,
) -> Result<(), FreeVpnError> {
    if acct.old_keys.is_empty() {
        st.proton_rt.clear_move_error();
        return Ok(());
    }
    let _op = st.op_lock.lock().await;
    let data = st.data();
    let snapshot = match st.snapshot(&data).await {
        Ok(s) => s,
        Err(e) => {
            st.proton_rt.set_move_error(reason_for_retry, e.to_string());
            return Err(e);
        }
    };
    let owners = proton_key_owners(snapshot.tunnels(), &data, &acct.old_keys);
    let foreign: Vec<String> = owners
        .iter()
        .filter(|t| !t.owned || t.protected)
        .map(|t| t.name.clone())
        .collect();
    if !foreign.is_empty() {
        let err = FreeVpnError::KeyInUse {
            message: format!(
                "новый ключ ProtonVPN сохранён, но чужие туннели остались на прежнем ключе: {}",
                foreign.join(", ")
            ),
            tunnels: foreign,
        };
        st.proton_rt
            .set_move_error(reason_for_retry, err.to_string());
        return Err(err);
    }

    let mut failed_msgs: Vec<String> = Vec::new();
    for tun in owners {
        if st.fetch.is_stopped() {
            let msg = "модуль останавливается — перевод туннеля на новый ключ ProtonVPN продолжится после запуска".to_owned();
            st.proton_rt.set_move_error(reason_for_retry, msg.clone());
            return Err(FreeVpnError::TunnelsUnavailable(msg));
        }

        // Туннель уже на новом ключе (например, `PUT` прошёл ранее, но привязка не записалась):
        // не правим его повторно, только сохраняем привязку (убирает цикл перезапусков и эхо).
        let (moved, srv_name) = if tun.local_public_key.trim() == acct.public_key.trim() {
            (true, tun.endpoint.clone())
        } else {
            let Some(raw) = snapshot.raw_tunnel(tun.mode, &tun.id) else {
                failed_msgs.push(format!("туннель {:?} не найден", tun.name));
                continue;
            };
            let (endpoint, peer_pub, srv_name) = select_server_for_move(acct, &tun);
            let tid = match runtime::tunnel_id(&tun.id) {
                Ok(id) => id,
                Err(e) => {
                    failed_msgs.push(format!("туннель {:?}: {e}", tun.name));
                    continue;
                }
            };
            let body = runtime::build_proton_edit_body(
                &raw,
                &endpoint,
                &peer_pub,
                Some(&acct.secrets.private_key),
            )?;
            let edit_res = st.core.edit_tunnel(&tid, &body).await;
            let ok = match edit_res {
                Ok(()) => true,
                Err(e) => {
                    let err_domain = match runtime::write_error(e) {
                        CoreWriteError::Definite(d) | CoreWriteError::Ambiguous(d) => d,
                    };
                    // При неопределённом сбое перечитываем ядро: ключ мог уже примениться.
                    let confirmed = st
                        .snapshot(&st.data())
                        .await
                        .ok()
                        .and_then(|s| s.get_tunnel(tun.mode, &tun.id).ok())
                        .is_some_and(|cur| cur.local_public_key.trim() == acct.public_key.trim());
                    if confirmed {
                        true
                    } else {
                        failed_msgs.push(format!(
                            "новый ключ зарегистрирован, но туннель {:?} остался на прежнем: {err_domain}",
                            tun.name
                        ));
                        false
                    }
                }
            };
            (ok, srv_name)
        };

        if moved {
            let mode = tun.mode;
            let id = tun.id.clone();
            let pub_k = acct.public_key.clone();
            if let Err(e) = st
                .update(move |d| {
                    d.bind_proton_tunnel(mode, id, pub_k);
                    Ok(())
                })
                .await
            {
                failed_msgs.push(format!("привязка туннеля {:?} не сохранена: {e}", tun.name));
            } else {
                log::info(format_args!(
                    "ProtonVPN: туннель {:?} переведён на новый ключ, сервер {srv_name}",
                    tun.name
                ));
            }
        }
    }

    if !failed_msgs.is_empty() {
        let msg = failed_msgs.join("; ");
        log::warn(format_args!("ProtonVPN: {msg}"));
        st.proton_rt.set_move_error(reason_for_retry, msg.clone());
        return Err(FreeVpnError::TunnelsUnavailable(msg));
    }

    let expected_pub = acct.public_key.clone();
    st.update(move |d| {
        if let Some(cur) = d.proton.as_mut()
            && cur.public_key == expected_pub
        {
            cur.old_keys.clear();
        }
        Ok(())
    })
    .await?;
    acct.old_keys.clear();
    st.proton_rt.clear_move_error();
    Ok(())
}

fn select_server_for_move(acct: &ProtonAccount, tun: &TunnelRef) -> (String, String, String) {
    if let Some(srv) = acct.find_server(&tun.endpoint) {
        return (
            srv.endpoint.clone(),
            srv.public_key.clone(),
            srv.name.clone(),
        );
    }
    if let Some(srv) = acct.servers.first() {
        return (
            srv.endpoint.clone(),
            srv.public_key.clone(),
            srv.name.clone(),
        );
    }
    (
        tun.endpoint.clone(),
        tun.peer_public_key.clone(),
        tun.endpoint.clone(),
    )
}

/// Создание собственного туннеля ProtonVPN (`POST /api/m/freevpn/apply`, `provider="proton"`,
/// `action="create"`). Ввод уже проверен в `api.rs`. Выполняется под `st.proton_lock`.
pub(crate) async fn proton_create(
    st: &St,
    req: ProtonApplyRequest,
) -> Result<ApplyResult, FreeVpnError> {
    let result = {
        let _op = st.op_lock.lock().await;
        let mut data = st.data();
        let mut snapshot = st.snapshot(&data).await?;
        crate::api::reconcile_pending_if_any(st, &mut data, &mut snapshot).await?;
        let now = st.proton_rt.now_unix();

        let acct = data
            .proton
            .as_ref()
            .ok_or_else(|| FreeVpnError::NoAccount("ProtonVPN не подключён".to_owned()))?;
        if acct.is_expired(now) {
            return Err(FreeVpnError::ProtonKeyExpired(
                "срок ключа ProtonVPN истёк — нажмите «Сменить ключ» и создайте туннель снова"
                    .to_owned(),
            ));
        }
        let srv = acct
            .find_server(&req.endpoint)
            .cloned()
            .ok_or_else(|| {
                FreeVpnError::InvalidInput(format!(
                    "сервера {} нет в списке ProtonVPN",
                    req.endpoint
                ))
            })?;
        let awg = warp::resolve_awg_for_conf(&data.config.awg, req.awg.as_ref(), req.protocol)?;

        // Ключ Proton на два туннеля не делится (как в Go 2.x).
        let owners = proton_key_owners(snapshot.tunnels(), &data, &data.proton_keys());
        if !owners.is_empty() {
            let names: Vec<String> = owners.into_iter().map(|t| t.name).collect();
            return Err(FreeVpnError::KeyInUse {
                message: format!(
                    "ключ ProtonVPN уже используется туннелями: {} — смените сервер в нём",
                    names.join(", ")
                ),
                tunnels: names,
            });
        }

        let name = if req.name.trim().is_empty() {
            "ProtonVPN".to_owned()
        } else {
            req.name.trim().to_owned()
        };
        let known_ids: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
        let body = runtime::build_tunnel_create_body(&TunnelCreateSpec {
            mode: req.mode,
            name: &name,
            private_key: &acct.secrets.private_key,
            address_v4: PROTON_TUNNEL_IPV4,
            peer_public_key: &srv.public_key,
            endpoint: &srv.endpoint,
            protocol: req.protocol,
            awg: &awg,
        })?;

        let (tunnel_id, final_name) = match st.core.create_tunnel(&body).await {
            Ok(id) => (id.to_string(), name),
            Err(e) => match runtime::write_error(e) {
                CoreWriteError::Definite(err) => return Err(err),
                CoreWriteError::Ambiguous(err) => {
                    let data_now = st.data();
                    match st.snapshot(&data_now).await {
                        Ok(fresh) => {
                            if let Some(found) = fresh.find_created_tunnel(&known_ids) {
                                (found.id, found.name)
                            } else {
                                return Err(err);
                            }
                        }
                        Err(_) => return Err(err),
                    }
                }
            },
        };

        let pub_k = acct.public_key.clone();
        let tid_save = tunnel_id.clone();
        let mode = req.mode;
        st.update(move |d| {
            d.mark_owned(tid_save.clone());
            d.bind_proton_tunnel(mode, tid_save, pub_k);
            Ok(())
        })
        .await?;

        ApplyResult {
            tunnel_id,
            name: final_name,
            endpoint: srv.endpoint,
            account_reused: false,
            warnings: Vec::new(),
        }
    };

    st.publish("apply_create").await;
    Ok(result)
}

/// Смена сервера собственного туннеля ProtonVPN (`POST /api/m/freevpn/apply`, `provider="proton"`,
/// `action="swap"`). Ввод уже проверен в `api.rs`. Выполняется под `st.proton_lock`.
pub(crate) async fn proton_swap(
    st: &St,
    req: ProtonApplyRequest,
) -> Result<ApplyResult, FreeVpnError> {
    let target_id = req.target_id.trim();
    let endpoint = req.endpoint.trim();

    let (result, mut acct_for_move) = {
        let _op = st.op_lock.lock().await;
        let mut data = st.data();
        let mut snapshot = st.snapshot(&data).await?;
        crate::api::reconcile_pending_if_any(st, &mut data, &mut snapshot).await?;
        let now = st.proton_rt.now_unix();

        let tun = snapshot.get_tunnel(req.mode, target_id)?;
        check_owned_proton_target(&tun, req.mode, target_id, &data)?;

        let acct = data
            .proton
            .clone()
            .ok_or_else(|| FreeVpnError::NoAccount("ProtonVPN не подключён".to_owned()))?;
        if acct.is_expired(now) {
            return Err(FreeVpnError::ProtonKeyExpired(
                "срок ключа ProtonVPN истёк — нажмите «Сменить ключ» и повторите смену сервера"
                    .to_owned(),
            ));
        }
        let srv = acct
            .find_server(endpoint)
            .cloned()
            .ok_or_else(|| {
                FreeVpnError::InvalidInput(format!(
                    "сервера {} нет в списке ProtonVPN",
                    req.endpoint
                ))
            })?;
        let raw_t = snapshot
            .raw_tunnel(req.mode, target_id)
            .ok_or_else(|| {
                FreeVpnError::TunnelsUnavailable(
                    "туннель не найден перед обновлением".to_owned(),
                )
            })?;
        let tid = runtime::tunnel_id(target_id)?;
        let body = runtime::build_proton_edit_body(
            &raw_t,
            &srv.endpoint,
            &srv.public_key,
            Some(&acct.secrets.private_key),
        )?;
        if let Err(e) = st.core.edit_tunnel(&tid, &body).await {
            return match runtime::write_error(e) {
                CoreWriteError::Definite(err) | CoreWriteError::Ambiguous(err) => Err(err),
            };
        }

        let mode = req.mode;
        let id_save = target_id.to_owned();
        let pub_k = acct.public_key.clone();
        st.update(move |d| {
            d.bind_proton_tunnel(mode, id_save, pub_k);
            Ok(())
        })
        .await?;

        (
            ApplyResult {
                tunnel_id: tun.id,
                name: tun.name,
                endpoint: srv.endpoint,
                account_reused: false,
                warnings: Vec::new(),
            },
            acct,
        )
    };

    if !acct_for_move.old_keys.is_empty()
        && let Err(err @ FreeVpnError::Storage(_)) =
            move_proton_tunnels(st, &mut acct_for_move, Some(st.proton_rt.reason_seq())).await
    {
        st.publish("apply_swap").await;
        return Err(err);
    }
    st.publish("apply_swap").await;
    Ok(result)
}

fn watched_proton_endpoints(tunnels: &[TunnelRef]) -> BTreeSet<String> {
    tunnels
        .iter()
        .filter(|t| t.is_proton && !t.endpoint.trim().is_empty())
        .map(|t| t.endpoint.trim().to_owned())
        .collect()
}

// ── Фильтрация причин повтора (как в 2.x: маршрут/WAN и туннели ProtonVPN) ──

/// Проверяет, относится ли имя интерфейса NDMS/ядра к WAN (а не к LAN, Wi-Fi AP, VPN или порту).
pub fn is_wan_ndms_iface(id: &str) -> bool {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("wifimaster") {
        return lower.contains("/wifistation");
    }
    const NON_WAN_PREFIXES: &[&str] = &[
        "bridge",
        "br",
        "lo",
        "wireguard",
        "opkgtun",
        "proxy",
        "awg",
        "nwg",
        "wg",
        "openvpn",
        "sstp",
        "ipsec",
        "zerotier",
        "tor",
        "t2s",
        "ra",
        "ap",
        "switch",
        "port",
    ];
    if NON_WAN_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return false;
    }
    // Физический порт коммутатора вида `GigabitEthernet0/0` (без `Vlan`) не является WAN.
    if let Some((_, suffix)) = lower.rsplit_once('/')
        && !suffix.is_empty()
        && suffix.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    true
}

/// Является ли событие `iface.changed` для `iface_id` причиной повторить продление/перевод:
/// - туннель ProtonVPN или его родительский интерфейс;
/// - интерфейс выбранного `config.warpApiRoute`, если маршрут задан;
/// - WAN-интерфейс, если маршрут не задан.
pub(crate) fn is_proton_retry_iface(
    iface_id: &str,
    data: &ModuleData,
    snapshot: &SnapshotDir,
) -> bool {
    let iface = iface_id.trim();
    if iface.is_empty() {
        return false;
    }
    let matches_link = |raw: &awgm_proto::tunnel::Tunnel| {
        raw.link
            .as_ref()
            .is_some_and(|l| l.ndms == iface || l.kernel == iface)
    };

    // 1. Туннели ProtonVPN и их родительский маршрут (`wan`).
    for (tun, raw) in snapshot.tunnels().iter().zip(snapshot.raw_tunnels().iter()) {
        if !tun.is_proton {
            continue;
        }
        if matches_link(raw) {
            return true;
        }
        match &raw.wan {
            WanRef::Iface(w) if w == iface => return true,
            WanRef::Tunnel(pid)
                if snapshot
                    .raw_tunnels()
                    .iter()
                    .any(|p| p.id == *pid && matches_link(p)) =>
            {
                return true;
            }
            _ => {}
        }
    }

    // 2. Явно выбранный маршрут `config.warpApiRoute`.
    if let Some(route) = &data.config.warp_api_route {
        if iface == route.ifname {
            return true;
        }
        return snapshot.raw_tunnels().iter().any(|raw| {
            raw.link
                .as_ref()
                .is_some_and(|l| l.kernel == route.ifname && l.ndms == iface)
        });
    }

    // 3. Маршрут не выбран — только WAN (не чужой VPN-туннель и не LAN/Wi-Fi AP).
    if snapshot.raw_tunnels().iter().any(matches_link) {
        return false;
    }
    if snapshot.raw_tunnels().iter().any(|raw| {
        raw.active_wan.as_deref() == Some(iface)
            || matches!(&raw.wan, WanRef::Iface(w) if w == iface)
    }) {
        return true;
    }
    is_wan_ndms_iface(iface)
}

/// Является ли `tunnel.changed` для `tunnel_id` причиной повторить продление/перевод:
/// туннель ProtonVPN, родитель туннеля ProtonVPN или туннель выбранного маршрута.
pub(crate) fn is_proton_retry_tunnel(
    tunnel_id: &str,
    data: &ModuleData,
    snapshot: &SnapshotDir,
) -> bool {
    let tid = tunnel_id.trim();
    if tid.is_empty() {
        return false;
    }
    if data.proton_tunnels.iter().any(|pt| pt.tunnel_id == tid) {
        return true;
    }
    for (tun, raw) in snapshot.tunnels().iter().zip(snapshot.raw_tunnels().iter()) {
        if tun.id == tid && tun.is_proton {
            return true;
        }
        if tun.is_proton
            && matches!(&raw.wan, WanRef::Tunnel(pid) if pid.to_string() == tid)
        {
            return true;
        }
    }
    if let Some(route) = &data.config.warp_api_route {
        return snapshot.raw_tunnels().iter().any(|raw| {
            raw.id.to_string() == tid
                && raw
                    .link
                    .as_ref()
                    .is_some_and(|l| l.kernel == route.ifname || l.ndms == route.ifname)
        });
    }
    false
}

// ── Фоновая задача продления и `timerfd` по `CLOCK_REALTIME` ───────────────

/// Ждёт абсолютного стенного времени `(tv_sec, tv_nsec)` по `CLOCK_REALTIME` через Linux
/// `timerfd` с `TFD_TIMER_ABSTIME`: срабатывает вовремя, даже если NTP перевёл часы после старта.
#[cfg(target_os = "linux")]
pub async fn wait_realtime_timespec(tv_sec: i64, tv_nsec: i64) -> std::io::Result<()> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use tokio::io::{unix::AsyncFd, Interest};

    let fd = unsafe {
        libc::timerfd_create(libc::CLOCK_REALTIME, libc::TFD_NONBLOCK | libc::TFD_CLOEXEC)
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: дескриптор только что создан `timerfd_create` и целиком принадлежит `OwnedFd`.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };

    // В Linux нулевой `it_value` снимает таймер; минимальное ненулевое время — 1 нс.
    // На 64-битных платформах `time_t` и `c_long` уже `i64`, на 32-битных (mips/mipsel) — `i32`/`i64`.
    #[allow(clippy::useless_conversion)]
    let sec_clamped = tv_sec.clamp(0, i64::from(libc::time_t::MAX));
    let nsec_clamped = tv_nsec.clamp(0, 999_999_999);
    let (sec, nsec) = if sec_clamped == 0 && nsec_clamped == 0 {
        (0, 1)
    } else {
        (sec_clamped, nsec_clamped)
    };
    #[allow(clippy::useless_conversion)]
    let spec = libc::itimerspec {
        it_interval: libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        },
        it_value: libc::timespec {
            tv_sec: sec.try_into().unwrap_or(libc::time_t::MAX),
            tv_nsec: nsec.try_into().unwrap_or(0),
        },
    };
    let rc = unsafe {
        libc::timerfd_settime(
            owned.as_raw_fd(),
            libc::TFD_TIMER_ABSTIME,
            &spec,
            std::ptr::null_mut(),
        )
    };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }

    // SAFETY: `owned` — открытый `OwnedFd` от `timerfd_create`, переданный `AsyncFd` во владение:
    // он не закрывается и не подменяется, пока жив `AsyncFd`, а `as_raw_fd` всегда возвращает его же.
    let async_fd = unsafe { AsyncFd::register_with_interest(owned, Interest::READABLE) }?;
    loop {
        let mut guard = async_fd.readable().await?;
        let mut expirations = 0u64;
        let n = unsafe {
            libc::read(
                async_fd.get_ref().as_raw_fd(),
                (&mut expirations as *mut u64).cast::<libc::c_void>(),
                std::mem::size_of::<u64>(),
            )
        };
        if n == std::mem::size_of::<u64>() as isize {
            return Ok(());
        }
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::WouldBlock
                || err.kind() == std::io::ErrorKind::Interrupted
            {
                guard.clear_ready();
                continue;
            }
            return Err(err);
        }
        guard.clear_ready();
    }
}

async fn wait_refresh_deadline(st: &St, deadline_unix: Option<i64>) {
    let Some(target) = deadline_unix else {
        std::future::pending::<()>().await;
        return;
    };
    if st.proton_rt.uses_custom_clock() {
        let now = st.proton_rt.now_unix();
        let secs = u64::try_from(target.saturating_sub(now)).unwrap_or(0);
        tokio::time::sleep(Duration::from_secs(secs)).await;
        return;
    }
    #[cfg(target_os = "linux")]
    {
        match wait_realtime_timespec(target, 0).await {
            Ok(()) => return,
            Err(e) => {
                log::warn(format_args!(
                    "ProtonVPN: timerfd CLOCK_REALTIME недоступен ({e}), откат на sleep"
                ));
            }
        }
    }
    let now = st.proton_rt.now_unix();
    let secs = u64::try_from(target.saturating_sub(now)).unwrap_or(0);
    tokio::time::sleep(Duration::from_secs(secs)).await;
}

/// Фоновая задача автопродления сертификата ProtonVPN и доведения перевода туннелей:
/// - работает строго после `POST /ready`, останавливается немедленно по `stop`;
/// - при `now < cert_refresh_unix` ждёт абсолютного стенного дедлайна (`timerfd` `CLOCK_REALTIME`);
/// - после неудачи ждёт только целевого события (маршрут/WAN, туннель ProtonVPN, `connected`,
///   смена маршрута или действие пользователя), не повторяя по таймеру.
pub(crate) async fn run_proton_worker(st: St, mut wake_rx: mpsc::UnboundedReceiver<()>) {
    loop {
        if st.fetch.is_stopped() {
            break;
        }
        st.proton_rt.mark_worker_busy(true);
        proton_maintain_once(&st).await;
        st.proton_rt.mark_worker_pass_done();
        if st.fetch.is_stopped() {
            break;
        }
        let next_deadline = next_refresh_deadline(&st);
        tokio::select! {
            biased;
            () = st.fetch.stopped() => break,
            msg = wake_rx.recv() => {
                if msg.is_none() {
                    break;
                }
                while wake_rx.try_recv().is_ok() {}
            }
            () = wait_refresh_deadline(&st, next_deadline) => {}
        }
    }
}

fn next_refresh_deadline(st: &St) -> Option<i64> {
    let data = st.data();
    let acct = data.proton.as_ref()?;
    if acct.source != ProtonSource::Free || !acct.has_session() || !acct.need_key.is_empty() {
        return None;
    }
    let now = st.proton_rt.now_unix();
    if acct.cert_refresh_unix > now {
        return Some(acct.cert_refresh_unix);
    }
    // Срок уже наступил: повтор по таймеру запрещён — ждём только события.
    None
}

fn route_key_from_config(data: &ModuleData) -> String {
    data.config
        .warp_api_route
        .as_ref()
        .map(|r| format!("{}:{}", r.ifname, r.dns.join(",")))
        .unwrap_or_default()
}

fn renew_why(reason: u64, route_key: &str, acct: &ProtonAccount, now: i64) -> String {
    format!(
        "{reason}|{route_key}|{}|{}|{}|{}|{}",
        acct.public_key,
        acct.cert_refresh_unix,
        acct.needs_cert_refresh(now),
        acct.needs_initial_servers(),
        acct.is_expired(now),
    )
}

async fn lock_proton_or_stop(st: &St) -> Option<tokio::sync::MutexGuard<'_, ()>> {
    tokio::select! {
        biased;
        () = st.fetch.stopped() => None,
        guard = st.proton_lock.lock() => Some(guard),
    }
}

async fn proton_maintain_once(st: &St) {
    // 1. Сначала доводим незавершённый перевод туннелей (`oldKeys`).
    let has_old_keys = st
        .data()
        .proton
        .as_ref()
        .is_some_and(|a| !a.old_keys.is_empty());
    if has_old_keys {
        let reason_pre = st.proton_rt.reason_seq();
        if !st.proton_rt.should_skip_move(reason_pre) {
            let Some(_guard) = lock_proton_or_stop(st).await else {
                return;
            };
            let reason = st.proton_rt.reason_seq();
            if !st.proton_rt.should_skip_move(reason)
                && let Some(mut acct) = st.data().proton
                && !acct.old_keys.is_empty()
            {
                if move_proton_tunnels(st, &mut acct, Some(reason)).await.is_ok() {
                    st.publish("proton_tunnels_moved").await;
                } else {
                    st.publish("proton_move_failed").await;
                }
            }
        }
    }

    // 2. Автопродление сертификата Free по дедлайну `certRefreshUnix` и целевым событиям.
    let data = st.data();
    let Some(acct) = data.proton.as_ref() else {
        return;
    };
    if acct.source != ProtonSource::Free || !acct.has_session() || !acct.need_key.is_empty() {
        return;
    }
    let now = st.proton_rt.now_unix();
    if !acct.needs_cert_refresh(now) && !acct.needs_initial_servers() {
        return;
    }
    let route_key_pre = route_key_from_config(&data);
    let why_pre = renew_why(st.proton_rt.reason_seq(), &route_key_pre, acct, now);
    if st.proton_rt.should_skip_renew(&why_pre) {
        return;
    }

    // Ждём замок (с выходом по остановке), не пропуская проход из-за занятости.
    let Some(_guard) = lock_proton_or_stop(st).await else {
        return;
    };

    // Перепроверяем после захвата замка: ручной запрос мог уже продлить сертификат или
    // зафиксировать попытку по той же причине.
    let fresh_data = st.data();
    let Some(fresh_acct) = fresh_data.proton.as_ref() else {
        return;
    };
    let now_after = st.proton_rt.now_unix();
    if fresh_acct.source != ProtonSource::Free
        || !fresh_acct.has_session()
        || !fresh_acct.need_key.is_empty()
        || (!fresh_acct.needs_cert_refresh(now_after) && !fresh_acct.needs_initial_servers())
    {
        return;
    }
    let route_key = route_key_from_config(&fresh_data);
    let reason = st.proton_rt.reason_seq();
    let why = renew_why(reason, &route_key, fresh_acct, now_after);
    if st.proton_rt.should_skip_renew(&why) {
        return;
    }

    match refresh_proton(st, None, false).await {
        Ok(pub_acct) => {
            let now_done = st.proton_rt.now_unix();
            let why_after = st
                .data()
                .proton
                .as_ref()
                .map(|a| renew_why(reason, &route_key, a, now_done))
                .unwrap_or(why);
            if pub_acct.expired {
                log::warn(format_args!("ProtonVPN: {PROTON_CLOCK_HINT}"));
                st.proton_rt
                    .set_renew_error(why_after, PROTON_CLOCK_HINT.to_owned());
                st.publish("proton_clock_skew").await;
            } else {
                // Запоминаем пост-состояние и при успехе: если сервер вернул `RefreshTime <= now`,
                // повторный вызов без новой причины не случится; когда наступит будущий дедлайн,
                // `needs_cert_refresh(now)` сменится с `false` на `true` и ключ причины изменится.
                st.proton_rt.clear_renew_error(why_after);
            }
        }
        Err(err) => {
            if st.fetch.is_stopped() {
                return;
            }
            let already_stopped_auto = st
                .data()
                .proton
                .as_ref()
                .is_some_and(|a| !a.need_key.is_empty());
            if already_stopped_auto {
                return;
            }
            let msg = format!("Продление ключа не удалось: {err}");
            log::warn(format_args!("ProtonVPN: {msg}"));
            st.proton_rt.set_renew_error(why, msg);
            st.publish("proton_renew_failed").await;
        }
    }
}
