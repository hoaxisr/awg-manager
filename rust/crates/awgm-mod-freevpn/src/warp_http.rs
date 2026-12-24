//! Единый асинхронный HTTP-путь Cloudflare WARP поверх [`crate::fetch::FetchClient`].
//!
//! Реализует контракт Go-клиента (`internal/warpscout/account.go` и `service.go`):
//! переход на запасной хост `api.cloudflareclient.com` при сетевых ошибках, TLS, 403, 429, 5xx,
//! запрет передачи токена на пользовательский relay, долговечные черновики `pendingRegister`
//! и `pendingKey` до подтверждения Cloudflare, двухфазную привязку лицензии `PUT` + `GET /account`,
//! сохранение нового аккаунта при неудаче переноса лицензии (B5) и срок запроса 15 с.

use std::collections::BTreeSet;
use std::future::Future;
use std::io::Read;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use awgm_store::StoreHandle;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::data::{ModuleData, PendingCreate, PendingKey, read_store, update_store};
use crate::error::FreeVpnError;
use crate::fetch::{FetchClient, FetchError, FetchRequest};
use crate::log;
use crate::warp::{
    self, API_BASE_ALT, API_BASE_PRIMARY, AccountMeta, ApplyRequest, CloudflareApiError,
    DEFAULT_TUNNEL_IPV4, LicenseWarning, Protocol, PublicWarpAccount, RegisterRequest, TargetMode,
    TokenOrigin, TunnelRef, WarpAccount, WarpCreatePlan,
};

const CF_CLIENT_VERSION: &str = "a-6.11-2223";
const CF_USER_AGENT: &str = "okhttp/3.12.1";
/// Срок HTTP-запроса к Cloudflare WARP API (как в 2.x).
pub const WARP_API_TIMEOUT_SEC: u64 = 15;
const WARP_API_MAX_BYTES: u64 = 64 << 10;

/// Входные параметры регистрации или перевыпуска основного слота WARP.
pub struct RegisterParams<'a> {
    pub tunnels: &'a [TunnelRef],
    pub req: &'a RegisterRequest,
    pub secret: [u8; 32],
    pub now_unix: i64,
    pub route: Option<(String, Vec<String>)>,
}

/// Входные параметры создания нового туннеля с выделенной регистрацией (`reuseAccount=false`).
pub struct CreateNewParams<'a> {
    pub used_ipv4: &'a [String],
    pub req: &'a ApplyRequest,
    pub secret: [u8; 32],
    pub now_unix: i64,
    pub route: Option<(String, Vec<String>)>,
}

struct ApiCall<'a> {
    method: &'a str,
    base: &'a str,
    path: &'a str,
    token: &'a str,
    body_json: Option<&'a str>,
    is_license_request: bool,
    route: Option<&'a (String, Vec<String>)>,
}

enum PersistTarget {
    PendingRegister { custom_ipv4: Option<String> },
    PendingTunnel,
}

#[derive(Clone, Copy)]
enum PendingSlot {
    Register,
    Create,
}

enum RegStepError {
    Api(CloudflareApiError),
    Storage(FreeVpnError),
}

fn is_official_base(base: &str) -> bool {
    let base = base.trim().trim_end_matches('/');
    base == API_BASE_PRIMARY.trim_end_matches('/') || base == API_BASE_ALT.trim_end_matches('/')
}

fn token_origin_for_base(base: &str) -> TokenOrigin {
    if is_official_base(base) {
        TokenOrigin::Official
    } else {
        TokenOrigin::CustomRelay(base.trim_end_matches('/').to_owned())
    }
}

fn cf_unknown_origin_error() -> CloudflareApiError {
    CloudflareApiError::Parse(
        "происхождение токена WARP не зафиксировано — перевыпустите аккаунт".to_owned(),
    )
}

fn bases_for_request_relay(relay_base: &str) -> Vec<String> {
    let relay = relay_base.trim();
    let primary = if relay.is_empty() {
        API_BASE_PRIMARY
    } else {
        relay
    };
    let mut bases = vec![primary.to_owned()];
    if let Some(alt) = warp::alt_api_base_for(primary, relay, API_BASE_ALT)
        && !bases.iter().any(|b| b == &alt)
    {
        bases.push(alt);
    }
    bases
}

fn bases_for_origin(origin: &TokenOrigin) -> Result<Vec<String>, CloudflareApiError> {
    match origin {
        TokenOrigin::Official => Ok(bases_for_request_relay("")),
        TokenOrigin::CustomRelay(base) => {
            let trimmed = base.trim().trim_end_matches('/');
            if trimmed.is_empty() {
                return Err(cf_unknown_origin_error());
            }
            Ok(vec![trimmed.to_owned()])
        }
        TokenOrigin::Unknown => Err(cf_unknown_origin_error()),
    }
}

async fn api_request_once(
    fetch: &FetchClient,
    call: ApiCall<'_>,
) -> Result<String, CloudflareApiError> {
    let url = format!(
        "{}/{}",
        call.base.trim_end_matches('/'),
        call.path.trim_start_matches('/')
    );
    let auth = if call.token.is_empty() {
        None
    } else {
        Some(format!("Bearer {}", call.token))
    };
    let mut headers: Vec<(&str, &str)> = vec![
        ("CF-Client-Version", CF_CLIENT_VERSION),
        ("User-Agent", CF_USER_AGENT),
        ("Accept", "application/json"),
    ];
    if call.body_json.is_some() {
        headers.push(("Content-Type", "application/json"));
    }
    if let Some(ref auth_val) = auth {
        headers.push(("Authorization", auth_val.as_str()));
    }
    let (status, _headers, body) = fetch
        .request(FetchRequest {
            method: call.method,
            url: &url,
            headers: &headers,
            body: call.body_json.unwrap_or(""),
            route: call.route,
            timeout_sec: Some(WARP_API_TIMEOUT_SEC),
            max_bytes: Some(WARP_API_MAX_BYTES),
        })
        .await
        .map_err(CloudflareApiError::from_fetch_error)?;
    if (200..300).contains(&status) {
        Ok(body)
    } else {
        Err(CloudflareApiError::from_response(
            status,
            body.as_bytes(),
            call.is_license_request,
        ))
    }
}

