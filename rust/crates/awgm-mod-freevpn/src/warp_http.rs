//! Единый асинхронный HTTP-путь Cloudflare WARP поверх [`crate::fetch::FetchClient`].
//!
//! Реализует контракт Go-клиента (`internal/warpscout/account.go` и `service.go`):
//! переход на запасной хост `api.cloudflareclient.com` при сетевых ошибках, TLS, 403, 429, 5xx
//! (в том числе при новой регистрации и создании туннеля), запрет передачи токена на
//! пользовательский relay, двухфазную привязку лицензии `PUT` + `GET /account`,
//! откат незавершённой регистрации `DELETE /reg/{id}` и поддержку импортированных аккаунтов с токеном.

use std::collections::BTreeMap;
use std::future::Future;
use std::io::Read;
use std::pin::Pin;

use serde_json::json;

use crate::data::ModuleData;
use crate::error::FreeVpnError;
use crate::fetch::{FetchClient, FetchError, FetchRequest, FetchRoute};
use crate::warp::{
    self, API_BASE_ALT, API_BASE_PRIMARY, AccountMeta, ApplyRequest, CloudflareApiError,
    ConfOptions, DEFAULT_MTU, DEFAULT_TUNNEL_IPV4, LicenseWarning, Protocol, PublicWarpAccount,
    RegisterRequest, TargetMode, TokenOrigin, TunnelDirectory, WarpAccount, WarpCreatePlan,
};

const CF_CLIENT_VERSION: &str = "a-6.11-2223";
const CF_USER_AGENT: &str = "okhttp/3.12.1";

pub type TransportReply = (u16, BTreeMap<String, String>, String);
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Асинхронный HTTPS-транспорт для операций Cloudflare WARP.
/// В бою вызывает [`FetchClient::request`] (`tokio::process` + `select!`);
/// в тестах позволяет проверять полный рабочий путь без сети.
pub trait WarpTransport: Send + Sync {
    fn request<'a>(
        &'a self,
        method: &'a str,
        url: &'a str,
        headers: &'a [(&'a str, &'a str)],
        body: &'a str,
    ) -> BoxFuture<'a, Result<TransportReply, FetchError>>;

    fn stamped_route(&self) -> Option<FetchRoute> {
        None
    }
}

/// Боевой транспорт поверх `awgm-fetch request`.
pub struct FetchWarpTransport {
    fetch: FetchClient,
    route: Option<(String, Vec<String>)>,
}

impl FetchWarpTransport {
    pub fn new(fetch: FetchClient, route: Option<(String, Vec<String>)>) -> Self {
        Self { fetch, route }
    }
}

impl WarpTransport for FetchWarpTransport {
    fn request<'a>(
        &'a self,
        method: &'a str,
        url: &'a str,
        headers: &'a [(&'a str, &'a str)],
        body: &'a str,
    ) -> BoxFuture<'a, Result<TransportReply, FetchError>> {
        Box::pin(async move {
            self.fetch
                .request(FetchRequest {
                    method,
                    url,
                    headers,
                    body,
                    route: self.route.as_ref(),
                    timeout_sec: None,
                    max_bytes: None,
                })
                .await
        })
    }

    fn stamped_route(&self) -> Option<FetchRoute> {
        self.route
            .as_ref()
            .and_then(|(ifname, dns)| FetchRoute::new(ifname, dns).ok())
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

fn is_official_base(base: &str) -> bool {
    let base = base.trim().trim_end_matches('/');
    base == API_BASE_PRIMARY.trim_end_matches('/') || base == API_BASE_ALT.trim_end_matches('/')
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
    transport: &dyn WarpTransport,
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
    let mut headers: Vec<(&str, &str)> = vec![
        ("CF-Client-Version", CF_CLIENT_VERSION),
        ("User-Agent", CF_USER_AGENT),
        ("Accept", "application/json"),
    ];
    if body_json.is_some() {
        headers.push(("Content-Type", "application/json"));
    }
    if let Some(ref auth_val) = auth {
        headers.push(("Authorization", auth_val.as_str()));
    }
    let (status, _headers, body) = transport
        .request(method, &url, &headers, body_json.unwrap_or(""))
        .await
        .map_err(CloudflareApiError::from_fetch_error)?;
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
    transport: &dyn WarpTransport,
    method: &str,
    path: &str,
    token: &str,
    body_json: Option<&str>,
    origin: &TokenOrigin,
    is_license_request: bool,
) -> Result<String, CloudflareApiError> {
    let bases = bases_for_origin(origin)?;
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
        CloudflareApiError::Transport {
            message: "нет доступного адреса Cloudflare API".to_owned(),
            retryable: false,
        }
    }))
}

