//! Учётная запись прогона: найти или зарегистрировать, снять отменённую.

use super::*;

/// Снимает незакоммиченную регистрацию `pendingRegister` (оставляя её на диске на время `DELETE`),
/// затем под `op_lock` атомарно очищает `pendingRegister` и при неудаче `DELETE` переносит токен
/// в `pendingRetire`, пробуждая `retire_worker`.
pub(crate) async fn retire_pending_register_and_clear(
    st: &St,
    acct: &WarpAccount,
    route: Option<(String, Vec<String>)>,
    label: &str,
) {
    let retired = if acct.can_retire_remotely() {
        let context = format!("{label} не снята удалённо");
        warp_http::retire_account_confirmed(&st.fetch, acct, route.clone(), &context).await
    } else {
        true
    };
    let id_match = acct.id.clone();
    let to_queue = acct.clone();
    let queued = {
        let _op_lock = st.op_lock.lock().await;
        st.update(move |d| {
            if d.pending_register
                .as_ref()
                .is_some_and(|p| p.id == id_match)
            {
                d.pending_register = None;
            }
            if !retired {
                return Ok(d.push_pending_retire(to_queue));
            }
            Ok(false)
        })
        .await
    };
    match queued {
        Ok(true) => st.wake_retire(route),
        Ok(false) => {}
        Err(e) => log::warn(format_args!(
            "{label} не удалось обновить pendingRegister/pendingRetire: {e}"
        )),
    }
}

/// Ожидает завершения координируемой фоновой регистрации, немедленно выходя при отмене.
pub(crate) async fn await_in_flight_reg(
    mut rx: InFlightRegRx,
    mut cancel_rx: Option<&mut watch::Receiver<bool>>,
) -> Result<Option<WarpAccount>, FreeVpnError> {
    let closed_err = || {
        FreeVpnError::Upstream("фоновая задача регистрации завершилась без результата".to_owned())
    };
    loop {
        if let Some(res) = rx.borrow().clone() {
            return res.map(Some);
        }
        match cancel_rx.as_mut() {
            Some(cancel) => {
                if *cancel.borrow() {
                    return Ok(None);
                }
                tokio::select! {
                    biased;
                    changed = cancel.changed() => {
                        if changed.is_err() || *cancel.borrow() {
                            return Ok(None);
                        }
                    }
                    waited = rx.changed() => {
                        if let Some(res) = rx.borrow().clone() {
                            return res.map(Some);
                        }
                        if waited.is_err() {
                            return Err(closed_err());
                        }
                    }
                }
            }
            None => {
                if rx.changed().await.is_err() {
                    return Err(closed_err());
                }
            }
        }
    }
}

/// Вычищает известные секреты аккаунтов из произвольного текста ошибки/предупреждения.
fn redact_data_secrets(raw: &str, data: &ModuleData) -> String {
    let mut secrets: Vec<&str> = Vec::new();
    for acct in [data.account.as_ref(), data.scan_account.as_ref()]
        .into_iter()
        .flatten()
    {
        secrets.extend([
            acct.private_key.as_str(),
            acct.token.as_str(),
            acct.license.as_str(),
        ]);
    }
    if let Some(p) = &data.proton {
        secrets.extend([
            p.secrets.private_key.as_str(),
            p.secrets.uid.as_str(),
            p.secrets.access_token.as_str(),
            p.secrets.refresh_token.as_str(),
        ]);
    }
    redact_secrets_list(raw, &secrets)
}

enum ScanSlotSave {
    Stored,
    Existing(Box<WarpAccount>),
    NoPrimary,
}