/// Единый цикл перебора хостов Cloudflare (`api.devices.cloudflare.com` → `api.cloudflareclient.com`).
async fn try_bases<'a, T, F, Fut>(bases: &'a [String], mut op: F) -> Result<T, CloudflareApiError>
where
    F: FnMut(usize, &'a str) -> Fut,
    Fut: Future<Output = Result<T, CloudflareApiError>>,
{
    let mut first_err = None;
    for (idx, base) in bases.iter().enumerate() {
        match op(idx, base.as_str()).await {
            Ok(val) => return Ok(val),
            Err(err) => {
                if !err.should_retry_fallback() {
                    return Err(err);
                }
                if idx + 1 >= bases.len() {
                    return Err(first_err.take().unwrap_or(err));
                }
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }
    Err(first_err.unwrap_or_else(|| CloudflareApiError::Transport {
        message: "нет доступного адреса Cloudflare API".to_owned(),
        retryable: false,
        ambiguous: false,
        cancelled: false,
    }))
}

async fn rollback_failed_registration(
    fetch: &FetchClient,
    base: &str,
    id: &str,
    token: &str,
    route: Option<&(String, Vec<String>)>,
) -> bool {
    let path = format!("/reg/{id}");
    match api_request_once(
        fetch,
        ApiCall {
            method: "DELETE",
            base,
            path: &path,
            token,
            body_json: None,
            is_license_request: false,
            route,
        },
    )
    .await
    {
        Ok(_) => true,
        Err(err) if err.is_not_found() => true,
        Err(err) => {
            log::warn(format_args!(
                "незавершённая регистрация WARP не снята удалённо: {}",
                err.short_reason()
            ));
            false
        }
    }
}

async fn persist_target_account(
    store: &StoreHandle<ModuleData>,
    target: &PersistTarget,
    state: &NewRegState,
    mut account: WarpAccount,
) -> Result<WarpAccount, FreeVpnError> {
    // Черновик прежнего хоста нужен дальше, только если его `DELETE` не подтверждён.
    let unretired: BTreeSet<String> = state
        .abandoned
        .lock()
        .map(|list| list.iter().map(|a| a.id.clone()).collect())
        .unwrap_or_default();
    match target {
        PersistTarget::PendingRegister { custom_ipv4 } => {
            if let Some(v4) = custom_ipv4 {
                account.address_v4 = v4.clone();
            }
            let saved = account.clone();
            update_store(store, move |d| {
                if let Some(prev) = d.pending_register.take()
                    && unretired.contains(&prev.id)
                {
                    d.push_pending_retire(prev);
                }
                d.pending_register = Some(saved);
                Ok(())
            })
            .await?;
            Ok(account)
        }
        PersistTarget::PendingTunnel => {
            let entry = PendingCreate {
                account: account.clone(),
                temp_created: true,
            };
            update_store(store, move |d| {
                if let Some(prev) = d.pending_create.take()
                    && unretired.contains(&prev.account.id)
                {
                    d.push_pending_retire(prev.account);
                }
                d.pending_create = Some(entry);
                Ok(())
            })
            .await?;
            Ok(account)
        }
    }
}

struct NewRegState {
    abandoned: Mutex<Vec<WarpAccount>>,
    wrote_disk: AtomicBool,
}

fn secret_for_attempt(base_secret: [u8; 32], idx: usize) -> [u8; 32] {
    if idx == 0 {
        return base_secret;
    }
    let mut hasher = Sha256::new();
    hasher.update(b"awgm-warp-attempt:");
    hasher.update(base_secret);
    hasher.update((idx as u64).to_be_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

async fn register_new_on_base(
    fetch: &FetchClient,
    store: &StoreHandle<ModuleData>,
    base: &str,
    (priv_key, pub_key): (&str, &str),
    input: &NewRegInput<'_>,
    state: &NewRegState,
) -> Result<WarpAccount, RegStepError> {
    let body = json!({"key": pub_key}).to_string();
    let reg_body = api_request_once(
        fetch,
        ApiCall {
            method: "POST",
            base,
            path: "/reg",
            token: "",
            body_json: Some(&body),
            is_license_request: false,
            route: input.route,
        },
    )
    .await
    .map_err(RegStepError::Api)?;
    let (id, token, warp_enabled) = warp::registration_status(reg_body.as_bytes())
        .map_err(|e| RegStepError::Api(CloudflareApiError::Parse(e.to_string())))?;
    let origin = token_origin_for_base(base);

    let mut patch_body = None;
    if !warp_enabled {
        // Сохраняем id/token в черновик на диске сразу после POST /reg, до PATCH warp_enabled.
        let prelim = warp::preliminary_registration_account(
            id.clone(),
            token.clone(),
            priv_key,
            pub_key,
            input.now_unix,
            origin.clone(),
        );
        let prelim = match persist_target_account(store, &input.target, state, prelim.clone()).await {
            Ok(saved) => {
                state.wrote_disk.store(true, Ordering::Relaxed);
                saved
            }
            Err(err) => {
                if !rollback_failed_registration(fetch, base, &id, &token, input.route).await
                    && let Ok(mut list) = state.abandoned.lock()
                {
                    list.push(prelim);
                }
                return Err(RegStepError::Storage(err));
            }
        };

        let path = format!("/reg/{id}");
        let patch = json!({"warp_enabled": true}).to_string();
        match api_request_once(
            fetch,
            ApiCall {
                method: "PATCH",
                base,
                path: &path,
                token: &token,
                body_json: Some(&patch),
                is_license_request: false,
                route: input.route,
            },
        )
        .await
        {
            Ok(resp) => {
                if !resp.trim().is_empty() {
                    patch_body = Some(resp);
                }
            }
            Err(err) => {
                if !rollback_failed_registration(fetch, base, &id, &token, input.route).await
                    && let Ok(mut list) = state.abandoned.lock()
                {
                    list.push(prelim);
                }
                return Err(RegStepError::Api(err));
            }
        }
    }

    match warp::parse_registration_response_with_patch(
        reg_body.as_bytes(),
        patch_body.as_deref().map(str::as_bytes),
        priv_key,
        pub_key,
        input.now_unix,
    ) {
        Ok((mut account, _)) => {
            account.token_origin = origin;
            match persist_target_account(store, &input.target, state, account.clone()).await {
                Ok(saved) => {
                    state.wrote_disk.store(true, Ordering::Relaxed);
                    Ok(saved)
                }
                Err(err) => {
                    if !rollback_failed_registration(fetch, base, &id, &token, input.route).await
                        && let Ok(mut list) = state.abandoned.lock()
                    {
                        list.push(account);
                    }
                    Err(RegStepError::Storage(err))
                }
            }
        }
        Err(err) => {
            let failed_acct = warp::preliminary_registration_account(
                id.clone(),
                token.clone(),
                priv_key,
                pub_key,
                input.now_unix,
                origin,
            );
            if !rollback_failed_registration(fetch, base, &id, &token, input.route).await
                && let Ok(mut list) = state.abandoned.lock()
            {
                list.push(failed_acct);
            }
            Err(RegStepError::Api(CloudflareApiError::Parse(err.to_string())))
        }
    }
}

struct NewRegInput<'a> {
    bases: &'a [String],
    secret: [u8; 32],
    now_unix: i64,
    route: Option<&'a (String, Vec<String>)>,
    target: PersistTarget,
}

async fn register_new_persisted(
    fetch: &FetchClient,
    store: &StoreHandle<ModuleData>,
    input: NewRegInput<'_>,
) -> Result<WarpAccount, (FreeVpnError, Vec<WarpAccount>, bool)> {
    let state = NewRegState {
        abandoned: Mutex::new(Vec::new()),
        wrote_disk: AtomicBool::new(false),
    };
    let storage_err = Mutex::new(None);
    let input_ref = &input;
    let state_ref = &state;
    let storage_err_ref = &storage_err;
    let res = try_bases(input.bases, |idx, base| async move {
        // Каждый хост получает собственную ключевую пару, чтобы брошенная и новая
        // регистрации никогда не делили один публичный ключ.
        let attempt_secret = secret_for_attempt(input_ref.secret, idx);
        let (priv_b64, pub_b64) = warp::keypair_from_secret_bytes(attempt_secret);
        match register_new_on_base(
            fetch,
            store,
            base,
            (&priv_b64, &pub_b64),
            input_ref,
            state_ref,
        )
        .await
        {
            Ok(account) => Ok(account),
            Err(RegStepError::Api(err)) => Err(err),
            Err(RegStepError::Storage(err)) => {
                if let Ok(mut slot) = storage_err_ref.lock() {
                    *slot = Some(err);
                }
                Err(CloudflareApiError::Parse("storage".to_owned()))
            }
        }
    })
    .await;

    let abandoned_list = state
        .abandoned
        .into_inner()
        .unwrap_or_else(|e| e.into_inner());
    let wrote = state.wrote_disk.load(Ordering::Relaxed);
    match res {
        // Неснятые черновики прежних хостов уже в `pendingRetire` — их перенёс туда
        // `persist_target_account`.
        Ok(account) => Ok(account),
        Err(api_err) => {
            if let Ok(mut slot) = storage_err.lock()
                && let Some(err) = slot.take()
            {
                return Err((err, abandoned_list, wrote));
            }
            Err((api_err.to_domain_error(), abandoned_list, wrote))
        }
    }
}

fn parse_account_meta_response(body: &str) -> Result<AccountMeta, CloudflareApiError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(CloudflareApiError::Parse(
            "Cloudflare API: пустой ответ подтверждения GET /account".to_owned(),
        ));
    }
    let val: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| {
        CloudflareApiError::Parse(format!(
            "Cloudflare API: разбор ответа: строка {}, колонка {}",
            e.line(),
            e.column()
        ))
    })?;
    if !val.is_object() {
        return Err(CloudflareApiError::Parse(
            "Cloudflare API: ответ GET /account должен быть JSON-объектом".to_owned(),
        ));
    }
    let meta: AccountMeta = serde_json::from_value(val).map_err(|e| {
        CloudflareApiError::Parse(format!(
            "Cloudflare API: разбор ответа: строка {}, колонка {}",
            e.line(),
            e.column()
        ))
    })?;
    if !meta.is_confirmed() {
        return Err(CloudflareApiError::Parse(
            "Cloudflare API: ответ GET /account не содержит подтверждения тарифа".to_owned(),
        ));
    }
    Ok(meta)
}

async fn put_license_on_base(
    fetch: &FetchClient,
    base: &str,
    account: &WarpAccount,
    license: &str,
    route: Option<&(String, Vec<String>)>,
) -> Result<(), CloudflareApiError> {
    let license = license.trim();
    if license.is_empty() {
        return Err(CloudflareApiError::from_response(400, b"empty license", true));
    }
    let path = format!("/reg/{}/account", account.id);
    let body = json!({"license": license}).to_string();
    let _ = api_request_once(
        fetch,
        ApiCall {
            method: "PUT",
            base,
            path: &path,
            token: &account.token,
            body_json: Some(&body),
            is_license_request: true,
            route,
        },
    )
    .await?;
    Ok(())
}

async fn get_account_meta_on_base(
    fetch: &FetchClient,
    base: &str,
    account: &WarpAccount,
    route: Option<&(String, Vec<String>)>,
) -> Result<AccountMeta, CloudflareApiError> {
    let path = format!("/reg/{}/account", account.id);
    let body = api_request_once(
        fetch,
        ApiCall {
            method: "GET",
            base,
            path: &path,
            token: &account.token,
            body_json: None,
            is_license_request: false,
            route,
        },
    )
    .await?;
    parse_account_meta_response(&body)
}

async fn verify_license_meta(
    fetch: &FetchClient,
    bases: &[String],
    put_idx: usize,
    account: &WarpAccount,
    route: Option<&(String, Vec<String>)>,
) -> Option<AccountMeta> {
    let first = get_account_meta_on_base(fetch, &bases[put_idx], account, route).await;
    match first {
        Ok(meta) => Some(meta),
        Err(err) if err.should_retry_fallback() => {
            let others: Vec<String> = bases
                .iter()
                .enumerate()
                .filter(|(idx, _)| *idx != put_idx)
                .map(|(_, b)| b.clone())
                .collect();
            if others.is_empty() {
                return None;
            }
            try_bases(&others, |_idx, base| async move {
                get_account_meta_on_base(fetch, base, account, route).await
            })
            .await
            .ok()
        }
        Err(_) => None,
    }
}

async fn put_license_with_fallback(
    fetch: &FetchClient,
    account: &WarpAccount,
    license: &str,
    origin: &TokenOrigin,
    route: Option<&(String, Vec<String>)>,
) -> Result<(Vec<String>, usize), CloudflareApiError> {
    let bases = bases_for_origin(origin)?;
    let put_idx = try_bases(&bases, |idx, base| async move {
        put_license_on_base(fetch, base, account, license, route).await?;
        Ok(idx)
    })
    .await?;
    Ok((bases, put_idx))
}

/// Снимает регистрацию лучшим усилием только для аккаунта с токеном и известным `TokenOrigin`.
pub async fn retire_account(
    fetch: &FetchClient,
    account: &WarpAccount,
    route: Option<(String, Vec<String>)>,
) -> Result<(), CloudflareApiError> {
    if !account.can_retire_remotely() {
        return Ok(());
    }
    let bases = bases_for_origin(&account.token_origin)?;
    let path = format!("/reg/{}", account.id);
    let _ = try_bases(&bases, |_idx, base| {
        let route_ref = route.as_ref();
        let path_ref = path.as_str();
        async move {
            api_request_once(
                fetch,
                ApiCall {
                    method: "DELETE",
                    base,
                    path: path_ref,
                    token: &account.token,
                    body_json: None,
                    is_license_request: false,
                    route: route_ref,
                },
            )
            .await
        }
    })
    .await?;
    Ok(())
}

/// Снимает регистрацию у Cloudflare и возвращает `true`, если регистрация подтверждённо
/// отсутствует на сервере (HTTP 2xx или 404) либо не требует удалённого снятия.
pub async fn retire_account_confirmed(
    fetch: &FetchClient,
    account: &WarpAccount,
    route: Option<(String, Vec<String>)>,
    context: &str,
) -> bool {
    match retire_account(fetch, account, route).await {
        Ok(()) => true,
        Err(err) if err.is_not_found() => true,
        Err(err) => {
            log::warn(format_args!("{context}: {}", err.short_reason()));
            false
        }
    }
}

/// Пытается снять незавершённые регистрации и очищает черновик с диска только после
/// подтверждённого `DELETE` (2xx / 404). При неудачном `DELETE` сохраняет токены на диске.
async fn cleanup_failed_new_registration(
    fetch: &FetchClient,
    store: &StoreHandle<ModuleData>,
    slot: PendingSlot,
    abandoned: Vec<WarpAccount>,
    wrote_disk: bool,
    route: Option<(String, Vec<String>)>,
) {
    let mut retired_ok = Vec::new();
    let mut still_unretired = Vec::new();
    for acct in abandoned {
        if retire_account_confirmed(
            fetch,
            &acct,
            route.clone(),
            "незавершённая регистрация WARP не снята удалённо",
        )
        .await
        {
            retired_ok.push(acct);
        } else {
            still_unretired.push(acct);
        }
    }

    if still_unretired.is_empty() {
        if !wrote_disk && retired_ok.is_empty() {
            return;
        }
        if let Err(ce) = update_store(store, move |d| {
            for acct in &retired_ok {
                d.remove_pending_retire(acct);
            }
            if wrote_disk {
                match slot {
                    PendingSlot::Register => d.pending_register = None,
                    PendingSlot::Create => d.pending_create = None,
                }
            }
            Ok(())
        })
        .await
        {
            log::warn(format_args!(
                "не удалось очистить черновик регистрации WARP: {ce}"
            ));
        }
        return;
    }

    if let Err(ce) = update_store(store, move |d| {
        for acct in &retired_ok {
            d.remove_pending_retire(acct);
        }
        let current_id = match slot {
            PendingSlot::Register => d.pending_register.as_ref().map(|a| a.id.clone()),
            PendingSlot::Create => d.pending_create.as_ref().map(|p| p.account.id.clone()),
        };
        let mut rest = Vec::new();
        let mut kept_in_slot = false;
        for acct in still_unretired {
            if !kept_in_slot && current_id.as_deref() == Some(acct.id.as_str()) {
                d.remove_pending_retire(&acct);
                kept_in_slot = true;
                continue;
            }
            rest.push(acct);
        }
        if !kept_in_slot
            && let Some(last) = rest.pop()
        {
            d.remove_pending_retire(&last);
            match slot {
                PendingSlot::Register => d.pending_register = Some(last),
                PendingSlot::Create => {
                    d.pending_create = Some(PendingCreate {
                        account: last,
                        temp_created: true,
                    });
                }
            }
        }
        for extra in rest {
            d.push_pending_retire(extra);
        }
        Ok(())
    })
    .await
    {
        log::warn(format_args!(
            "не удалось сохранить неснятые регистрации WARP на диск: {ce}"
        ));
    }
}

async fn promote_primary_account(
    store: &StoreHandle<ModuleData>,
    next: WarpAccount,
    retire_old: Option<WarpAccount>,
    alive_tunnels: Option<BTreeSet<String>>,
) -> Result<(), FreeVpnError> {
    update_store(store, move |d| {
        // Сверяем устаревшие туннели до замены основного слота, чтобы сохранённая по B5
        // прежняя регистрация не попала в `pending_retire` из устаревшей записи `tunnel_accounts`.
        if let Some(alive) = alive_tunnels {
            d.reconcile_owned(&alive);
        }
        d.account = Some(next);
        d.pending_register = None;
        d.pending_key = None;
        if let Some(prev) = retire_old {
            d.push_pending_retire(prev);
        }
        Ok(())
    })
    .await
}

/// Регистрация или перевыпуск основного слота WARP (единый асинхронный рабочий путь).
///
/// - При ротации новая ключевая пара пишется в отдельное поле `pendingKey` **до `PATCH`**,
///   основной слот `account` меняется только после HTTP 2xx; при определённом отказе `pendingKey`
///   очищается, при неопределённом сбое или остановке остаётся на диске и используется повторно.
/// - Новая регистрация (`POST /reg`) пишется в отдельный черновик `pendingRegister` и не затирает
///   рабочий аккаунт до подтверждения; при неудачном `DELETE` токен сохраняется на диске.
/// - По B5 при неудачном переносе платной лицензии новый аккаунт сохраняется,
///   а прежняя регистрация у Cloudflare не снимается.
pub async fn register_account(
    fetch: &FetchClient,
    store: &StoreHandle<ModuleData>,
    params: RegisterParams<'_>,
) -> Result<PublicWarpAccount, FreeVpnError> {
    let relay_base = warp::normalize_relay_base_url(&params.req.relay_url)?;
    let data = read_store(store);
    let old = data.account.clone();
    if let Some(existing) = &old
        && !params.req.force
    {
        return Ok(existing.to_public());
    }
    if let Some(existing) = &old {
        warp::check_key_free(
            params.tunnels,
            &data.tunnel_accounts,
            &existing.public_key,
            "ключ текущего аккаунта",
            "перевыпуск разорвёт их соединение; сначала удалите туннели или импортируйте отдельный аккаунт",
        )?;
    }

    let use_custom_relay = !relay_base.is_empty();
    let custom_ipv4 = old
        .as_ref()
        .map(|e| e.address_v4.trim())
        .filter(|v| !v.is_empty() && *v != DEFAULT_TUNNEL_IPV4)
        .map(str::to_owned);
    let bases = bases_for_request_relay(&relay_base);
    let can_rotate = !use_custom_relay
        && old.as_ref().is_some_and(|e| {
            e.token_origin.is_official()
                && e.has_token
                && !e.id.is_empty()
                && !e.token.is_empty()
        });

    let mut old_not_found = false;
    let mut start_base_idx = 0usize;

    if can_rotate
        && let Some(existing) = &old
    {
        // Если прошлый PATCH завершился с неопределённым исходом, повторно отправляем тот же ключ.
        let reused_pending = data.pending_key.as_ref().filter(|pk| {
            pk.account_id == existing.id
                && !pk.private_key.trim().is_empty()
                && !pk.public_key.trim().is_empty()
                && warp::public_key_of(&pk.private_key)
                    .is_ok_and(|derived| derived == pk.public_key)
        });
        let (rot_priv, rot_pub) = if let Some(pk) = reused_pending {
            (pk.private_key.clone(), pk.public_key.clone())
        } else {
            let (priv_b64, pub_b64) = warp::keypair_from_secret_bytes(params.secret);
            let pending = PendingKey {
                account_id: existing.id.clone(),
                private_key: priv_b64.clone(),
                public_key: pub_b64.clone(),
            };
            // Пишем новый ключ в pendingKey до PATCH, не трогая рабочий слот account.
            update_store(store, move |d| {
                d.pending_key = Some(pending);
                Ok(())
            })
            .await?;
            (priv_b64, pub_b64)
        };

        // Определённый отказ убирает pendingKey и на повторе: оставь его — и отвергнутый ключ
        // уходил бы в каждый следующий перевыпуск. Потерять его безопасно: токен на месте, а
        // удачный PATCH с любым ключом снова приводит обе стороны к одному.
        let any_ambiguous = AtomicBool::new(false);
        let last_idx = AtomicUsize::new(0);
        let path = format!("/reg/{}", existing.id);
        let body = json!({"key": rot_pub}).to_string();
        let route_ref = params.route.as_ref();
        let now_unix = params.now_unix;

        let patch_res = try_bases(&bases, |idx, base| {
            last_idx.store(idx, Ordering::Relaxed);
            let path_ref = path.as_str();
            let body_ref = body.as_str();
            let any_amb = &any_ambiguous;
            let priv_ref = rot_priv.as_str();
            let pub_ref = rot_pub.as_str();
            async move {
                let resp = match api_request_once(
                    fetch,
                    ApiCall {
                        method: "PATCH",
                        base,
                        path: path_ref,
                        token: &existing.token,
                        body_json: Some(body_ref),
                        is_license_request: false,
                        route: route_ref,
                    },
                )
                .await
                {
                    Ok(resp) => resp,
                    Err(err) => {
                        if err.is_ambiguous_mutation() {
                            any_amb.store(true, Ordering::Relaxed);
                        }
                        return Err(err);
                    }
                };
                match warp::parse_rotation_account_response(
                    resp.as_bytes(),
                    existing,
                    priv_ref,
                    pub_ref,
                    now_unix,
                ) {
                    Ok(acct) => Ok(acct),
                    Err(e) => {
                        // HTTP 2xx уже подтвердил смену ключа на сервере — оставляем pendingKey.
                        any_amb.store(true, Ordering::Relaxed);
                        Err(CloudflareApiError::Parse(e.to_string()))
                    }
                }
            }
        })
        .await;

        match patch_res {
            Ok(mut rotated) => {
                if let Some(v4) = &custom_ipv4 {
                    rotated.address_v4 = v4.clone();
                }
                let public = rotated.to_public();
                update_store(store, move |d| {
                    d.account = Some(rotated);
                    d.pending_key = None;
                    Ok(())
                })
                .await?;
                return Ok(public);
            }
            Err(err) if err.is_not_found() => {
                // Регистрация удалена у Cloudflare — снимаем pendingKey и создаём новую регистрацию.
                if let Err(ce) = update_store(store, |d| {
                    d.pending_key = None;
                    Ok(())
                })
                .await
                {
                    log::warn(format_args!(
                        "не удалось очистить pendingKey после 404 PATCH: {ce}"
                    ));
                }
                old_not_found = true;
                start_base_idx = last_idx.load(Ordering::Relaxed);
            }
            Err(err) => {
                if !any_ambiguous.load(Ordering::Relaxed) {
                    // Определённый отказ (400/401/403/422/429/TLS/Unavailable): этим запросом ключ
                    // не принят — убираем pendingKey, рабочий слот не тронут.
                    if let Err(ce) = update_store(store, |d| {
                        d.pending_key = None;
                        Ok(())
                    })
                    .await
                    {
                        log::warn(format_args!(
                            "не удалось очистить pendingKey после отказа PATCH: {ce}"
                        ));
                    }
                } else {
                    log::warn(
                        "подтверждение смены ключа WARP не получено; рабочий аккаунт сохранён, новый ключ оставлен в pendingKey",
                    );
                }
                return Err(err.to_domain_error());
            }
        }
    }

    let reg_bases = &bases[start_base_idx..];
    let mut fresh = match register_new_persisted(
        fetch,
        store,
        NewRegInput {
            bases: reg_bases,
            secret: params.secret,
            now_unix: params.now_unix,
            route: params.route.as_ref(),
            target: PersistTarget::PendingRegister { custom_ipv4 },
        },
    )
    .await
    {
        Ok(res) => res,
        Err((err, abandoned, wrote_disk)) => {
            cleanup_failed_new_registration(
                fetch,
                store,
                PendingSlot::Register,
                abandoned,
                wrote_disk,
                params.route.clone(),
            )
            .await;
            return Err(err);
        }
    };

    let alive_tunnels = (old.is_some() && params.req.force)
        .then(|| params.tunnels.iter().map(|t| t.id.clone()).collect());
    let retire_candidate = old
        .as_ref()
        .filter(|existing| {
            existing.can_retire_remotely() && existing.id != fresh.id && !old_not_found
        })
        .cloned();
    let needs_license_carry = old.as_ref().is_some_and(|existing| {
        existing.id != fresh.id
            && (existing.warp_plus
                || existing.license_unverified
                || warp::should_carry_license(Some(existing)))
    });

    // B5: при неудачном переносе лицензии новый аккаунт сохраняется в слоте,
    // а прежняя регистрация у Cloudflare не снимается.
    let mut keep_old = false;
    if needs_license_carry
        && let Some(existing) = &old
    {
        if use_custom_relay {
            log::warn(
                "лицензия WARP+ не перенесена: записи, созданной через relay, её ключ не передаётся",
            );
            keep_old = true;
        } else if existing.license.trim().is_empty() {
            log::warn("лицензия WARP+ не перенесена: её ключ неизвестен");
            keep_old = true;
        } else {
            let origin = fresh.token_origin.clone();
            match put_license_with_fallback(
                fetch,
                &fresh,
                &existing.license,
                &origin,
                params.route.as_ref(),
            )
            .await
            {
                Ok((lic_bases, put_idx)) => {
                    // PUT уже принят Cloudflare: фиксируем новый аккаунт с ключом лицензии
                    // в основном слоте до подтверждения GET.
                    warp::apply_license_meta(&mut fresh, &existing.license, None);
                    promote_primary_account(store, fresh.clone(), retire_candidate, alive_tunnels)
                        .await?;

                    let get_meta = verify_license_meta(
                        fetch,
                        &lic_bases,
                        put_idx,
                        &fresh,
                        params.route.as_ref(),
                    )
                    .await;
                    if get_meta.is_some() {
                        warp::apply_license_meta(&mut fresh, &existing.license, get_meta.as_ref());
                        let verified = fresh.clone();
                        update_store(store, move |d| {
                            d.account = Some(verified);
                            Ok(())
                        })
                        .await?;
                    }
                    return Ok(fresh.to_public());
                }
                Err(err) if err.is_cancelled() => {
                    // Остановка модуля во время переноса лицензии: сохраняем прежний рабочий
                    // аккаунт и его лицензию, черновик pendingRegister снимется после перезапуска.
                    return Err(err.to_domain_error());
                }
                Err(err) => {
                    log::warn(format_args!(
                        "лицензия WARP+ к новой регистрации не применена: {}",
                        err.short_reason()
                    ));
                    keep_old = true;
                }
            }
        }
    }

    let retired_account = if keep_old {
        if retire_candidate.is_some() {
            log::warn("прежняя регистрация с лицензией у Cloudflare не снята");
        }
        None
    } else {
        retire_candidate
    };
    let public = fresh.to_public();
    promote_primary_account(store, fresh, retired_account, alive_tunnels).await?;
    Ok(public)
}

/// Двухфазная привязка лицензии WARP+ (пустой ключ — ошибка 400, как в 2.x).
/// После успешного `PUT /account` ключ сразу записывается на диск (с `licenseUnverified=true`),
/// затем подтверждается через `GET /account`.
pub async fn set_license(
    fetch: &FetchClient,
    store: &StoreHandle<ModuleData>,
    raw_license: &str,
    route: Option<(String, Vec<String>)>,
) -> Result<PublicWarpAccount, FreeVpnError> {
    let license = raw_license.trim();
    if license.is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "укажите ключ лицензии".to_owned(),
        ));
    }
    if warp::has_control_bytes(license) {
        return Err(FreeVpnError::InvalidInput(
            "некорректный ключ лицензии".to_owned(),
        ));
    }
    let data = read_store(store);
    let mut acct = data
        .account
        .clone()
        .ok_or_else(|| FreeVpnError::NoAccount("учётная запись WARP не зарегистрирована".to_owned()))?;
    if !acct.has_token || acct.id.is_empty() || acct.token.is_empty() {
        return Err(FreeVpnError::TokenRequired(
            "импортированный аккаунт без токена не поддерживает управление лицензией".to_owned(),
        ));
    }
    if !acct.token_origin.allows_remote_call() {
        return Err(FreeVpnError::Conflict(
            "происхождение токена WARP не зафиксировано — перевыпустите аккаунт".to_owned(),
        ));
    }

    let route_ref = route.as_ref();
    let (bases, put_idx) =
        put_license_with_fallback(fetch, &acct, license, &acct.token_origin, route_ref)
            .await
            .map_err(|e| e.to_domain_error())?;

    // PUT уже принят Cloudflare: фиксируем ключ на диске сразу, до подтверждения GET.
    warp::apply_license_meta(&mut acct, license, None);
    let unverified = acct.clone();
    update_store(store, move |d| {
        d.account = Some(unverified);
        Ok(())
    })
    .await?;

    let get_meta = verify_license_meta(fetch, &bases, put_idx, &acct, route_ref).await;
    if get_meta.is_some() {
        warp::apply_license_meta(&mut acct, license, get_meta.as_ref());
        let verified = acct.clone();
        update_store(store, move |d| {
            d.account = Some(verified);
            Ok(())
        })
        .await?;
    }
    Ok(acct.to_public())
}

