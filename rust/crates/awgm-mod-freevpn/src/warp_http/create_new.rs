//! Отдельная учётная запись для нового туннеля.

use super::*;

/// Единый откат `pendingCreate`: при временной регистрации сначала выполняет `DELETE /reg/{id}`
/// (оставляя `pendingCreate` на диске на время сетевого запроса), затем под `op_lock` (если задан)
/// либо очищает `pendingCreate`, либо при неудаче `DELETE` и `move_to_retire_on_fail` переносит
/// токен в `pendingRetire`. Возвращает `true`, если в `pendingRetire` добавлена запись.
pub(crate) async fn rollback_and_clear_pending_create(
    fetch: &FetchClient,
    store: &StoreHandle<ModuleData>,
    account: Option<&WarpAccount>,
    route: Option<(String, Vec<String>)>,
    move_to_retire_on_fail: bool,
    op_lock: Option<&tokio::sync::Mutex<()>>,
) -> bool {
    let retired = match account {
        Some(acct) if acct.can_retire_remotely() => {
            retire_account_confirmed(
                fetch,
                acct,
                route,
                "временная регистрация WARP не снята удалённо",
            )
            .await
        }
        _ => true,
    };
    if retired {
        let _guard = match op_lock {
            Some(lock) => Some(lock.lock().await),
            None => None,
        };
        if let Err(ce) = update_store(store, |d| {
            d.pending_create = None;
            Ok(())
        })
        .await
        {
            log::warn(format_args!("не удалось очистить pendingCreate: {ce}"));
        }
        false
    } else if move_to_retire_on_fail {
        let _guard = match op_lock {
            Some(lock) => Some(lock.lock().await),
            None => None,
        };
        match update_store(store, |d| {
            if let Some(p) = d.pending_create.take()
                && p.temp_created
            {
                return Ok(d.push_pending_retire(p.account));
            }
            Ok(false)
        })
        .await
        {
            Ok(queued) => queued,
            Err(ce) => {
                log::warn(format_args!(
                    "не удалось перенести неснятую регистрацию WARP в pendingRetire: {ce}"
                ));
                false
            }
        }
    } else {
        false
    }
}

/// Подготавливает создание нового WARP-туннеля с отдельной регистрацией (`reuseAccount=false`).
/// Регистрация записывается в `pending_create` на диск сразу после ответа Cloudflare `POST /reg`.
pub async fn prepare_create_new_account(
    fetch: &FetchClient,
    store: &StoreHandle<ModuleData>,
    params: CreateNewParams<'_>,
) -> Result<WarpCreatePlan, FreeVpnError> {
    match prepare_create_new_account_with_options(fetch, store, params, "", None, false, None)
        .await?
    {
        Some(plan) => Ok(plan),
        None => Err(CloudflareApiError::from_fetch_error(FetchError::Cancelled).to_domain_error()),
    }
}

/// Единая подготовка выделенной регистрации для `/apply` и стадии `create` операции «Получить WARP»:
/// - записывает регистрацию с подобранным `addressV4` в `pendingCreate` сразу после `POST /reg`
///   (до `PATCH` и переноса лицензии);
/// - поддерживает пользовательский `relay_url` и отмену через `cancel_rx` до `POST /tunnels`;
/// - при отмене или ошибке валидации отзывает временный аккаунт (`DELETE`, при сбое сохраняет токен на диске).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn prepare_create_new_account_with_options(
    fetch: &FetchClient,
    store: &StoreHandle<ModuleData>,
    params: CreateNewParams<'_>,
    relay_url: &str,
    cancel_rx: Option<&watch::Receiver<bool>>,
    move_to_retire_on_fail: bool,
    op_lock: Option<&tokio::sync::Mutex<()>>,
) -> Result<Option<WarpCreatePlan>, FreeVpnError> {
    let req = params.req;
    warp::valid_endpoint(&req.endpoint)?;
    if req.action != "create" {
        return Err(FreeVpnError::InvalidInput(
            "ожидается action=\"create\"".to_owned(),
        ));
    }
    let relay_base = warp::normalize_relay_base_url(relay_url)?;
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
    let name = warp::resolve_create_name(&req.name, &req.colo, params.tunnels);

    if cancel_rx.is_some_and(|c| *c.borrow()) {
        return Ok(None);
    }

    let draft = DraftParams {
        relay_base: &relay_base,
        secret: params.secret,
        now_unix: params.now_unix,
        route: params.route,
        address_v4: address_v4.clone(),
        donor: Some(&primary),
        cancel_rx,
        move_to_retire_on_fail,
        op_lock,
    };
    let Some((tunnel_account, warnings)) = register_draft(fetch, store, draft).await? else {
        return Ok(None);
    };
    Ok(Some(WarpCreatePlan {
        mode: req.mode,
        name,
        address_v4,
        protocol,
        awg,
        endpoint: req.endpoint.trim().to_owned(),
        tunnel_account,
        account_reused: false,
        warnings,
        temp_created: true,
    }))
}
