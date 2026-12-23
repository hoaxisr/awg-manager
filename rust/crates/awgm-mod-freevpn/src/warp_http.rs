//! HTTP-операции Cloudflare WARP поверх [`crate::transport::request`].
//!
//! Повторяет контракт Go-клиента (`internal/warpscout/account.go`): заголовки
//! `CF-Client-Version`/`User-Agent`/`Accept`/`Content-Type`/`Authorization`,
//! запрет передачи токена на пользовательский relay, строгое fail-closed происхождение
//! токена (`TokenOrigin`), запасной хост API только для официального происхождения и
//! немедленный однократный повтор подтверждающего `GET /account`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::json;

use super::{
    API_BASE_ALT, API_BASE_PRIMARY, AccountMeta, ApplyRequest, CloudflareApiError, ConfOptions,
    CreateContext, DEFAULT_MTU, DEFAULT_TUNNEL_IPV4, LicenseWarning, Protocol, PublicWarpAccount,
    RegisterRequest, TargetMode, TokenOrigin, TunnelDirectory, WarpAccount, WarpCreatePlan,
};
use crate::error::FreeVpnError;
use crate::store::ModuleData;
use crate::transport::FetchRoute;

const CF_CLIENT_VERSION: &str = "a-6.11-2223";
const CF_USER_AGENT: &str = "okhttp/3.12.1";

type TransportReply = (u16, BTreeMap<String, String>, String);
type RouteTuple = Option<(String, Vec<String>)>;

/// Абстракция HTTPS-транспорта для `warp_http`; в бою вызывает `crate::transport::request_with_options_cancel`,
/// в тестах позволяет проверять полные HTTP-потоки без сети.
trait WarpTransport: Send + Sync {
    fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Result<TransportReply, String>;

    fn fetch_route(&self) -> Option<RouteTuple> {
        None
    }

    fn stamped_route(&self) -> Option<FetchRoute> {
        None
    }

    fn cancel_flag(&self) -> Option<Arc<AtomicBool>> {
        None
    }
}

struct FetchWarpTransport {
    route: RouteTuple,
    cancel: Option<Arc<AtomicBool>>,
}

impl FetchWarpTransport {
    fn new(route: RouteTuple) -> Self {
        Self { route, cancel: None }
    }

    fn with_cancel(route: RouteTuple, cancel: Option<Arc<AtomicBool>>) -> Self {
        Self { route, cancel }
    }
}

impl WarpTransport for FetchWarpTransport {
    fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Result<TransportReply, String> {
        let options = match &self.route {
            Some((iface, dns)) => crate::transport::RequestOptions {
                interface: Some(iface.as_str()),
                dns: dns.as_slice(),
                ..crate::transport::RequestOptions::default()
            },
            None => crate::transport::RequestOptions::default(),
        };
        crate::transport::request_with_options_cancel(
            method,
            url,
            headers,
            body,
            options,
            self.cancel.as_deref(),
        )
    }

    fn fetch_route(&self) -> Option<RouteTuple> {
        Some(self.route.clone())
    }

    fn stamped_route(&self) -> Option<FetchRoute> {
        self.route
            .as_ref()
            .and_then(|(ifname, dns)| FetchRoute::new(ifname, dns).ok())
    }

    fn cancel_flag(&self) -> Option<Arc<AtomicBool>> {
        self.cancel.clone()
    }
}

/// Итог удалённой части регистрации до чистой фиксации в `ModuleData`.
pub struct RegisterPlan {
    pub account: WarpAccount,
    pub public: PublicWarpAccount,
    pub retired_account: Option<WarpAccount>,
    pub fresh_created: bool,
}

struct LicenseOutcome {
    put_meta: AccountMeta,
    get_meta: Option<AccountMeta>,
}

#[derive(Debug)]
enum RegisterAttemptError {
    /// Ошибка до `POST /reg` (например, ротация ключа): резервный хост допустим.
    BeforeRegistration(CloudflareApiError),
    /// Ошибка самого `POST /reg` или шагов после него: повторная регистрация запрещена.
    AfterRegistration(CloudflareApiError),
}

impl RegisterAttemptError {
    fn into_error(self) -> CloudflareApiError {
        match self {
            Self::BeforeRegistration(err) | Self::AfterRegistration(err) => err,
        }
    }
}

fn register_fallback_allowed(err: &RegisterAttemptError) -> bool {
    matches!(
        err,
        RegisterAttemptError::BeforeRegistration(err) if err.should_retry_fallback()
    )
}

fn is_official_base(base: &str) -> bool {
    let base = base.trim().trim_end_matches('/');
    base == API_BASE_PRIMARY.trim_end_matches('/') || base == API_BASE_ALT.trim_end_matches('/')
}

fn cf_parse_error(message: String) -> CloudflareApiError {
    CloudflareApiError {
        status: 502,
        body: message,
        cf_code: 0,
        cf_message: String::new(),
        is_license_request: false,
    }
}

fn cf_transport_error(message: String, is_license_request: bool) -> CloudflareApiError {
    CloudflareApiError {
        status: 503,
        body: message,
        cf_code: 0,
        cf_message: String::new(),
        is_license_request,
    }
}

fn cf_unknown_origin_error(is_license_request: bool) -> CloudflareApiError {
    CloudflareApiError {
        status: 409,
        body: "происхождение токена WARP не зафиксировано (fail closed)".to_owned(),
        cf_code: 0,
        cf_message: String::new(),
        is_license_request,
    }
}

fn bases_for_request_relay(relay_base: &str) -> Vec<String> {
    let relay = relay_base.trim();
    let primary = if relay.is_empty() { API_BASE_PRIMARY } else { relay };
    let mut bases = vec![primary.to_owned()];
    if let Some(alt) = super::alt_api_base_for(primary, relay, API_BASE_ALT)
        && !bases.iter().any(|b| b == &alt)
    {
        bases.push(alt);
    }
    bases
}

/// Возвращает допустимые базовые URL строго по сохранённому `TokenOrigin`.
/// Для `TokenOrigin::Unknown` завершается отказом (fail closed: официальные хосты никогда не выбираются).
fn bases_for_origin(
    origin: &TokenOrigin,
    is_license_request: bool,
) -> Result<Vec<String>, CloudflareApiError> {
    match origin {
        TokenOrigin::Official => Ok(bases_for_request_relay("")),
        TokenOrigin::CustomRelay(base) => {
            let trimmed = base.trim().trim_end_matches('/');
            if trimmed.is_empty() {
                return Err(cf_unknown_origin_error(is_license_request));
            }
            Ok(vec![trimmed.to_owned()])
        }
        TokenOrigin::Unknown => Err(cf_unknown_origin_error(is_license_request)),
    }
}

async fn api_request_once(
    transport: &(dyn WarpTransport + 'static),
    method: &str,
    base: &str,
    path: &str,
    token: &str,
    body_json: Option<&str>,
    is_license_request: bool,
) -> Result<String, CloudflareApiError> {
    let url = format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    );
    let auth = if token.is_empty() {
        None
    } else {
        Some(format!("Bearer {token}"))
    };
    let mut headers: Vec<(String, String)> = vec![
        ("CF-Client-Version".to_owned(), CF_CLIENT_VERSION.to_owned()),
        ("User-Agent".to_owned(), CF_USER_AGENT.to_owned()),
        ("Accept".to_owned(), "application/json".to_owned()),
    ];
    if body_json.is_some() {
        headers.push(("Content-Type".to_owned(), "application/json".to_owned()));
    }
    if let Some(auth) = auth {
        headers.push(("Authorization".to_owned(), auth));
    }
    let method_owned = method.to_owned();
    let body_owned = body_json.unwrap_or("").to_owned();
    let header_refs: Vec<(&str, &str)> = headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    // Для боевого FetchWarpTransport уводим синхронный вызов awgm-fetch в spawn_blocking;
    // тестовый транспорт вызывается напрямую без лишней привязки к 'static Arc.
    let response = if let Some(route) = transport.fetch_route() {
        let cancel = transport.cancel_flag();
        let joined = tokio::task::spawn_blocking(move || {
            let refs: Vec<(&str, &str)> = headers
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str()))
                .collect();
            let options = match &route {
                Some((iface, dns)) => crate::transport::RequestOptions {
                    interface: Some(iface.as_str()),
                    dns: dns.as_slice(),
                    ..crate::transport::RequestOptions::default()
                },
                None => crate::transport::RequestOptions::default(),
            };
            crate::transport::request_with_options_cancel(
                &method_owned,
                &url,
                &refs,
                &body_owned,
                options,
                cancel.as_deref(),
            )
        })
        .await;
        match joined {
            Ok(res) => res,
            Err(err) => {
                return Err(cf_transport_error(
                    format!("awgm-fetch: задача транспорта прервана: {err}"),
                    is_license_request,
                ));
            }
        }
    } else {
        transport.request(&method_owned, &url, &header_refs, &body_owned)
    };
    let (status, _headers, body) = match response {
        Ok(reply) => reply,
        Err(err) => return Err(cf_transport_error(err, is_license_request)),
    };
    if (200..300).contains(&status) {
        Ok(body)
    } else {
        Err(CloudflareApiError::from_response(
            status,
            body.as_bytes(),
            is_license_request,
        ))
    }
}