/// Подготавливает создание нового WARP-туннеля с отдельной регистрацией (`reuseAccount=false`).
/// Регистрация записывается в `pending_create` на диск сразу после ответа Cloudflare `POST /reg`.
pub async fn prepare_create_new_account(
    fetch: &FetchClient,
    store: &StoreHandle<ModuleData>,
    params: CreateNewParams<'_>,
) -> Result<WarpCreatePlan, FreeVpnError> {
    let req = params.req;
    warp::valid_endpoint(&req.endpoint)?;
    if req.action != "create" {
        return Err(FreeVpnError::InvalidInput(
            "ожидается action=\"create\"".to_owned(),
        ));
    }
    let data = read_store(store);
    let primary = data
        .account
        .clone()
        .ok_or_else(|| FreeVpnError::NoAccount("учётная запись WARP не зарегистрирована".to_owned()))?;
    let protocol = Protocol::parse(&req.protocol)?;
    if req.mode == TargetMode::Native && protocol == Protocol::Wg {
        return Err(FreeVpnError::IncompatibleProtocol(
            "тип Native WG требует протокол AmneziaWG".to_owned(),
        ));
    }
    let awg = warp::resolve_awg_for_conf(&data.config.awg, req.awg.as_ref(), protocol)?;
    let address_v4 =
        warp::resolve_create_address_v4(&req.address_v4, &primary.address_v4, params.used_ipv4)?;
    let name = warp::resolve_create_name(&req.name, &req.colo, data.config.auto_rename);

    let bases = bases_for_request_relay("");
    let mut fresh = match register_new_persisted(
        fetch,
        store,
        NewRegInput {
            bases: &bases,
            secret: params.secret,
            now_unix: params.now_unix,
            route: params.route.as_ref(),
            target: PersistTarget::PendingTunnel,
        },
    )
    .await
    {
        Ok(res) => res,
        Err((err, abandoned, wrote_disk)) => {
            cleanup_failed_new_registration(
                fetch,
                store,
                PendingSlot::Create,
                abandoned,
                wrote_disk,
                params.route.clone(),
            )
            .await;
            return Err(err);
        }
    };

    let mut warnings = Vec::new();
    if warp::should_carry_license(Some(&primary)) {
        let fresh_origin = fresh.token_origin.clone();
        match put_license_with_fallback(
            fetch,
            &fresh,
            &primary.license,
            &fresh_origin,
            params.route.as_ref(),
        )
        .await
        {
            Err(err) => warnings.push(err.license_warning()),
            Ok((lic_bases, put_idx)) => {
                // PUT уже принят Cloudflare: фиксируем ключ в pendingCreate до подтверждения GET.
                warp::apply_license_meta(&mut fresh, &primary.license, None);
                let unverified = PendingCreate {
                    account: fresh.clone(),
                    temp_created: true,
                };
                if let Err(ue) = update_store(store, move |d| {
                    d.pending_create = Some(unverified);
                    Ok(())
                })
                .await
                {
                    log::warn(format_args!(
                        "не удалось обновить лицензию в pendingCreate: {ue}"
                    ));
                }

                let get_meta = verify_license_meta(
                    fetch,
                    &lic_bases,
                    put_idx,
                    &fresh,
                    params.route.as_ref(),
                )
                .await;
                if fetch.is_stopped() {
                    return Err(CloudflareApiError::from_fetch_error(FetchError::Cancelled)
                        .to_domain_error());
                }
                if get_meta.is_some() {
                    warp::apply_license_meta(&mut fresh, &primary.license, get_meta.as_ref());
                    let verified = PendingCreate {
                        account: fresh.clone(),
                        temp_created: true,
                    };
                    if let Err(ue) = update_store(store, move |d| {
                        d.pending_create = Some(verified);
                        Ok(())
                    })
                    .await
                    {
                        log::warn(format_args!(
                            "не удалось обновить лицензию в pendingCreate: {ue}"
                        ));
                    }
                }
                if fresh.license_unverified {
                    warnings.push(LicenseWarning::Unverified);
                } else if !fresh.warp_plus {
                    warnings.push(LicenseWarning::FreeTier);
                }
            }
        }
    } else if primary.warp_plus || primary.license_unverified {
        warnings.push(LicenseWarning::NoKey);
    }

    if fetch.is_stopped() {
        return Err(CloudflareApiError::from_fetch_error(FetchError::Cancelled).to_domain_error());
    }

    let clean_fresh = match warp::validate_account_for_conf(&fresh) {
        Ok(clean) => clean,
        Err(err) => {
            let retired = if fresh.can_retire_remotely() {
                retire_account_confirmed(
                    fetch,
                    &fresh,
                    params.route.clone(),
                    "временная регистрация WARP не снята удалённо",
                )
                .await
            } else {
                true
            };
            if retired
                && let Err(ce) = update_store(store, |d| {
                    d.pending_create = None;
                    Ok(())
                })
                .await
            {
                log::warn(format_args!("не удалось очистить pendingCreate: {ce}"));
            }
            return Err(err);
        }
    };
    Ok(WarpCreatePlan {
        mode: req.mode,
        name,
        address_v4,
        protocol,
        awg,
        endpoint: req.endpoint.trim().to_owned(),
        tunnel_account: clean_fresh,
        account_reused: false,
        warnings,
        temp_created: true,
    })
}

