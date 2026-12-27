//! Регистрация устройства WARP и запись учётной записи по мере ответа.

use super::*;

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
        PersistTarget::PendingTunnel { custom_ipv4 } => {
            if let Some(v4) = custom_ipv4 {
                account.address_v4 = v4.clone();
            }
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

pub(super) struct NewRegInput<'a> {
    pub(super) bases: &'a [String],
    pub(super) secret: [u8; 32],
    pub(super) now_unix: i64,
    pub(super) route: Option<&'a (String, Vec<String>)>,
    pub(super) target: PersistTarget,
}

pub(super) async fn register_new_persisted(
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

/// Единая регистрация слота (`account` или `scanAccount`) через долговечный черновик
/// `pendingRegister`: запись на диск сразу после `POST /reg` (до `PATCH`), при отказе —
/// атомарный перенос неснятых токенов в `pendingRetire` без потери и без лишних `DELETE`.
pub(crate) async fn register_persisted_slot(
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
            if (wrote_disk || !abandoned.is_empty())
                && let Err(ce) = update_store(store, move |d| {
                    if wrote_disk {
                        d.pending_register = None;
                    }
                    for acct in abandoned {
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
            return Err(err);
        }
    };
    match warp::validate_account_for_conf(&fresh) {
        Ok(clean) => Ok(clean),
        Err(err) => {
            let retired = retire_account_confirmed(
                fetch,
                &fresh,
                route,
                "регистрация WARP не снята удалённо",
            )
            .await;
            if let Err(ce) = update_store(store, move |d| {
                d.pending_register = None;
                if !retired {
                    d.push_pending_retire(fresh);
                }
                Ok(())
            })
            .await
            {
                log::warn(format_args!(
                    "не удалось очистить черновик регистрации WARP: {ce}"
                ));
            }
            Err(err)
        }
    }
}