async fn request_with_origin(
    transport: &(dyn WarpTransport + 'static),
    method: &str,
    path: &str,
    token: &str,
    body_json: Option<&str>,
    origin: &TokenOrigin,
    is_license_request: bool,
) -> Result<String, CloudflareApiError> {
    let bases = bases_for_origin(origin, is_license_request)?;
    let mut first_err = None;
    for (idx, base) in bases.iter().enumerate() {
        match api_request_once(
            transport,
            method,
            base,
            path,
            token,
            body_json,
            is_license_request,
        )
        .await
        {
            Ok(body) => return Ok(body),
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
    Err(first_err.unwrap_or_else(|| {
        cf_transport_error(
            "awgm-fetch: нет доступного базового URL API".to_owned(),
            is_license_request,
        )
    }))
}

async fn rollback_failed_registration(
    transport: &(dyn WarpTransport + 'static),
    base: &str,
    id: &str,
    token: &str,
) {
    let path = format!("/reg/{id}");
    if let Err(err) = api_request_once(transport, "DELETE", base, &path, token, None, false).await {
        crate::log::warn(format_args!(
            "созданная регистрация WARP не удалена удалённо: HTTP {}",
            err.status
        ));
    }
}

async fn register_new_on_base(
    transport: &(dyn WarpTransport + 'static),
    base: &str,
    pub_key: &str,
    priv_key: &str,
    now_unix: i64,
) -> Result<WarpAccount, CloudflareApiError> {
    let body = json!({"key": pub_key}).to_string();
    let reg_body = api_request_once(transport, "POST", base, "/reg", "", Some(&body), false).await?;
    let (id, token, warp_enabled) = super::registration_status(reg_body.as_bytes())
        .map_err(|e| cf_parse_error(e.to_string()))?;
    let mut patch_body = None;
    if !warp_enabled {
        let path = format!("/reg/{id}");
        let patch = json!({"warp_enabled": true}).to_string();
        match api_request_once(transport, "PATCH", base, &path, &token, Some(&patch), false).await {
            Ok(resp) => {
                if !resp.trim().is_empty() {
                    patch_body = Some(resp);
                }
            }
            Err(err) => {
                rollback_failed_registration(transport, base, &id, &token).await;
                return Err(err);
            }
        }
    }
    match super::parse_registration_response_with_patch(
        reg_body.as_bytes(),
        patch_body.as_deref().map(str::as_bytes),
        priv_key,
        pub_key,
        now_unix,
    ) {
        Ok((mut account, _)) => {
            account.token_origin = if is_official_base(base) {
                TokenOrigin::Official
            } else {
                TokenOrigin::CustomRelay(base.trim_end_matches('/').to_owned())
            };
            Ok(account)
        }
        Err(err) => {
            rollback_failed_registration(transport, base, &id, &token).await;
            Err(cf_parse_error(err.to_string()))
        }
    }
}

async fn rotate_key_on_base(
    transport: &(dyn WarpTransport + 'static),
    base: &str,
    existing: &WarpAccount,
    new_pub_key: &str,
    new_priv_key: &str,
    now_unix: i64,
) -> Result<WarpAccount, CloudflareApiError> {
    let path = format!("/reg/{}", existing.id);
    let body = json!({"key": new_pub_key}).to_string();
    let resp = api_request_once(
        transport,
        "PATCH",
        base,
        &path,
        &existing.token,
        Some(&body),
        false,
    )
    .await?;
    super::parse_rotation_account_response(
        resp.as_bytes(),
        existing,
        new_priv_key,
        new_pub_key,
        now_unix,
    )
    .map_err(|e| cf_parse_error(e.to_string()))
}

async fn register_new_once(
    transport: &(dyn WarpTransport + 'static),
    relay_base: &str,
    pub_key: &str,
    priv_key: &str,
    now_unix: i64,
) -> Result<WarpAccount, CloudflareApiError> {
    let bases = bases_for_request_relay(relay_base);
    let Some(base) = bases.first() else {
        return Err(cf_transport_error(
            "awgm-fetch: нет доступного базового URL API".to_owned(),
            false,
        ));
    };
    register_new_on_base(transport, base, pub_key, priv_key, now_unix).await
}

async fn register_flow_on_base(
    transport: &(dyn WarpTransport + 'static),
    base: &str,
    existing: Option<&WarpAccount>,
    use_custom_relay: bool,
    pub_key: &str,
    priv_key: &str,
    now_unix: i64,
) -> Result<(WarpAccount, bool, bool), RegisterAttemptError> {
    let can_rotate = !use_custom_relay
        && existing.is_some_and(|e| {
            e.token_origin.is_official()
                && e.has_token
                && !e.id.is_empty()
                && !e.token.is_empty()
        });
    if let Some(existing) = existing
        && can_rotate
    {
        match rotate_key_on_base(transport, base, existing, pub_key, priv_key, now_unix).await {
            Ok(account) => return Ok((account, false, false)),
            Err(err) if err.is_not_found() => {}
            Err(err) => return Err(RegisterAttemptError::BeforeRegistration(err)),
        }
        let fresh = register_new_on_base(transport, base, pub_key, priv_key, now_unix)
            .await
            .map_err(RegisterAttemptError::AfterRegistration)?;
        return Ok((fresh, true, true));
    }
    let fresh = register_new_on_base(transport, base, pub_key, priv_key, now_unix)
        .await
        .map_err(RegisterAttemptError::AfterRegistration)?;
    Ok((fresh, false, true))
}

async fn register_flow_with_fallback(
    transport: &(dyn WarpTransport + 'static),
    relay_base: &str,
    existing: Option<&WarpAccount>,
    pub_key: &str,
    priv_key: &str,
    now_unix: i64,
) -> Result<(WarpAccount, bool, bool), CloudflareApiError> {
    let use_custom_relay = !relay_base.trim().is_empty();
    let bases = bases_for_request_relay(relay_base);
    let mut first_err = None;
    for (idx, base) in bases.iter().enumerate() {
        match register_flow_on_base(
            transport,
            base,
            existing,
            use_custom_relay,
            pub_key,
            priv_key,
            now_unix,
        )
        .await
        {
            Ok(result) => return Ok(result),
            Err(RegisterAttemptError::AfterRegistration(err)) => return Err(err),
            Err(err @ RegisterAttemptError::BeforeRegistration(_)) => {
                if !register_fallback_allowed(&err) {
                    return Err(err.into_error());
                }
                if idx + 1 >= bases.len() {
                    return Err(first_err.take().unwrap_or_else(|| err.into_error()));
                }
                if first_err.is_none() {
                    first_err = Some(err.into_error());
                }
            }
        }
    }
    Err(first_err.unwrap_or_else(|| {
        cf_transport_error("awgm-fetch: нет доступного базового URL API".to_owned(), false)
    }))
}

fn parse_put_license_response(body: &str) -> AccountMeta {
    if body.trim().is_empty() {
        return AccountMeta::default();
    }
    // Ответ PUT не подтверждает тариф: без успешного GET с тарифными полями он остаётся unverified.
    serde_json::from_str::<AccountMeta>(body).unwrap_or_default()
}

fn parse_account_meta_response(body: &str) -> Result<AccountMeta, CloudflareApiError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(cf_parse_error(
            "Cloudflare API: пустой ответ подтверждения GET /account".to_owned(),
        ));
    }
    let val: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| {
        cf_parse_error(format!(
            "Cloudflare API: разбор ответа: строка {}, колонка {}",
            e.line(),
            e.column()
        ))
    })?;
    if !val.is_object() {
        return Err(cf_parse_error(
            "Cloudflare API: ответ GET /account должен быть JSON-объектом".to_owned(),
        ));
    }
    let meta: AccountMeta = serde_json::from_value(val).map_err(|e| {
        cf_parse_error(format!(
            "Cloudflare API: разбор ответа: строка {}, колонка {}",
            e.line(),
            e.column()
        ))
    })?;
    if !meta.is_confirmed() {
        return Err(cf_parse_error(
            "Cloudflare API: ответ GET /account не содержит подтверждения тарифа".to_owned(),
        ));
    }
    Ok(meta)
}

fn apply_license_outcome(account: &mut WarpAccount, license: &str, outcome: &LicenseOutcome) {
    super::apply_license_meta(
        account,
        license,
        &outcome.put_meta,
        outcome.get_meta.as_ref(),
    );
}

async fn put_license_on_base(
    transport: &(dyn WarpTransport + 'static),
    base: &str,
    account: &WarpAccount,
    license: &str,
) -> Result<AccountMeta, CloudflareApiError> {
    let license = license.trim();
    if license.is_empty() {
        return Err(CloudflareApiError::from_response(
            400,
            "пустой ключ лицензии".as_bytes(),
            true,
        ));
    }
    let path = format!("/reg/{}/account", account.id);
    let body = json!({"license": license}).to_string();
    let resp = api_request_once(
        transport,
        "PUT",
        base,
        &path,
        &account.token,
        Some(&body),
        true,
    )
    .await?;
    Ok(parse_put_license_response(&resp))
}

async fn get_account_meta_on_base(
    transport: &(dyn WarpTransport + 'static),
    base: &str,
    account: &WarpAccount,
) -> Result<AccountMeta, CloudflareApiError> {
    let path = format!("/reg/{}/account", account.id);
    let body = api_request_once(transport, "GET", base, &path, &account.token, None, false).await?;
    parse_account_meta_response(&body)
}

/// Двухфазная привязка лицензии `PUT /reg/{id}/account` + подтверждающий `GET`.
async fn apply_license_with(
    transport: &(dyn WarpTransport + 'static),
    account: &WarpAccount,
    license: &str,
    origin: &TokenOrigin,
) -> Result<LicenseOutcome, CloudflareApiError> {
    let bases = bases_for_origin(origin, true)?;
    let mut first_err = None;
    let mut success: Option<(AccountMeta, Result<AccountMeta, CloudflareApiError>)> = None;
    for (idx, base) in bases.iter().enumerate() {
        let attempt = async {
            let put_meta = put_license_on_base(transport, base, account, license).await?;
            let get_result = get_account_meta_on_base(transport, base, account).await;
            Ok::<_, CloudflareApiError>((put_meta, get_result))
        }
        .await;
        match attempt {
            Ok(result) => {
                success = Some(result);
                break;
            }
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
    let (put_meta, get_result) = success.ok_or_else(|| {
        first_err.take().unwrap_or_else(|| {
            cf_transport_error("awgm-fetch: нет доступного базового URL API".to_owned(), true)
        })
    })?;
    let get_meta = match get_result {
        Ok(meta) => Some(meta),
        Err(err) if err.should_retry_fallback() => {
            let mut verified = None;
            for base in &bases {
                match get_account_meta_on_base(transport, base, account).await {
                    Ok(meta) => {
                        verified = Some(meta);
                        break;
                    }
                    Err(retry_err) if !retry_err.should_retry_fallback() => break,
                    Err(_) => {}
                }
            }
            verified
        }
        Err(_) => None,
    };
    Ok(LicenseOutcome { put_meta, get_meta })
}

async fn delete_registration_with(
    transport: &(dyn WarpTransport + 'static),
    account: &WarpAccount,
) -> Result<(), CloudflareApiError> {
    let path = format!("/reg/{}", account.id);
    let _ = request_with_origin(
        transport,
        "DELETE",
        &path,
        &account.token,
        None,
        &account.token_origin,
        false,
    )
    .await?;
    Ok(())
}

/// Снимает регистрацию WARP в Cloudflare/relay строго по `account.token_origin` (fail closed для `Unknown`),
/// соблюдая сохранённый `account.api_route` без отката на прямой WAN.
pub async fn delete_registration(account: &WarpAccount) -> Result<(), CloudflareApiError> {
    let route = account.api_route.as_ref().map(FetchRoute::to_tuple);
    let transport = FetchWarpTransport::new(route);
    delete_registration_with(&transport, account).await
}

async fn retire_account_with(
    transport: &(dyn WarpTransport + 'static),
    account: &WarpAccount,
) -> Result<(), CloudflareApiError> {
    if !account.has_token || account.id.is_empty() || account.token.is_empty() {
        return Ok(());
    }
    if !account.token_origin.allows_remote_call() {
        crate::log::warn(
            "удалённое снятие регистрации WARP пропущено: происхождение токена не зафиксировано (fail closed)",
        );
        return Ok(());
    }
    delete_registration_with(transport, account).await
}

/// Снимает регистрацию лучшим усилием только для аккаунта с токеном и известным `TokenOrigin`.
/// Если у аккаунта сохранён `api_route`, используется именно он (без утечки в прямой WAN).
pub async fn retire_account(account: &WarpAccount) -> Result<(), CloudflareApiError> {
    retire_account_with_route(account, None).await
}

/// Снимает регистрацию лучшим усилием через заданную пару `(interface, dns)` (или сохранённый `account.api_route`)
/// без прямого отката.
pub async fn retire_account_with_route(
    account: &WarpAccount,
    route: Option<(String, Vec<String>)>,
) -> Result<(), CloudflareApiError> {
    retire_account_with_options(account, route, None).await
}

pub(crate) async fn retire_account_with_options(
    account: &WarpAccount,
    route: Option<(String, Vec<String>)>,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<(), CloudflareApiError> {
    let effective = route.or_else(|| account.api_route.as_ref().map(FetchRoute::to_tuple));
    let transport = FetchWarpTransport::with_cancel(effective, cancel);
    retire_account_with(&transport, account).await
}

fn stamp_account_route(account: &mut WarpAccount, transport: &(dyn WarpTransport + 'static)) {
    if let Some(route) = transport.stamped_route() {
        account.api_route = Some(route);
    }
}

async fn register_account_with(
    transport: &(dyn WarpTransport + 'static),
    data: &ModuleData,
    tunnels: Option<&(dyn TunnelDirectory + Sync)>,
    req: &RegisterRequest,
    new_secret_bytes: [u8; 32],
    now_unix: i64,
) -> Result<RegisterPlan, FreeVpnError> {
    if !req.proxy_url.trim().is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "proxy_url не поддерживается транспортом awgm-fetch".to_owned(),
        ));
    }
    let relay_base = super::normalize_relay_base_url(&req.relay_url)?;
    let old = data.account.clone();
    if let Some(existing) = &old
        && !req.force
    {
        return Ok(RegisterPlan {
            account: existing.clone(),
            public: existing.to_public(),
            retired_account: None,
            fresh_created: false,
        });
    }
    if let Some(existing) = &old {
        let Some(tunnels) = tunnels else {
            return Err(FreeVpnError::TunnelsUnavailable(
                "туннели ядра недоступны: список ключей не получен".to_owned(),
            ));
        };
        let keys = tunnels.list_keys()?;
        let owners = super::key_owners_in_list(&keys, &data.tunnel_accounts, &existing.public_key);
        if let Some(owner) = owners.first() {
            return Err(FreeVpnError::KeyInUse(format!(
                "ключ текущего аккаунта используется туннелем {:?}",
                owner.name
            )));
        }
    }
    let (priv_b64, pub_b64) = super::keypair_from_secret_bytes(new_secret_bytes);
    super::check_cross_provider_key_collision(data, &pub_b64)?;
    let use_custom_relay = !relay_base.is_empty();
    if use_custom_relay && super::should_carry_license(old.as_ref()) {
        return Err(FreeVpnError::Conflict(
            "лицензия WARP+ не переносится через пользовательский relay — прежний аккаунт сохранён"
                .to_owned(),
        ));
    }

    let (mut next, old_not_found, fresh_created) = register_flow_with_fallback(
        transport,
        &relay_base,
        old.as_ref(),
        &pub_b64,
        &priv_b64,
        now_unix,
    )
    .await
    .map_err(|e| e.to_domain_error())?;

    if !fresh_created
        && let Some(existing) = &old
    {
        next.id = existing.id.clone();
        next.token = existing.token.clone();
        next.has_token = true;
        next.token_origin = existing.token_origin.clone();
        if next.license.is_empty() && super::should_carry_license(Some(existing)) {
            next.license = existing.license.clone();
        }
        if next.account_type.is_empty() && !next.warp_plus {
            next.account_type = existing.account_type.clone();
            next.warp_plus = existing.warp_plus;
            next.license_unverified = existing.license_unverified;
        }
        if next.client_id.is_empty() {
            next.client_id = existing.client_id.clone();
        }
        if next.peer_public_key.is_empty() {
            next.peer_public_key = existing.peer_public_key.clone();
        }
        if next.address_v4.is_empty() {
            next.address_v4 = existing.address_v4.clone();
        }
        if next.address_v6.is_empty() {
            next.address_v6 = existing.address_v6.clone();
        }
    }

    if let Some(existing) = &old
        && existing.id != next.id
        && super::should_carry_license(Some(existing))
    {
        let origin = next.token_origin.clone();
        let outcome = match apply_license_with(transport, &next, &existing.license, &origin).await {
            Ok(outcome) => outcome,
            Err(err) => {
                let _ = delete_registration_with(transport, &next).await;
                return Err(err.to_domain_error());
            }
        };
        apply_license_outcome(&mut next, &existing.license, &outcome);
    }

    if let Some(existing) = &old
        && !existing.address_v4.trim().is_empty()
        && existing.address_v4 != DEFAULT_TUNNEL_IPV4
    {
        next.address_v4 = existing.address_v4.clone();
    }
    stamp_account_route(&mut next, transport);

    let public = next.to_public();
    let retired_account = old.filter(|existing| {
        existing.token_origin.allows_remote_call()
            && existing.has_token
            && !existing.id.is_empty()
            && !existing.token.is_empty()
            && existing.id != public.id
            && !old_not_found
    });
    Ok(RegisterPlan {
        account: next,
        public,
        retired_account,
        fresh_created,
    })
}

/// Регистрация или перевыпуск основного слота WARP с удалёнными вызовами Cloudflare.
pub async fn register_account(
    data: &ModuleData,
    tunnels: Option<&(dyn TunnelDirectory + Sync)>,
    req: &RegisterRequest,
    new_secret_bytes: [u8; 32],
    now_unix: i64,
) -> Result<RegisterPlan, FreeVpnError> {
    register_account_with_route(data, tunnels, req, new_secret_bytes, now_unix, None).await
}

/// Регистрация или перевыпуск основного слота WARP через опциональную пару `(interface, dns)` без прямого отката.
pub async fn register_account_with_route(
    data: &ModuleData,
    tunnels: Option<&(dyn TunnelDirectory + Sync)>,
    req: &RegisterRequest,
    new_secret_bytes: [u8; 32],
    now_unix: i64,
    route: Option<(String, Vec<String>)>,
) -> Result<RegisterPlan, FreeVpnError> {
    register_account_with_options(data, tunnels, req, new_secret_bytes, now_unix, route, None).await
}

pub(crate) async fn register_account_with_options(
    data: &ModuleData,
    tunnels: Option<&(dyn TunnelDirectory + Sync)>,
    req: &RegisterRequest,
    new_secret_bytes: [u8; 32],
    now_unix: i64,
    route: Option<(String, Vec<String>)>,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<RegisterPlan, FreeVpnError> {
    let transport = FetchWarpTransport::with_cancel(route, cancel);
    register_account_with(
        &transport,
        data,
        tunnels,
        req,
        new_secret_bytes,
        now_unix,
    )
    .await
}

async fn prepare_set_license_with(
    transport: &(dyn WarpTransport + 'static),
    data: &ModuleData,
    raw_license: &str,
) -> Result<(WarpAccount, PublicWarpAccount), FreeVpnError> {
    let license = raw_license.trim();
    if super::has_control_bytes(license) {
        return Err(FreeVpnError::InvalidInput(
            "некорректный ключ лицензии".to_owned(),
        ));
    }
    let mut acct = data
        .account
        .clone()
        .ok_or_else(|| FreeVpnError::NoAccount("учётная запись WARP не зарегистрирована".to_owned()))?;
    if !acct.has_token || acct.id.is_empty() || acct.token.is_empty() {
        return Err(FreeVpnError::TokenRequired(
            "импортированный аккаунт без токена не поддерживает управление лицензией".to_owned(),
        ));
    }
    if license.is_empty() {
        acct.license.clear();
        acct.warp_plus = false;
        acct.license_unverified = false;
        acct.account_type = "free".to_owned();
    } else {
        if !acct.token_origin.allows_remote_call() {
            return Err(FreeVpnError::Conflict(
                "происхождение токена WARP не зафиксировано — перевыпустите аккаунт с force=true"
                    .to_owned(),
            ));
        }
        let origin = acct.token_origin.clone();
        let outcome = apply_license_with(transport, &acct, license, &origin)
            .await
            .map_err(|e| e.to_domain_error())?;
        apply_license_outcome(&mut acct, license, &outcome);
    }
    let public = acct.to_public();
    Ok((acct, public))
}

/// Подготавливает установку или снятие лицензии WARP+ без мутации `ModuleData`.
pub async fn prepare_set_license(
    data: &ModuleData,
    raw_license: &str,
) -> Result<(WarpAccount, PublicWarpAccount), FreeVpnError> {
    prepare_set_license_with_route(data, raw_license, None).await
}

/// Подготавливает установку или снятие лицензии WARP+ через опциональную пару `(interface, dns)` без прямого отката.
pub async fn prepare_set_license_with_route(
    data: &ModuleData,
    raw_license: &str,
    route: Option<(String, Vec<String>)>,
) -> Result<(WarpAccount, PublicWarpAccount), FreeVpnError> {
    prepare_set_license_with_options(data, raw_license, route, None).await
}

pub(crate) async fn prepare_set_license_with_options(
    data: &ModuleData,
    raw_license: &str,
    route: Option<(String, Vec<String>)>,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<(WarpAccount, PublicWarpAccount), FreeVpnError> {
    let effective = route.or_else(|| {
        data.config
            .warp_api_route
            .as_ref()
            .or_else(|| data.account.as_ref().and_then(|a| a.api_route.as_ref()))
            .map(FetchRoute::to_tuple)
    });
    let transport = FetchWarpTransport::with_cancel(effective, cancel);
    prepare_set_license_with(&transport, data, raw_license).await
}

fn collect_stale_tunnels(
    data: &ModuleData,
    tunnels: &dyn TunnelDirectory,
    primary: &WarpAccount,
) -> Result<(BTreeSet<String>, Vec<WarpAccount>), FreeVpnError> {
    let list = tunnels.list_tunnels()?;
    let alive: BTreeSet<String> = list.into_iter().map(|t| t.id).collect();
    let mut stale_tunnel_ids = BTreeSet::new();
    let mut retired_accounts = Vec::new();
    for id in &data.owned {
        if !alive.contains(id) && !data.has_pending_op_by_id(id) {
            stale_tunnel_ids.insert(id.clone());
        }
    }
    for ta in &data.tunnel_accounts {
        if !alive.contains(&ta.tunnel_id) && !data.has_pending_op_by_id(&ta.tunnel_id) {
            stale_tunnel_ids.insert(ta.tunnel_id.clone());
            let same_as_primary = (!ta.account.public_key.trim().is_empty()
                && ta.account.public_key.trim() == primary.public_key.trim())
                || (!ta.account.id.trim().is_empty()
                    && ta.account.id.trim() == primary.id.trim());
            if ta.account.has_token
                && ta.account.token_origin.allows_remote_call()
                && !same_as_primary
            {
                retired_accounts.push(ta.account.clone());
            }
        }
    }
    Ok((stale_tunnel_ids, retired_accounts))
}

async fn prepare_create_new_account_with(
    transport: &(dyn WarpTransport + 'static),
    data: &ModuleData,
    tunnels: &(dyn TunnelDirectory + Sync),
    req: &ApplyRequest,
    ctx: CreateContext<'_>,
) -> Result<WarpCreatePlan, FreeVpnError> {
    if super::has_control_bytes(&req.endpoint) {
        return Err(FreeVpnError::InvalidInput(
            "endpoint должен быть вида ip:port".to_owned(),
        ));
    }
    super::valid_endpoint(&req.endpoint)?;
    if req.action != "create" {
        return Err(FreeVpnError::InvalidInput(
            "ожидается action=\"create\"".to_owned(),
        ));
    }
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
    let awg = super::resolve_awg_for_conf(&data.config.awg, req.awg.as_ref(), protocol, ctx.salt)?;
    let mut name = if req.name.trim().is_empty() {
        "WARP".to_owned()
    } else {
        req.name.trim().to_owned()
    };
    if data.config.auto_rename
        && !req.colo.trim().is_empty()
        && let Some(derived) = super::derive_warp_tunnel_name(&name, &req.colo)
    {
        name = derived;
    }
    let addr_v4 = if req.address_v4.trim().is_empty() {
        primary.address_v4.clone()
    } else {
        super::normalize_tunnel_ipv4(&req.address_v4)?
    };

    let (stale_tunnel_ids, retired_accounts) = collect_stale_tunnels(data, tunnels, &primary)?;

    let (priv_b64, pub_b64) = super::keypair_from_secret_bytes(ctx.new_secret_bytes);
    super::check_cross_provider_key_collision(data, &pub_b64)?;
    let mut fresh = register_new_once(transport, "", &pub_b64, &priv_b64, ctx.now_unix)
        .await
        .map_err(|e| e.to_domain_error())?;
    let mut warnings = Vec::new();
    if super::should_carry_license(Some(&primary)) {
        let fresh_origin = fresh.token_origin.clone();
        match apply_license_with(transport, &fresh, &primary.license, &fresh_origin).await {
            Err(err) => warnings.push(err.license_warning()),
            Ok(outcome) => {
                apply_license_outcome(&mut fresh, &primary.license, &outcome);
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
    let mut clean_fresh = match super::validate_account_for_conf(&fresh) {
        Ok(clean) => clean,
        Err(err) => {
            if fresh.has_token {
                let _ = delete_registration_with(transport, &fresh).await;
            }
            return Err(err);
        }
    };
    stamp_account_route(&mut clean_fresh, transport);
    let mut conf_acct = clean_fresh.clone();
    conf_acct.address_v4 = addr_v4;
    let conf = super::build_conf_with_options(
        &conf_acct,
        &awg,
        protocol,
        req.endpoint.trim(),
        ConfOptions {
            mtu: DEFAULT_MTU,
            include_awg3: true,
            include_awg31: true,
            range_keepalive: req.mode == TargetMode::Kernel,
        },
    );
    Ok(WarpCreatePlan {
        mode: req.mode,
        name,
        conf,
        endpoint: req.endpoint.trim().to_owned(),
        tunnel_account: clean_fresh,
        account_reused: false,
        warnings,
        protocol,
        filters: req.filters.clone(),
        enable_autopilot: req.enable_autopilot,
        stale_tunnel_ids,
        retired_accounts,
        temp_created: true,
        now_unix: ctx.now_unix,
    })
}

/// Подготавливает создание WARP-туннеля с новым отдельным аккаунтом (`reuse_account=false`).
pub async fn prepare_create_new_account(
    data: &ModuleData,
    tunnels: &(dyn TunnelDirectory + Sync),
    req: &ApplyRequest,
    ctx: CreateContext<'_>,
) -> Result<WarpCreatePlan, FreeVpnError> {
    prepare_create_new_account_with_route(data, tunnels, req, ctx, None).await
}

/// Подготавливает создание WARP-туннеля с новым отдельным аккаунтом через заданный `(interface, dns)`
/// (или сохранённый маршрут аккаунта/настроек) без отката на прямой WAN.
pub async fn prepare_create_new_account_with_route(
    data: &ModuleData,
    tunnels: &(dyn TunnelDirectory + Sync),
    req: &ApplyRequest,
    ctx: CreateContext<'_>,
    route: Option<(String, Vec<String>)>,
) -> Result<WarpCreatePlan, FreeVpnError> {
    prepare_create_new_account_with_options(data, tunnels, req, ctx, route, None).await
}

pub(crate) async fn prepare_create_new_account_with_options(
    data: &ModuleData,
    tunnels: &(dyn TunnelDirectory + Sync),
    req: &ApplyRequest,
    ctx: CreateContext<'_>,
    route: Option<(String, Vec<String>)>,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<WarpCreatePlan, FreeVpnError> {
    let effective = route.or_else(|| {
        data.config
            .warp_api_route
            .as_ref()
            .or_else(|| data.account.as_ref().and_then(|a| a.api_route.as_ref()))
            .map(FetchRoute::to_tuple)
    });
    let transport = FetchWarpTransport::with_cancel(effective, cancel);
    prepare_create_new_account_with(&transport, data, tunnels, req, ctx).await
}

/// Отбрасывает временную регистрацию WARP, если `POST /tunnels` не удался.
pub async fn rollback_create_plan(plan: &WarpCreatePlan) {
    rollback_create_plan_with_route(plan, None).await;
}

/// Отбрасывает временную регистрацию WARP через заданный или сохранённый маршрут без отката на WAN.
pub async fn rollback_create_plan_with_route(
    plan: &WarpCreatePlan,
    route: Option<(String, Vec<String>)>,
) {
    rollback_create_plan_with_options(plan, route, None).await;
}

pub(crate) async fn rollback_create_plan_with_options(
    plan: &WarpCreatePlan,
    route: Option<(String, Vec<String>)>,
    cancel: Option<Arc<AtomicBool>>,
) {
    if plan.temp_created
        && plan.tunnel_account.has_token
        && plan.tunnel_account.token_origin.allows_remote_call()
        && let Err(err) = retire_account_with_options(&plan.tunnel_account, route, cancel).await
    {
        crate::log::warn(format_args!(
            "временная регистрация WARP не удалена удалённо: HTTP {}",
            err.status
        ));
    }
}

/// Получает 32 байта ключевой энтропии из системного генератора (`/dev/urandom`).
pub fn random_secret_bytes() -> Result<[u8; 32], FreeVpnError> {
    let mut bytes = [0u8; 32];
    let mut file = std::fs::File::open("/dev/urandom").map_err(|e| {
        FreeVpnError::Storage(format!(
            "системный генератор случайных чисел недоступен: {e}"
        ))
    })?;
    file.read_exact(&mut bytes).map_err(|e| {
        FreeVpnError::Storage(format!(
            "не удалось получить случайные байты: {e}"
        ))
    })?;
    Ok(bytes)
}

#[cfg(test)]
mod audit_regression_tests {
    use std::sync::Mutex;

    use super::*;
    use crate::store::{ModuleData, decode_module_data, encode_module_data};
    use crate::warp::{
        ObfuscationSource, SwapOptions, TunnelAccount, TunnelDirectory, TunnelKeyRef, TunnelRef,
        WARP_PEER_PUBLIC_KEY, WarpAccount, keypair_from_secret_bytes, parse_account_import,
        relay_base_of, set_relay_base,
    };

    #[derive(Debug, Clone)]
    struct RecordedCall {
        method: String,
        url: String,
        headers: BTreeMap<String, String>,
        body: String,
    }

    type ResponderFn = dyn Fn(&RecordedCall) -> Result<TransportReply, String> + Send + Sync;

    struct FakeWarpHttp {
        calls: Mutex<Vec<RecordedCall>>,
        responder: Box<ResponderFn>,
    }

    impl FakeWarpHttp {
        fn new<F>(responder: F) -> Self
        where
            F: Fn(&RecordedCall) -> Result<TransportReply, String> + Send + Sync + 'static,
        {
            Self {
                calls: Mutex::new(Vec::new()),
                responder: Box::new(responder),
            }
        }

        fn calls(&self) -> Vec<RecordedCall> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl WarpTransport for FakeWarpHttp {
        fn request(
            &self,
            method: &str,
            url: &str,
            headers: &[(&str, &str)],
            body: &str,
        ) -> Result<TransportReply, String> {
            let call = RecordedCall {
                method: method.to_owned(),
                url: url.to_owned(),
                headers: headers
                    .iter()
                    .map(|(k, v)| (k.to_ascii_lowercase(), (*v).to_owned()))
                    .collect(),
                body: body.to_owned(),
            };
            self.calls.lock().unwrap().push(call.clone());
            (self.responder)(&call)
        }
    }

    fn sample_account_with_seed(id: &str, token: &str, seed: [u8; 32]) -> WarpAccount {
        let (priv_k, _pub_k) = keypair_from_secret_bytes(seed);
        let raw = format!(r#"{{"id":"{id}","token":"{token}","private_key":"{priv_k}"}}"#);
        let mut acct = parse_account_import(&raw, 1).expect("тестовый аккаунт");
        // Хелпер моделирует официально зарегистрированный аккаунт; импорт проверяется отдельно (G1).
        acct.imported = false;
        acct.token_origin = TokenOrigin::Official;
        acct
    }

    fn sample_account(id: &str, token: &str) -> WarpAccount {
        sample_account_with_seed(id, token, [7u8; 32])
    }

    fn legacy_disk_json_without_origin(id: &str, token: &str, seed: [u8; 32]) -> Vec<u8> {
        let (priv_k, pub_k) = keypair_from_secret_bytes(seed);
        serde_json::to_vec(&json!({
            "schemaVersion": 1,
            "account": {
                "id": id,
                "token": token,
                "privateKey": priv_k,
                "publicKey": pub_k,
                "peerPublicKey": WARP_PEER_PUBLIC_KEY,
                "addressV4": "172.16.0.2",
                "warpPlus": false,
                "licenseUnverified": false,
                "hasToken": true,
                "imported": false,
                "license": "",
                "createdAtUnix": 100
            }
        }))
        .unwrap()
    }

    struct FailingDir {
        fail_list: bool,
        list: Vec<TunnelRef>,
    }

    impl TunnelDirectory for FailingDir {
        fn list_tunnels(&self) -> Result<Vec<TunnelRef>, FreeVpnError> {
            if self.fail_list {
                Err(FreeVpnError::TunnelsUnavailable("down".to_owned()))
            } else {
                Ok(self.list.clone())
            }
        }

        fn list_keys(&self) -> Result<Vec<TunnelKeyRef>, FreeVpnError> {
            Ok(Vec::new())
        }

        fn get_tunnel(&self, _mode: TargetMode, _id: &str) -> Result<TunnelRef, FreeVpnError> {
            Err(FreeVpnError::InvalidInput("нет".to_owned()))
        }

        fn used_ipv4(&self) -> Result<Vec<String>, FreeVpnError> {
            Ok(Vec::new())
        }

        fn obfuscation_sources(&self) -> Result<Vec<ObfuscationSource>, FreeVpnError> {
            Ok(Vec::new())
        }

        fn create_tunnel(
            &mut self,
            _mode: TargetMode,
            _name: &str,
            _conf: &str,
        ) -> Result<TunnelRef, FreeVpnError> {
            Err(FreeVpnError::Conflict("нет".to_owned()))
        }

        fn swap_endpoint(
            &mut self,
            _mode: TargetMode,
            _id: &str,
            _endpoint: &str,
            _opts: &SwapOptions,
        ) -> Result<(), FreeVpnError> {
            Err(FreeVpnError::Conflict("нет".to_owned()))
        }

        fn rename_tunnel(
            &mut self,
            _mode: TargetMode,
            _id: &str,
            _new_name: &str,
        ) -> Result<(), FreeVpnError> {
            Err(FreeVpnError::Conflict("нет".to_owned()))
        }
    }

    #[tokio::test]
    async fn finding1_http_flow_post_reg_failure_never_retries_alt_and_patch_rolls_back() {
        // 1. Сбой самого POST /reg (503) не повторяется на запасном хосте API_BASE_ALT (нет дублей).
        let fake = FakeWarpHttp::new(|call| {
            assert_eq!(call.method, "POST");
            assert_eq!(call.url, format!("{API_BASE_PRIMARY}/reg"));
            Ok((503, BTreeMap::new(), "temporary".to_owned()))
        });
        let err = register_account_with(
            &fake,
            &ModuleData::default(),
            None,
            &RegisterRequest::default(),
            [1u8; 32],
            100,
        )
        .await
        .err()
        .expect("POST /reg 503 должен завершиться ошибкой");
        assert_eq!(err.code(), "freevpn.upstream_error");
        assert_eq!(fake.calls().len(), 1, "недопустим повтор POST /reg на alt");

        // 2. Сбой PATCH /reg/{id} после успешного POST /reg шлёт откат DELETE на тот же хост и не уходит на alt.
        let fake_patch = FakeWarpHttp::new(|call| match (call.method.as_str(), call.url.as_str()) {
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => Ok((
                200,
                BTreeMap::new(),
                json!({
                    "id": "reg-patch-1",
                    "token": "tok-patch-1",
                    "warp_enabled": false,
                    "config": {
                        "peers": [{"public_key": WARP_PEER_PUBLIC_KEY}],
                        "interface": {"addresses": {"v4": "172.16.0.2"}}
                    }
                })
                .to_string(),
            )),
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/reg-patch-1") => {
                Ok((503, BTreeMap::new(), "patch down".to_owned()))
            }
            ("DELETE", u) if u == format!("{API_BASE_PRIMARY}/reg/reg-patch-1") => {
                Ok((204, BTreeMap::new(), String::new()))
            }
            other => panic!("неожиданный HTTP-вызов: {other:?}"),
        });
        let err = register_account_with(
            &fake_patch,
            &ModuleData::default(),
            None,
            &RegisterRequest::default(),
            [2u8; 32],
            100,
        )
        .await
        .err()
        .expect("сбой PATCH должен завершиться ошибкой");
        assert_eq!(err.code(), "freevpn.upstream_error");
        let calls: Vec<(String, String)> = fake_patch
            .calls()
            .into_iter()
            .map(|c| (c.method, c.url))
            .collect();
        assert_eq!(
            calls,
            vec![
                ("POST".to_owned(), format!("{API_BASE_PRIMARY}/reg")),
                (
                    "PATCH".to_owned(),
                    format!("{API_BASE_PRIMARY}/reg/reg-patch-1")
                ),
                (
                    "DELETE".to_owned(),
                    format!("{API_BASE_PRIMARY}/reg/reg-patch-1")
                ),
            ]
        );
    }

    #[test]
    fn finding3_failed_commit_retains_temporary_account_for_rollback() {
        let acct = sample_account("rollback-1", "tok-rollback");
        let plan = WarpCreatePlan {
            mode: TargetMode::Kernel,
            name: "WARP".to_owned(),
            conf: String::new(),
            endpoint: "162.159.192.1:2408".to_owned(),
            tunnel_account: acct.clone(),
            account_reused: false,
            warnings: Vec::new(),
            protocol: Protocol::Awg,
            filters: None,
            enable_autopilot: false,
            stale_tunnel_ids: BTreeSet::new(),
            retired_accounts: Vec::new(),
            temp_created: true,
            now_unix: 1,
        };
        let created = TunnelRef {
            mode: TargetMode::Kernel,
            id: "t-rollback".to_owned(),
            name: "WARP".to_owned(),
            iface: "awg1".to_owned(),
            endpoint: "162.159.192.1:2408".to_owned(),
            address_v4: "172.16.0.2".to_owned(),
            local_public_key: acct.public_key.clone(),
            peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
            is_warp: true,
            is_proton: false,
            running: false,
            protected: false,
            protect_reason: String::new(),
        };
        let executed = plan.finish(created);
        let rollback = executed
            .rollback_account()
            .expect("временный аккаунт доступен после finish");
        assert_eq!(rollback.id, "rollback-1");
        assert!(rollback.has_token);

        let mut data = ModuleData::default();
        data.owned.push("old-owned".to_owned());
        let before = data.owned.clone();
        let result = executed.commit_to_data(&mut data, 1);
        assert_eq!(result.tunnel_id, "t-rollback");
        assert!(data.owned.contains(&"old-owned".to_owned()));
        assert_ne!(data.owned, before);
    }

    #[tokio::test]
    async fn finding4_legacy_and_custom_relay_origin_fail_closed() {
        // 1. Pre-final3 данные (без tokenOrigin и без relayBase) загружаются как TokenOrigin::Unknown
        //    и НИКОГДА не отправляют токен на официальные хосты Cloudflare.
        let legacy_bytes = legacy_disk_json_without_origin("legacy-1", "tok-legacy-secret", [9u8; 32]);
        let legacy_data = decode_module_data(&legacy_bytes).expect("decode legacy");
        let legacy_acct = legacy_data.account.as_ref().expect("legacy account");
        assert_eq!(legacy_acct.token_origin, TokenOrigin::Unknown);
        assert_eq!(
            legacy_acct.to_public().token_origin,
            super::super::PublicTokenOrigin::Unknown
        );
        assert!(bases_for_origin(&legacy_acct.token_origin, false).is_err());

        let zero_http = FakeWarpHttp::new(|call| {
            panic!("токен устаревшего аккаунта не должен уходить по сети: {call:?}");
        });

        // Лицензия fail closed (0 HTTP-вызовов).
        let lic_err = prepare_set_license_with(&zero_http, &legacy_data, "PAID-KEY")
            .await
            .expect_err("неизвестный origin обязан отказать fail closed");
        assert_eq!(lic_err.code(), "freevpn.conflict");
        assert!(zero_http.calls().is_empty());

        // Снятие лицензии (пустая строка) — чисто локальное, без сети.
        let (_, cleared) = prepare_set_license_with(&zero_http, &legacy_data, "")
            .await
            .expect("локальный сброс лицензии без сети");
        assert!(!cleared.warp_plus);
        assert!(zero_http.calls().is_empty());

        // delete_registration fail closed; retire_account пропускает сеть без утечки токена.
        assert!(delete_registration_with(&zero_http, legacy_acct).await.is_err());
        retire_account_with(&zero_http, legacy_acct)
            .await
            .expect("best-effort retire пропускает unknown origin");
        assert!(zero_http.calls().is_empty());

        // force=true на legacy-аккаунте НЕ ротирует старый токен и НЕ возвращает его в retired_account.
        let re_reg = FakeWarpHttp::new(|call| {
            assert_eq!(call.method, "POST");
            assert_eq!(call.url, format!("{API_BASE_PRIMARY}/reg"));
            assert!(
                !call.headers.contains_key("authorization"),
                "старый токен не должен отправляться"
            );
            Ok((
                200,
                BTreeMap::new(),
                json!({
                    "id": "fresh-official-1",
                    "token": "tok-fresh-official",
                    "warp_enabled": true,
                    "account": {"account_type": "free", "warp_plus": false},
                    "config": {
                        "peers": [{"public_key": WARP_PEER_PUBLIC_KEY}],
                        "interface": {"addresses": {"v4": "172.16.0.2"}}
                    }
                })
                .to_string(),
            ))
        });
        let dir = FailingDir {
            fail_list: false,
            list: Vec::new(),
        };
        let plan = register_account_with(
            &re_reg,
            &legacy_data,
            Some(&dir),
            &RegisterRequest {
                force: true,
                relay_url: String::new(),
                proxy_url: String::new(),
            },
            [11u8; 32],
            200,
        )
        .await
        .expect("перевыпуск с force=true");
        assert_eq!(plan.account.token_origin, TokenOrigin::Official);
        assert!(
            plan.retired_account.is_none(),
            "устаревший аккаунт с неизвестным происхождением не должен уходить в DELETE"
        );
        assert_eq!(re_reg.calls().len(), 1);

        // 2. Custom relay origin сохраняется на диск, восстанавливается и шлёт license/delete строго на relay.
        let mut relay_acct = sample_account("relay-origin-1", "tok-relay-origin");
        set_relay_base(&mut relay_acct, "https://relay.example.com/v0a4005/");
        assert_eq!(relay_base_of(&relay_acct), "https://relay.example.com/v0a4005");
        let relay_data = ModuleData {
            account: Some(relay_acct),
            ..ModuleData::default()
        };
        let (_, bytes) = encode_module_data(&relay_data).expect("encode");
        let text = String::from_utf8(bytes.clone()).expect("utf8");
        assert!(text.contains("\"relayBase\""), "{text}");
        let decoded = decode_module_data(&bytes).expect("decode");
        let restored = decoded.account.as_ref().expect("restored");
        assert_eq!(
            restored.token_origin,
            TokenOrigin::CustomRelay("https://relay.example.com/v0a4005".to_owned())
        );
        let (_, bytes2) = encode_module_data(&decoded).expect("reencode");
        assert_eq!(bytes2, bytes);

        let relay_http = FakeWarpHttp::new(|call| {
            assert!(
                call.url.starts_with("https://relay.example.com/v0a4005/"),
                "утечка на официальный хост: {}",
                call.url
            );
            if call.method == "PUT" {
                Ok((200, BTreeMap::new(), "{}".to_owned()))
            } else if call.method == "GET" {
                Ok((
                    200,
                    BTreeMap::new(),
                    r#"{"account_type":"unlimited","warp_plus":true,"quota":1000}"#.to_owned(),
                ))
            } else {
                Ok((204, BTreeMap::new(), String::new()))
            }
        });
        let (_, pub_card) = prepare_set_license_with(&relay_http, &decoded, "RELAY-KEY")
            .await
            .expect("лицензия через свой relay");
        assert!(pub_card.warp_plus);
        assert!(!pub_card.license_unverified);
        delete_registration_with(&relay_http, restored)
            .await
            .expect("удаление через свой relay");
        assert_eq!(relay_http.calls().len(), 3);

        // 3. Official origin сериализуется с явным tokenOrigin="official",
        //    а импортированный JSON с токеном fail-closed получает TokenOrigin::Unknown (G1).
        let (imp_priv, _) = keypair_from_secret_bytes([12u8; 32]);
        let imp_raw = format!(r#"{{"id":"imp-tok-1","token":"tok-imp","private_key":"{imp_priv}"}}"#);
        let imp_acct = parse_account_import(&imp_raw, 1).expect("import with token");
        assert!(imp_acct.has_token);
        assert_eq!(imp_acct.token_origin, TokenOrigin::Unknown);

        let official = sample_account("official-origin-1", "tok-official-origin");
        assert_eq!(official.token_origin, TokenOrigin::Official);
        let official_data = ModuleData {
            account: Some(official),
            ..ModuleData::default()
        };
        let (_, official_bytes) = encode_module_data(&official_data).expect("encode official");
        let official_text = String::from_utf8(official_bytes.clone()).expect("utf8 official");
        assert!(official_text.contains("\"tokenOrigin\": \"official\""), "{official_text}");
        assert!(!official_text.contains("\"relayBase\""), "{official_text}");
        let official_restored = decode_module_data(&official_bytes).expect("decode official");
        assert_eq!(
            official_restored.account.as_ref().unwrap().token_origin,
            TokenOrigin::Official
        );
    }

    #[tokio::test]
    async fn finding5_http_flow_empty_and_fieldless_get_confirmation_fails_closed() {
        // Пустой {} и объект без тарифных полей отклоняются как неподтверждённые.
        assert!(parse_account_meta_response("").is_err());
        assert!(parse_account_meta_response("{bad").is_err());
        assert!(parse_account_meta_response("{}").is_err());
        assert!(parse_account_meta_response(r#"{"warp_plus":true}"#).is_err());
        assert!(parse_account_meta_response(r#"{"license":"KEY"}"#).is_err());
        assert!(parse_account_meta_response("[]").is_err());
        assert!(parse_account_meta_response(r#"{"account_type":"free"}"#).is_ok());

        // Полный HTTP-поток: PUT возвращает paid-поля, но GET возвращает {} -> license_unverified=true!
        let acct = sample_account("lic-empty-get", "tok-lic-empty-get");
        let data = ModuleData {
            account: Some(acct),
            ..ModuleData::default()
        };
        let empty_get_http = FakeWarpHttp::new(|call| match call.method.as_str() {
            "PUT" => {
                assert_eq!(call.body, r#"{"license":"PAID-KEY"}"#);
                Ok((
                    200,
                    BTreeMap::new(),
                    r#"{"account_type":"limited","warp_plus":true,"quota":999999}"#.to_owned(),
                ))
            }
            "GET" => Ok((200, BTreeMap::new(), "{}".to_owned())),
            other => panic!("неожиданный метод {other}"),
        });
        let (updated, public) = prepare_set_license_with(&empty_get_http, &data, "PAID-KEY")
            .await
            .expect("PUT прошёл, GET вернул {}");
        assert_eq!(updated.license, "PAID-KEY");
        assert!(public.license_unverified);
        assert!(!public.warp_plus);
        assert!(public.account_type.is_empty());

        // Синхронный apply_license_meta тоже fail closed на None и на пустом AccountMeta::default().
        let mut sync_acct = sample_account("lic-sync", "tok-lic-sync");
        let put_paid = AccountMeta {
            account_type: "limited".to_owned(),
            warp_plus: true,
            license: String::new(),
            quota: 500,
            premium_data: 0,
        };
        super::super::apply_license_meta(&mut sync_acct, "PAID-KEY", &put_paid, None);
        assert!(sync_acct.license_unverified);
        assert!(!sync_acct.warp_plus);
        assert!(sync_acct.account_type.is_empty());

        let empty_meta = AccountMeta::default();
        super::super::apply_license_meta(&mut sync_acct, "PAID-KEY", &put_paid, Some(&empty_meta));
        assert!(sync_acct.license_unverified);
        assert!(!sync_acct.warp_plus);
        assert!(sync_acct.account_type.is_empty());
    }

    #[test]
    fn finding6_stale_collection_fails_closed_on_core_list_error_and_skips_unknown_origin() {
        let data = ModuleData {
            owned: vec!["stale-1".to_owned()],
            ..ModuleData::default()
        };
        let primary = sample_account_with_seed("primary-6", "tok-primary-6", [8u8; 32]);
        let dir = FailingDir {
            fail_list: true,
            list: Vec::new(),
        };
        let err = collect_stale_tunnels(&data, &dir, &primary)
            .expect_err("ошибка списка туннелей обязана прерывать создание");
        assert!(matches!(err, FreeVpnError::TunnelsUnavailable(_)));

        let old_official = sample_account("old-6", "tok-old-6");
        let mut old_legacy = sample_account_with_seed("old-legacy-6", "tok-legacy-6", [9u8; 32]);
        old_legacy.token_origin = TokenOrigin::Unknown;
        let data = ModuleData {
            owned: vec!["stale-1".to_owned(), "stale-2".to_owned()],
            tunnel_accounts: vec![
                TunnelAccount {
                    tunnel_mode: TargetMode::Kernel,
                    tunnel_id: "stale-1".to_owned(),
                    account: old_official,
                },
                TunnelAccount {
                    tunnel_mode: TargetMode::Kernel,
                    tunnel_id: "stale-2".to_owned(),
                    account: old_legacy,
                },
            ],
            ..ModuleData::default()
        };
        let dir = FailingDir {
            fail_list: false,
            list: Vec::new(),
        };
        let (stale, retired) =
            collect_stale_tunnels(&data, &dir, &primary).expect("список прочитан");
        assert!(stale.contains("stale-1"));
        assert!(stale.contains("stale-2"));
        assert_eq!(retired.len(), 1, "legacy unknown origin не должен уходить в DELETE");
        assert_eq!(retired[0].id, "old-6");
    }

    #[test]
    fn regression_warp_error_redacts_raw_upstream_body_and_serde_values() {
        let body_secret = "CF_RAW_SECRET_PAYLOAD_999";
        let raw_json = format!(
            r#"{{"errors":[{{"code":7001,"message":"{body_secret}"}}],"dump":"{body_secret}"}}"#
        );
        let api_err = CloudflareApiError::from_response(502, raw_json.as_bytes(), false);
        assert!(api_err.body.is_empty(), "сырое тело upstream не должно сохраняться");
        let domain = api_err.to_domain_error();
        let msg = domain.to_string();
        assert!(!msg.contains(body_secret), "утечка тела upstream: {msg}");
        assert!(msg.contains("502") && msg.contains("7001"), "{msg}");

        let raw_html = format!("<html>{body_secret}</html>");
        let plain_err = CloudflareApiError::from_response(500, raw_html.as_bytes(), false);
        let plain_msg = plain_err.to_domain_error().to_string();
        assert!(!plain_msg.contains(body_secret), "утечка HTML upstream: {plain_msg}");
        assert!(plain_msg.contains("500"), "{plain_msg}");

        let json_secret = "SERDE_VALUE_SECRET_777";
        let parse_err = parse_account_meta_response(&format!(r#"{{"account_type":"{json_secret}""#))
            .expect_err("битый JSON");
        assert!(!parse_err.body.contains(json_secret), "утечка значения в body: {:?}", parse_err);
        assert!(
            !parse_err.cf_message.contains(json_secret),
            "утечка значения в cf_message: {:?}",
            parse_err
        );
        let parse_msg = parse_err.to_domain_error().to_string();
        assert!(!parse_msg.contains(json_secret), "утечка значения в ошибке: {parse_msg}");
        assert!(parse_err.body.contains("строка"), "{:?}", parse_err);
    }

    #[test]
    fn regression_warp_account_and_config_api_route_persist_fail_closed() {
        let mut acct = sample_account("route-acc-1", "tok-route-1");
        let dns = vec!["1.1.1.1".to_owned(), "2606:4700:4700::1111".to_owned()];
        let route = FetchRoute::new("opkgtun10", &dns).expect("валидный маршрут");
        acct.api_route = Some(route.clone());

        let mut data = ModuleData::default();
        data.config.warp_api_route = Some(route.clone());
        data.account = Some(acct);

        let (_, encoded) = encode_module_data(&data).expect("encode");
        let text = String::from_utf8(encoded.clone()).expect("utf8");
        assert!(text.contains("\"warpApiRoute\""), "{text}");
        assert!(text.contains("\"apiRoute\""), "{text}");
        let decoded = decode_module_data(&encoded).expect("decode");
        assert_eq!(decoded.config.warp_api_route, Some(route.clone()));
        assert_eq!(
            decoded.account.as_ref().and_then(|a| a.api_route.clone()),
            Some(route)
        );

        // Повреждённые/неполные маршруты на диске обязаны отклоняться fail-closed (exit 78).
        for bad_json in [
            r#"{"schema":1,"config":{"warpApiRoute":{"ifname":"opkgtun10","dns":[]}}}"#,
            r#"{"schema":1,"config":{"warpApiRoute":{"ifname":"bad/if","dns":["1.1.1.1"]}}}"#,
            r#"{"schema":1,"config":{"warpApiRoute":{"ifname":"opkgtun10","dns":["0.0.0.0"]}}}"#,
            r#"{"schema":1,"config":{"warpApiRoute":{"ifname":"opkgtun10","dns":["224.0.0.1"]}}}"#,
            r#"{"schema":1,"config":{"warpApiRoute":{"ifname":"opkgtun10","dns":["1.1.1.1"],"extra":1}}}"#,
        ] {
            assert!(
                decode_module_data(bad_json.as_bytes()).is_err(),
                "повреждённый маршрут должен отклоняться: {bad_json}"
            );
        }
    }

    #[tokio::test]
    async fn regression_register_and_create_stamp_api_route_and_never_bypass_on_retire() {
        struct RoutedFakeWarpHttp {
            route: Option<(String, Vec<String>)>,
            inner: FakeWarpHttp,
        }

        impl WarpTransport for RoutedFakeWarpHttp {
            fn request(
                &self,
                method: &str,
                url: &str,
                headers: &[(&str, &str)],
                body: &str,
            ) -> Result<TransportReply, String> {
                self.inner.request(method, url, headers, body)
            }

            fn stamped_route(&self) -> Option<FetchRoute> {
                self.route
                    .as_ref()
                    .and_then(|(ifname, dns)| FetchRoute::new(ifname, dns).ok())
            }
        }

        let reg_reply = || {
            Ok((
                200,
                BTreeMap::new(),
                json!({
                    "id": "routed-acc-1",
                    "token": "tok-routed-1",
                    "warp_enabled": true,
                    "account": {"account_type": "free", "warp_plus": false},
                    "config": {
                        "peers": [{"public_key": WARP_PEER_PUBLIC_KEY}],
                        "interface": {"addresses": {"v4": "172.16.0.2"}}
                    }
                })
                .to_string(),
            ))
        };

        let routed = RoutedFakeWarpHttp {
            route: Some(("opkgtun10".to_owned(), vec!["1.1.1.1".to_owned()])),
            inner: FakeWarpHttp::new(move |_| reg_reply()),
        };
        let plan = register_account_with(
            &routed,
            &ModuleData::default(),
            None,
            &RegisterRequest::default(),
            [21u8; 32],
            500,
        )
        .await
        .expect("register");
        assert_eq!(
            plan.account.api_route,
            Some(FetchRoute::new("opkgtun10", &["1.1.1.1".to_owned()]).unwrap())
        );

        let data = ModuleData {
            account: Some(plan.account.clone()),
            ..ModuleData::default()
        };
        let dir = FailingDir {
            fail_list: false,
            list: Vec::new(),
        };
        let req = ApplyRequest {
            action: "create".to_owned(),
            mode: TargetMode::Kernel,
            target_id: String::new(),
            name: "WARP".to_owned(),
            colo: String::new(),
            endpoint: "162.159.192.1:2408".to_owned(),
            address_v4: String::new(),
            protocol: "awg".to_owned(),
            awg: None,
            enable_autopilot: false,
            filters: None,
            reuse_account: false,
        };
        let create_plan = prepare_create_new_account_with(
            &routed,
            &data,
            &dir,
            &req,
            CreateContext {
                active_scan_key: None,
                new_secret_bytes: [22u8; 32],
                salt: 1,
                now_unix: 501,
            },
        )
        .await
        .expect("create plan");
        assert_eq!(
            create_plan.tunnel_account.api_route,
            Some(FetchRoute::new("opkgtun10", &["1.1.1.1".to_owned()]).unwrap())
        );
    }
}