/// Пытается снять временную регистрацию плана создания у Cloudflare; возвращает `true`,
/// если регистрация подтверждённо снята (2xx / 404) либо не требует удалённого снятия.
pub async fn rollback_create_plan(
    fetch: &FetchClient,
    plan: &WarpCreatePlan,
    route: Option<(String, Vec<String>)>,
) -> bool {
    if !plan.temp_created || !plan.tunnel_account.can_retire_remotely() {
        return true;
    }
    retire_account_confirmed(
        fetch,
        &plan.tunnel_account,
        route,
        "временная регистрация WARP не снята удалённо",
    )
    .await
}

/// Регистрирует новый основной аккаунт WARP через долговечный черновик `pendingRegister`
/// (с переходом на запасной хост по B6 и сохранением неснятых токенов при отказе `DELETE`).
pub async fn register_fresh_primary_persisted(
    fetch: &FetchClient,
    store: &StoreHandle<ModuleData>,
    relay_url: &str,
    secret: [u8; 32],
    now_unix: i64,
    route: Option<(String, Vec<String>)>,
) -> Result<WarpAccount, FreeVpnError> {
    let relay_base = warp::normalize_relay_base_url(relay_url)?;
    let bases = bases_for_request_relay(&relay_base);
    let fresh = match register_new_persisted(
        fetch,
        store,
        NewRegInput {
            bases: &bases,
            secret,
            now_unix,
            route: route.as_ref(),
            target: PersistTarget::PendingRegister { custom_ipv4: None },
        },
    )
    .await
    {
        Ok(acct) => acct,
        Err((err, abandoned, wrote_disk)) => {
            cleanup_failed_new_registration(
                fetch,
                store,
                PendingSlot::Register,
                abandoned,
                wrote_disk,
                route,
            )
            .await;
            return Err(err);
        }
    };
    match warp::validate_account_for_conf(&fresh) {
        Ok(clean) => Ok(clean),
        Err(err) => {
            cleanup_failed_new_registration(
                fetch,
                store,
                PendingSlot::Register,
                vec![fresh],
                true,
                route,
            )
            .await;
            Err(err)
        }
    }
}