async fn rollback_failed_registration(
    transport: &dyn WarpTransport,
    base: &str,
    id: &str,
    token: &str,
) {
    let path = format!("/reg/{id}");
    if let Err(err) = api_request_once(transport, "DELETE", base, &path, token, None, false).await {
        crate::log::warn(format_args!(
            "незавершённая регистрация WARP не снята удалённо: {}",
            err.short_reason()
        ));
    }
}

async fn register_new_on_base(
    transport: &dyn WarpTransport,
    base: &str,
    pub_key: &str,
    priv_key: &str,
    now_unix: i64,
) -> Result<WarpAccount, CloudflareApiError> {
    let body = json!({"key": pub_key}).to_string();
    let reg_body = api_request_once(transport, "POST", base, "/reg", "", Some(&body), false).await?;
    let (id, token, warp_enabled) = warp::registration_status(reg_body.as_bytes())
        .map_err(|e| CloudflareApiError::Parse(e.to_string()))?;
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
    match warp::parse_registration_response_with_patch(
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
            Err(CloudflareApiError::Parse(err.to_string()))
        }
    }
}

async fn rotate_key_on_base(
    transport: &dyn WarpTransport,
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
    warp::parse_rotation_account_response(
        resp.as_bytes(),
        existing,
        new_priv_key,
        new_pub_key,
        now_unix,
    )
    .map_err(|e| CloudflareApiError::Parse(e.to_string()))
}

/// Новая регистрация с переходом на запасной хост при ошибке сети, TLS, 403, 429, 5xx (п. 5).
async fn register_new_with_fallback(
    transport: &dyn WarpTransport,
    relay_base: &str,
    pub_key: &str,
    priv_key: &str,
    now_unix: i64,
) -> Result<WarpAccount, CloudflareApiError> {
    let bases = bases_for_request_relay(relay_base);
    let mut first_err = None;
    for (idx, base) in bases.iter().enumerate() {
        match register_new_on_base(transport, base, pub_key, priv_key, now_unix).await {
            Ok(account) => return Ok(account),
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
    }))
}

/// Полный цикл регистрации / ротации с переходом на запасной хост Cloudflare (п. 5).
async fn register_flow_with_fallback(
    transport: &dyn WarpTransport,
    relay_base: &str,
    existing: Option<&WarpAccount>,
    pub_key: &str,
    priv_key: &str,
    now_unix: i64,
) -> Result<(WarpAccount, bool, bool), CloudflareApiError> {
    let use_custom_relay = !relay_base.trim().is_empty();
    let can_rotate = !use_custom_relay
        && existing.is_some_and(|e| {
            e.token_origin.is_official()
                && e.has_token
                && !e.id.is_empty()
                && !e.token.is_empty()
        });
    let bases = bases_for_request_relay(relay_base);
    let mut first_err = None;
    for (idx, base) in bases.iter().enumerate() {
        let attempt = if can_rotate
            && let Some(existing) = existing
        {
            match rotate_key_on_base(transport, base, existing, pub_key, priv_key, now_unix).await {
                Ok(account) => Ok((account, false, false)),
                Err(err) if err.is_not_found() => {
                    register_new_on_base(transport, base, pub_key, priv_key, now_unix)
                        .await
                        .map(|fresh| (fresh, true, true))
                }
                Err(err) => Err(err),
            }
        } else {
            register_new_on_base(transport, base, pub_key, priv_key, now_unix)
                .await
                .map(|fresh| (fresh, false, true))
        };
        match attempt {
            Ok(res) => return Ok(res),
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
    }))
}

