//! Лицензия WARP+: привязка и проверка.

use super::*;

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

pub(super) async fn verify_license_meta(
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

pub(super) async fn put_license_with_fallback(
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