/// Регистрирует отдельную учётную запись Cloudflare WARP (с переходом на запасной хост по B6
/// и разными ключами на попытку) без изменения `pendingRegister`/`pendingCreate`; если откат
/// промежуточной попытки не прошёл, токен сохраняется в `pendingRetire`.
pub async fn register_temp_account(
    fetch: &FetchClient,
    store: &StoreHandle<ModuleData>,
    relay_url: &str,
    secret: [u8; 32],
    now_unix: i64,
    route: Option<(String, Vec<String>)>,
) -> Result<WarpAccount, FreeVpnError> {
    let relay_base = warp::normalize_relay_base_url(relay_url)?;
    let bases = bases_for_request_relay(&relay_base);
    let abandoned: Mutex<Vec<WarpAccount>> = Mutex::new(Vec::new());
    let abandoned_ref = &abandoned;
    let route_ref = route.as_ref();

    let res = try_bases(&bases, |idx, base| async move {
        let attempt_secret = secret_for_attempt(secret, idx);
        let (priv_b64, pub_b64) = warp::keypair_from_secret_bytes(attempt_secret);
        let body = json!({"key": pub_b64}).to_string();
        let reg_body = api_request_once(
            fetch,
            ApiCall {
                method: "POST",
                base,
                path: "/reg",
                token: "",
                body_json: Some(&body),
                is_license_request: false,
                route: route_ref,
            },
        )
        .await?;
        let (id, token, warp_enabled) = warp::registration_status(reg_body.as_bytes())
            .map_err(|e| CloudflareApiError::Parse(e.to_string()))?;
        let origin = token_origin_for_base(base);

        let mut patch_body = None;
        if !warp_enabled {
            let path = format!("/reg/{id}");
            let patch = json!({"warp_enabled": true}).to_string();
            match api_request_once(
                fetch,
                ApiCall {
                    method: "PATCH",
                    base,
                    path: &path,
                    token: &token,
                    body_json: Some(&patch),
                    is_license_request: false,
                    route: route_ref,
                },
            )
            .await
            {
                Ok(resp) => {
                    if !resp.trim().is_empty() {
                        patch_body = Some(resp);
                    }
                }
                Err(err) => {
                    if !rollback_failed_registration(fetch, base, &id, &token, route_ref).await
                        && let Ok(mut list) = abandoned_ref.lock()
                    {
                        list.push(warp::preliminary_registration_account(
                            id, token, &priv_b64, &pub_b64, now_unix, origin,
                        ));
                    }
                    return Err(err);
                }
            }
        }

        match warp::parse_registration_response_with_patch(
            reg_body.as_bytes(),
            patch_body.as_deref().map(str::as_bytes),
            &priv_b64,
            &pub_b64,
            now_unix,
        ) {
            Ok((mut account, _)) => {
                account.token_origin = origin;
                match warp::validate_account_for_conf(&account) {
                    Ok(clean) => Ok(clean),
                    Err(err) => {
                        if !rollback_failed_registration(fetch, base, &id, &token, route_ref).await
                            && let Ok(mut list) = abandoned_ref.lock()
                        {
                            list.push(account);
                        }
                        Err(CloudflareApiError::Parse(err.to_string()))
                    }
                }
            }
            Err(err) => {
                if !rollback_failed_registration(fetch, base, &id, &token, route_ref).await
                    && let Ok(mut list) = abandoned_ref.lock()
                {
                    list.push(warp::preliminary_registration_account(
                        id, token, &priv_b64, &pub_b64, now_unix, origin,
                    ));
                }
                Err(CloudflareApiError::Parse(err.to_string()))
            }
        }
    })
    .await;

    let abandoned_list = abandoned.into_inner().unwrap_or_else(|e| e.into_inner());
    if !abandoned_list.is_empty()
        && let Err(ce) = update_store(store, move |d| {
            for acct in abandoned_list {
                d.push_pending_retire(acct);
            }
            Ok(())
        })
        .await
    {
        log::warn(format_args!(
            "не удалось сохранить неснятые регистрации WARP в pendingRetire: {ce}"
        ));
    }

    res.map_err(|e| e.to_domain_error())
}