fn parse_put_license_response(body: &str) -> AccountMeta {
    if body.trim().is_empty() {
        return AccountMeta::default();
    }
    serde_json::from_str::<AccountMeta>(body).unwrap_or_default()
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
    transport: &dyn WarpTransport,
    base: &str,
    account: &WarpAccount,
    license: &str,
) -> Result<AccountMeta, CloudflareApiError> {
    let license = license.trim();
    if license.is_empty() {
        return Err(CloudflareApiError::from_response(
            400,
            b"empty license",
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
    transport: &dyn WarpTransport,
    base: &str,
    account: &WarpAccount,
) -> Result<AccountMeta, CloudflareApiError> {
    let path = format!("/reg/{}/account", account.id);
    let body = api_request_once(transport, "GET", base, &path, &account.token, None, false).await?;
    parse_account_meta_response(&body)
}

async fn apply_license_with(
    transport: &dyn WarpTransport,
    account: &WarpAccount,
    license: &str,
    origin: &TokenOrigin,
) -> Result<LicenseOutcome, CloudflareApiError> {
    let bases = bases_for_origin(origin)?;
    let mut first_err = None;
    let mut success: Option<(usize, AccountMeta, Result<AccountMeta, CloudflareApiError>)> = None;
    for (idx, base) in bases.iter().enumerate() {
        let put_res = put_license_on_base(transport, base, account, license).await;
        match put_res {
            Ok(put_meta) => {
                let get_res = get_account_meta_on_base(transport, base, account).await;
                success = Some((idx, put_meta, get_res));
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
    let (put_idx, put_meta, get_result) = success.ok_or_else(|| {
        first_err.take().unwrap_or_else(|| CloudflareApiError::Transport {
            message: "нет доступного адреса Cloudflare API".to_owned(),
            retryable: false,
        })
    })?;
    let get_meta = match get_result {
        Ok(meta) => Some(meta),
        Err(err) if err.should_retry_fallback() => {
            let mut verified = None;
            for (idx, base) in bases.iter().enumerate() {
                if idx == put_idx {
                    continue;
                }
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
    transport: &dyn WarpTransport,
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

/// Снимает регистрацию лучшим усилием только для аккаунта с токеном и известным `TokenOrigin`.
pub async fn retire_account_with(
    transport: &dyn WarpTransport,
    account: &WarpAccount,
) -> Result<(), CloudflareApiError> {
    if !account.can_retire_remotely() {
        return Ok(());
    }
    delete_registration_with(transport, account).await
}

pub async fn retire_account(
    fetch: &FetchClient,
    account: &WarpAccount,
    route: Option<(String, Vec<String>)>,
) -> Result<(), CloudflareApiError> {
    let effective = route.or_else(|| account.api_route.as_ref().map(FetchRoute::to_tuple));
    let transport = FetchWarpTransport::new(fetch.clone(), effective);
    retire_account_with(&transport, account).await
}

fn stamp_account_route(account: &mut WarpAccount, transport: &dyn WarpTransport) {
    if let Some(route) = transport.stamped_route() {
        account.api_route = Some(route);
    }
}

/// Регистрация или перевыпуск основного слота WARP (единый асинхронный рабочий путь).
pub async fn register_account_with(
    transport: &dyn WarpTransport,
    data: &ModuleData,
    tunnels: Option<&(dyn TunnelDirectory + Sync)>,
    req: &RegisterRequest,
    new_secret_bytes: [u8; 32],
    now_unix: i64,
) -> Result<RegisterPlan, FreeVpnError> {
    let relay_base = warp::normalize_relay_base_url(&req.relay_url)?;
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
        let owners = warp::key_owners_in_list(&keys, &data.tunnel_accounts, &existing.public_key);
        if let Some(owner) = owners.first() {
            return Err(FreeVpnError::KeyInUse(format!(
                "ключ текущего аккаунта используется туннелем {:?}",
                owner.name
            )));
        }
    }

    let (priv_b64, pub_b64) = warp::keypair_from_secret_bytes(new_secret_bytes);
    let use_custom_relay = !relay_base.is_empty();
    if use_custom_relay && warp::should_carry_license(old.as_ref()) {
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

    if let Some(existing) = &old
        && existing.id != next.id
        && warp::should_carry_license(Some(existing))
    {
        let origin = next.token_origin.clone();
        let outcome = match apply_license_with(transport, &next, &existing.license, &origin).await {
            Ok(outcome) => outcome,
            Err(err) => {
                let _ = delete_registration_with(transport, &next).await;
                return Err(err.to_domain_error());
            }
        };
        warp::apply_license_meta(
            &mut next,
            &existing.license,
            &outcome.put_meta,
            outcome.get_meta.as_ref(),
        );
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
        existing.can_retire_remotely() && existing.id != public.id && !old_not_found
    });
    Ok(RegisterPlan {
        account: next,
        public,
        retired_account,
        fresh_created,
    })
}

pub async fn register_account(
    fetch: &FetchClient,
    data: &ModuleData,
    tunnels: Option<&(dyn TunnelDirectory + Sync)>,
    req: &RegisterRequest,
    new_secret_bytes: [u8; 32],
    now_unix: i64,
    route: Option<(String, Vec<String>)>,
) -> Result<RegisterPlan, FreeVpnError> {
    let transport = FetchWarpTransport::new(fetch.clone(), route);
    register_account_with(&transport, data, tunnels, req, new_secret_bytes, now_unix).await
}

/// Двухфазная привязка или локальный сброс лицензии WARP+ (включая импортированный аккаунт с токеном — п. 7).
pub async fn prepare_set_license_with(
    transport: &dyn WarpTransport,
    data: &ModuleData,
    raw_license: &str,
) -> Result<(WarpAccount, PublicWarpAccount), FreeVpnError> {
    let license = raw_license.trim();
    if warp::has_control_bytes(license) {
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
                "происхождение токена WARP не зафиксировано — перевыпустите аккаунт".to_owned(),
            ));
        }
        let origin = acct.token_origin.clone();
        let outcome = apply_license_with(transport, &acct, license, &origin)
            .await
            .map_err(|e| e.to_domain_error())?;
        warp::apply_license_meta(
            &mut acct,
            license,
            &outcome.put_meta,
            outcome.get_meta.as_ref(),
        );
    }
    let public = acct.to_public();
    Ok((acct, public))
}

pub async fn prepare_set_license(
    fetch: &FetchClient,
    data: &ModuleData,
    raw_license: &str,
    route: Option<(String, Vec<String>)>,
) -> Result<(WarpAccount, PublicWarpAccount), FreeVpnError> {
    let transport = FetchWarpTransport::new(fetch.clone(), route);
    prepare_set_license_with(&transport, data, raw_license).await
}

/// Подготавливает создание нового WARP-туннеля с отдельной регистрацией (`reuseAccount=false`).
pub async fn prepare_create_new_account_with(
    transport: &dyn WarpTransport,
    data: &ModuleData,
    tunnels: &(dyn TunnelDirectory + Sync),
    req: &ApplyRequest,
    new_secret_bytes: [u8; 32],
    now_unix: i64,
) -> Result<WarpCreatePlan, FreeVpnError> {
    warp::valid_endpoint(&req.endpoint)?;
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
    let awg = warp::resolve_awg_for_conf(&data.config.awg, req.awg.as_ref(), protocol)?;
    let mut name = if req.name.trim().is_empty() {
        "WARP".to_owned()
    } else {
        req.name.trim().to_owned()
    };
    if data.config.auto_rename
        && !req.colo.trim().is_empty()
        && let Some(derived) = warp::derive_warp_tunnel_name(&name, &req.colo)
    {
        name = derived;
    }
    let addr_v4 = if req.address_v4.trim().is_empty() {
        primary.address_v4.clone()
    } else {
        warp::normalize_tunnel_ipv4(&req.address_v4)?
    };
    let (stale_tunnel_ids, retired_accounts) = warp::collect_stale_tunnels(data, tunnels, &primary)?;

    let (priv_b64, pub_b64) = warp::keypair_from_secret_bytes(new_secret_bytes);
    let mut fresh = register_new_with_fallback(transport, "", &pub_b64, &priv_b64, now_unix)
        .await
        .map_err(|e| e.to_domain_error())?;

    let mut warnings = Vec::new();
    if warp::should_carry_license(Some(&primary)) {
        let fresh_origin = fresh.token_origin.clone();
        match apply_license_with(transport, &fresh, &primary.license, &fresh_origin).await {
            Err(err) => warnings.push(err.license_warning()),
            Ok(outcome) => {
                warp::apply_license_meta(
                    &mut fresh,
                    &primary.license,
                    &outcome.put_meta,
                    outcome.get_meta.as_ref(),
                );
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

    let mut clean_fresh = match warp::validate_account_for_conf(&fresh) {
        Ok(clean) => clean,
        Err(err) => {
            if fresh.can_retire_remotely() {
                let _ = delete_registration_with(transport, &fresh).await;
            }
            return Err(err);
        }
    };
    stamp_account_route(&mut clean_fresh, transport);
    let mut conf_acct = clean_fresh.clone();
    conf_acct.address_v4 = addr_v4;
    let conf = warp::build_conf_with_options(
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
        stale_tunnel_ids,
        retired_accounts,
        temp_created: true,
    })
}

pub async fn prepare_create_new_account(
    fetch: &FetchClient,
    data: &ModuleData,
    tunnels: &(dyn TunnelDirectory + Sync),
    req: &ApplyRequest,
    new_secret_bytes: [u8; 32],
    now_unix: i64,
    route: Option<(String, Vec<String>)>,
) -> Result<WarpCreatePlan, FreeVpnError> {
    let transport = FetchWarpTransport::new(fetch.clone(), route);
    prepare_create_new_account_with(&transport, data, tunnels, req, new_secret_bytes, now_unix)
        .await
}

pub async fn rollback_create_plan(
    fetch: &FetchClient,
    plan: &WarpCreatePlan,
    route: Option<(String, Vec<String>)>,
) {
    if plan.temp_created
        && plan.tunnel_account.can_retire_remotely()
        && let Err(err) = retire_account(fetch, &plan.tunnel_account, route).await
    {
        crate::log::warn(format_args!(
            "временная регистрация WARP не снята удалённо: {}",
            err.short_reason()
        ));
    }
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
