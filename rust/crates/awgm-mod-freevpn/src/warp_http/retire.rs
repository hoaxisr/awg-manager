//! Снятие регистрации: прежней и неудавшейся.

use super::*;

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
pub(super) async fn cleanup_failed_new_registration(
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