/// Боевой вызов регистрации отдельной учётной записи сканера (`scanAccount`) через `awgm-fetch`.
pub async fn register_scan_account(
    fetch: &FetchClient,
    store: &StoreHandle<ModuleData>,
    secret: [u8; 32],
    now_unix: i64,
    route: Option<(String, Vec<String>)>,
) -> Result<WarpAccount, FreeVpnError> {
    register_temp_account(fetch, store, "", secret, now_unix, route).await
}

/// Переносит платную лицензию с основного аккаунта на новый аккаунт туннеля лучшим усилием (B16).
pub async fn carry_license_best_effort(
    fetch: &FetchClient,
    primary: &WarpAccount,
    fresh: &mut WarpAccount,
    route: Option<(String, Vec<String>)>,
) -> Vec<LicenseWarning> {
    let mut warnings = Vec::new();
    if warp::should_carry_license(Some(primary)) {
        let fresh_origin = fresh.token_origin.clone();
        match put_license_with_fallback(
            fetch,
            fresh,
            &primary.license,
            &fresh_origin,
            route.as_ref(),
        )
        .await
        {
            Err(err) => warnings.push(err.license_warning()),
            Ok((lic_bases, put_idx)) => {
                warp::apply_license_meta(fresh, &primary.license, None);
                let get_meta =
                    verify_license_meta(fetch, &lic_bases, put_idx, fresh, route.as_ref()).await;
                if get_meta.is_some() {
                    warp::apply_license_meta(fresh, &primary.license, get_meta.as_ref());
                }
                if fresh.license_unverified {
                    warnings.push(LicenseWarning::Unverified);
                } else if !fresh.warp_plus {
                    warnings.push(LicenseWarning::FreeTier);
                }
            }
        }
    } else if primary.warp_plus || primary.license_unverified {
        warnings.push(LicenseWarning::NoKey);
    }
    warnings
}

/// Получает 32 байта энтропии из `/dev/urandom`.
pub fn random_secret_bytes() -> Result<[u8; 32], FreeVpnError> {
    let mut bytes = [0u8; 32];
    let mut file = std::fs::File::open("/dev/urandom").map_err(|e| {
        FreeVpnError::Storage(format!(
            "системный генератор случайных чисел недоступен: {e}"
        ))
    })?;
    file.read_exact(&mut bytes).map_err(|e| {
        FreeVpnError::Storage(format!("не удалось получить случайные байты: {e}"))
    })?;
    Ok(bytes)
}
