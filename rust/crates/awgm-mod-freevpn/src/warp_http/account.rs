//! Регистрация основной учётной записи.

use super::*;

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