/// Выбирает готовый свободный аккаунт или регистрирует отдельную запись `scan_account`
/// вне `op_lock` через координируемую отслеживаемую фоновую задачу: при отмене и немедленном
/// повторном запуске вторая операция присоединяется к идущей регистрации либо под замком видит
/// уже записанный на диск `scan_account` без дублей и утечек.
#[allow(clippy::too_many_arguments)]
// Общая точка разрешения слота сканера для scan, find-junk и «Получить WARP» без дублирования.
pub(crate) async fn resolve_or_register_scan_account_cancellable(
    runtime: &ScannerRuntime,
    st: &St,
    data: &ModuleData,
    snapshot: &SnapshotDir,
    outer_warp: Option<&TunnelRef>,
    explicit_api_route: Option<(String, Vec<String>)>,
    cancel_rx: Option<&mut watch::Receiver<bool>>,
    now_unix: i64,
    op_label: &str,
    may_interrupt: bool,
) -> Result<Option<WarpAccount>, FreeVpnError> {
    match plan_scan_account_for_route(data, snapshot.tunnels(), outer_warp)? {
        ScanAccountPlan::Ready(acct) => Ok(Some(acct)),
        ScanAccountPlan::NeedDedicated {
            avoid_pub_key,
            fallback_interrupt,
        } => {
            if cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
                return Ok(None);
            }
            // Долгому поиску ключ туннеля не отдаётся: связь встала бы на всё его время (B89).
            let fallback_interrupt = fallback_interrupt.filter(|_| may_interrupt);
            let api_route = api::effective_route(explicit_api_route, &data.config.warp_api_route);
            let st_check = st.clone();
            let st_bg = st.clone();
            let used_ipv4 = snapshot.used_ipv4().to_vec();
            let primary_ip = data
                .account
                .as_ref()
                .map(|a| a.address_v4.clone())
                .unwrap_or_default();
            let avoid_bg = avoid_pub_key.clone();
            let outer_names_bg: Vec<String> = outer_warp
                .map(|o| vec![o.name.clone()])
                .unwrap_or_default();
            let rx = runtime.start_or_join_registration(
                InFlightRegKind::Scan,
                move || {
                    st_check.data().scan_account.filter(|a| {
                        !a.private_key.trim().is_empty() && !a.public_key.trim().is_empty()
                    })
                },
                move || async move {
                    if !st_bg.fetch.is_available() {
                        return Err(FreeVpnError::Upstream(
                            "сетевой загрузчик недоступен для регистрации отдельной записи сканера"
                                .to_owned(),
                        ));
                    }
                    let secret = warp_http::random_secret_bytes()?;
                    let reg_res = warp_http::register_persisted_slot(
                        &st_bg.fetch,
                        &st_bg.store,
                        "",
                        secret,
                        now_unix,
                        api_route.clone(),
                    )
                    .await;
                    if !st_bg.data().pending_retire.is_empty() {
                        st_bg.wake_retire(api_route.clone());
                    }
                    let mut fresh = reg_res?;
                    if !avoid_bg.is_empty() && fresh.public_key.trim() == avoid_bg {
                        retire_pending_register_and_clear(
                            &st_bg,
                            &fresh,
                            api_route,
                            "запись сканера WARP (совпадение ключа)",
                        )
                        .await;
                        return Err(FreeVpnError::KeyInUse {
                            message: "ключ новой учётной записи совпал с ключом внешнего туннеля"
                                .to_owned(),
                            tunnels: outer_names_bg,
                        });
                    }
                    fresh.address_v4 =
                        pick_non_colliding_ipv4("172.16.0.3", &used_ipv4, &[&primary_ip]);
                    let to_store = fresh.clone();
                    let save_res = {
                        let _op_lock = st_bg.op_lock.lock().await;
                        st_bg
                            .update(move |d| {
                                if d.account.is_none() {
                                    return Ok(ScanSlotSave::NoPrimary);
                                }
                                if let Some(existing) = &d.scan_account {
                                    return Ok(ScanSlotSave::Existing(Box::new(existing.clone())));
                                }
                                d.pending_register = None;
                                d.scan_account = Some(to_store);
                                Ok(ScanSlotSave::Stored)
                            })
                            .await
                    };
                    match save_res {
                        Ok(ScanSlotSave::Stored) => {
                            log::info("зарегистрирована отдельная учётная запись WARP для сканера");
                            Ok(fresh)
                        }
                        Ok(ScanSlotSave::Existing(existing)) => {
                            retire_pending_register_and_clear(
                                &st_bg,
                                &fresh,
                                api_route,
                                "дублирующая запись сканера WARP",
                            )
                            .await;
                            Ok(*existing)
                        }
                        Ok(ScanSlotSave::NoPrimary) => {
                            retire_pending_register_and_clear(
                                &st_bg,
                                &fresh,
                                api_route,
                                "несохранённая запись сканера WARP",
                            )
                            .await;
                            Err(FreeVpnError::NoAccount(
                                "учётная запись WARP удалена во время подготовки скана".to_owned(),
                            ))
                        }
                        Err(err) => {
                            retire_pending_register_and_clear(
                                &st_bg,
                                &fresh,
                                api_route,
                                "несохранённая запись сканера WARP",
                            )
                            .await;
                            Err(err)
                        }
                    }
                },
            );

            let reg_res = await_in_flight_reg(rx, cancel_rx).await;
            match reg_res {
                Ok(None) => Ok(None),
                Ok(Some(fresh)) => {
                    if !avoid_pub_key.is_empty() && fresh.public_key.trim() == avoid_pub_key {
                        let outer_names = outer_warp
                            .map(|o| vec![o.name.clone()])
                            .unwrap_or_default();
                        return Err(FreeVpnError::KeyInUse {
                            message:
                                "ключ отдельной учётной записи сканера совпал с ключом внешнего туннеля"
                                    .to_owned(),
                            tunnels: outer_names,
                        });
                    }
                    let fresh_owners = key_owners_in_list(
                        snapshot.tunnels(),
                        &st.data().tunnel_accounts,
                        &fresh.public_key,
                    );
                    if !fresh_owners.is_empty() {
                        let names: Vec<String> = fresh_owners.into_iter().map(|t| t.name).collect();
                        return Err(FreeVpnError::KeyInUse {
                            message: format!(
                                "ключ дополнительной учётной записи сканера уже используется туннелями: {}",
                                names.join(", ")
                            ),
                            tunnels: names,
                        });
                    }
                    Ok(Some(fresh))
                }
                Err(FreeVpnError::NoAccount(msg)) => Err(FreeVpnError::NoAccount(msg)),
                Err(FreeVpnError::KeyInUse { message, tunnels }) => {
                    Err(FreeVpnError::KeyInUse { message, tunnels })
                }
                Err(reg_err) => {
                    let safe_err = redact_data_secrets(&reg_err.to_string(), data);
                    if let Some((fallback_acct, tun_name)) = fallback_interrupt {
                        log::warn(format_args!(
                            "отдельная учётная запись для сканера не получена ({safe_err}) — {op_label} идёт ключом туннеля {tun_name:?} и кратко прервёт его соединение"
                        ));
                        Ok(Some(fallback_acct))
                    } else {
                        let owner_names: Vec<String> = data
                            .account
                            .as_ref()
                            .map(|primary| {
                                key_owners_in_list(
                                    snapshot.tunnels(),
                                    &data.tunnel_accounts,
                                    &primary.public_key,
                                )
                                .into_iter()
                                .map(|t| t.name)
                                .collect()
                            })
                            .unwrap_or_default();
                        Err(FreeVpnError::KeyInUse {
                            message: format!(
                                "ключ аккаунта WARP занят, а отдельную запись для сканера завести не удалось: {safe_err}"
                            ),
                            tunnels: owner_names,
                        })
                    }
                }
            }
        }
    }
}

pub(super) fn validate_scan_request_inputs(req: &ScanRequest) -> Result<(), FreeVpnError> {
    let _ = validate_scan_common_inputs(&req.endpoints, req.timeout_ms, &req.ifname)?;
    if let Some(ovr) = &req.override_awg {
        let _ = validate_awg_params(ovr.clone())?;
    }
    Ok(())
}
