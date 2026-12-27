//! Перевод туннелей на новый ключ.

use super::*;

/// Переводит собственные туннели ProtonVPN с `acct.old_keys` на `acct.public_key` через
/// `PUT /tunnels/{id}` без удаления туннелей. Выполняется под `st.proton_lock`; на время
/// `PUT /tunnels/{id}` и сверки `op_lock` отпускается, а занятость держит `ProtonCoreWriteGuard`.
pub(crate) async fn move_proton_tunnels(
    st: &St,
    acct: &mut ProtonAccount,
    reason_for_retry: Option<u64>,
) -> Result<(), FreeVpnError> {
    if acct.old_keys.is_empty() {
        st.proton_rt.clear_move_error();
        return Ok(());
    }
    // При переходе с custom на Free до загрузки `/logicals` серверов Free ещё нет:
    // оставлять туннель на custom-сервере с бесплатным ключом нельзя — ждём список Free.
    if acct.source == ProtonSource::Free && acct.servers.is_empty() {
        let msg = "список серверов ProtonVPN Free пуст — перевод туннелей отложен".to_owned();
        st.proton_rt
            .set_move_error(reason_for_retry, PROTON_ERR_SERVERS_EMPTY, msg.clone());
        return Err(FreeVpnError::TunnelsUnavailable(msg));
    }
    let _move_guard = st.proton_rt.begin_move();
    let (data, snapshot) = {
        let _op = st.op_lock.lock().await;
        let data = st.data();
        let snapshot = match st.snapshot(&data).await {
            Ok(s) => s,
            Err(e) => {
                st.proton_rt
                    .set_move_error(reason_for_retry, e.code(), e.to_string());
                return Err(e);
            }
        };
        (data, snapshot)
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
            .set_move_error(reason_for_retry, err.code(), err.to_string());
        return Err(err);
    }

    let mut failed_msgs: Vec<String> = Vec::new();
    let mut first_err_code: Option<&'static str> = None;
    let mut had_unknown = false;
    for tun in owners {
        if st.fetch.is_stopped() {
            let msg = "модуль останавливается — перевод туннеля на новый ключ ProtonVPN продолжится после запуска".to_owned();
            st.proton_rt
                .set_move_error(reason_for_retry, "freevpn.tunnels_unavailable", msg.clone());
            return Err(FreeVpnError::TunnelsUnavailable(msg));
        }

        let was_in_owned = data.is_owned(&tun.id);

        // Туннель уже на новом ключе (например, `PUT` прошёл ранее, но `places` не записалось):
        // не правим его повторно, только сохраняем место (убирает цикл перезапусков и эхо).
        let (moved, srv_name, place, _core_guard) =
            if tun.local_public_key.trim() == acct.public_key.trim() {
                let place = acct
                    .find_server(&tun.endpoint)
                    .and_then(|s| Place::for_proton(&s.city, &s.endpoint, st.proton_rt.now_unix() as u64));
                (true, tun.endpoint.clone(), place, None)
            } else {
                let Some(raw) = snapshot.raw_tunnel(tun.mode, &tun.id) else {
                    first_err_code.get_or_insert("freevpn.tunnel_gone");
                    failed_msgs.push(format!("туннель {:?} не найден", tun.name));
                    continue;
                };
                let target = select_server_for_move(acct, &tun, st.proton_rt.now_unix());
                let tid = match runtime::tunnel_id(&tun.id) {
                    Ok(id) => id,
                    Err(e) => {
                        first_err_code.get_or_insert(e.code());
                        failed_msgs.push(format!("туннель {:?}: {e}", tun.name));
                        continue;
                    }
                };
                let body = runtime::build_proton_edit_body(
                    &raw,
                    &target.endpoint,
                    &target.peer_public_key,
                    Some(&acct.secrets.private_key),
                )?;
                let core_guard = st.proton_rt.begin_core_write()?;
                let edit_res = st.core.edit_tunnel(&tid, &body).await;
                let ok = match edit_res {
                    Ok(()) => true,
                    Err(e) => match runtime::write_error(e) {
                        CoreWriteError::Definite(err_domain) => {
                            st.proton_rt.mark_failed_put();
                            if !tun.running {
                                st.proton_rt.mark_tunnel_down(&tun.id);
                            }
                            first_err_code.get_or_insert(err_domain.code());
                            failed_msgs.push(format!(
                                "новый ключ зарегистрирован, но туннель {:?} остался на прежнем: {err_domain}",
                                tun.name
                            ));
                            false
                        }
                        CoreWriteError::Ambiguous(err_domain) => {
                            // Исход PUT неизвестен: перечитываем ядро один раз; если перечитать не
                            // вышло либо ядро не вернуло `publicKey` — туннель мог уже сменить ключ,
                            // возвращаем `outcome_unknown`.
                            match st.snapshot(&st.data()).await {
                                Ok(fresh) => match fresh.raw_tunnel(tun.mode, &tun.id) {
                                    Some(cur) => {
                                        let cur_pub = cur
                                            .public_key
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty());
                                        if cur_pub == Some(acct.public_key.trim())
                                            && cur.peer.endpoint == target.endpoint
                                            && cur.peer.public_key == target.peer_public_key
                                        {
                                            true
                                        } else if cur_pub.is_none() {
                                            log::warn(format_args!(
                                                "ProtonVPN: исход смены ключа туннеля {:?} ({}) неизвестен: {err_domain}; ядро не вернуло publicKey",
                                                tun.name, tun.id
                                            ));
                                            st.proton_rt.mark_failed_put();
                                            if !tun.running {
                                                st.proton_rt.mark_tunnel_down(&tun.id);
                                            }
                                            had_unknown = true;
                                            false
                                        } else {
                                            st.proton_rt.mark_failed_put();
                                            if !tun.running {
                                                st.proton_rt.mark_tunnel_down(&tun.id);
                                            }
                                            first_err_code.get_or_insert(err_domain.code());
                                            failed_msgs.push(format!(
                                                "новый ключ зарегистрирован, но туннель {:?} остался на прежнем: {err_domain}",
                                                tun.name
                                            ));
                                            false
                                        }
                                    }
                                    None => {
                                        st.proton_rt.mark_failed_put();
                                        first_err_code.get_or_insert("freevpn.tunnel_gone");
                                        failed_msgs.push(format!(
                                            "новый ключ зарегистрирован, но туннель {:?} не найден: {err_domain}",
                                            tun.name
                                        ));
                                        false
                                    }
                                },
                                Err(read_err) => {
                                    log::warn(format_args!(
                                        "ProtonVPN: исход смены ключа туннеля {:?} ({}) неизвестен: {err_domain}; {read_err}",
                                        tun.name, tun.id
                                    ));
                                    st.proton_rt.mark_failed_put();
                                    if !tun.running {
                                        st.proton_rt.mark_tunnel_down(&tun.id);
                                    }
                                    had_unknown = true;
                                    false
                                }
                            }
                        }
                    },
                };
                (ok, target.name, target.place, Some(core_guard))
            };

        if moved {
            let _op = st.op_lock.lock().await;
            let id = tun.id.clone();
            let should_mark_owned = !was_in_owned && tun.owned;
            if let Err(e) = st
                .update(move |d| {
                    if should_mark_owned && !d.is_owned(&id) {
                        d.mark_owned(id.clone());
                    }
                    if d.is_owned(&id) {
                        d.set_place(&id, place);
                    }
                    Ok(())
                })
                .await
            {
                first_err_code.get_or_insert(e.code());
                failed_msgs.push(format!("данные туннеля {:?} не сохранены: {e}", tun.name));
            } else {
                log::info(format_args!(
                    "ProtonVPN: туннель {:?} переведён на новый ключ, сервер {srv_name}",
                    tun.name
                ));
            }
        }
        drop(_core_guard);
    }

    if had_unknown {
        if !failed_msgs.is_empty() {
            log::warn(format_args!("ProtonVPN: {}", failed_msgs.join("; ")));
        }
        let msg = PROTON_KEY_MOVE_UNKNOWN.to_owned();
        st.proton_rt
            .set_move_error(reason_for_retry, "freevpn.outcome_unknown", msg.clone());
        return Err(FreeVpnError::OutcomeUnknown(msg));
    }

    if !failed_msgs.is_empty() {
        let msg = failed_msgs.join("; ");
        log::warn(format_args!("ProtonVPN: {msg}"));
        st.proton_rt.set_move_error(
            reason_for_retry,
            first_err_code.unwrap_or("freevpn.tunnels_unavailable"),
            msg.clone(),
        );
        return Err(FreeVpnError::TunnelsUnavailable(msg));
    }

    {
        let _op = st.op_lock.lock().await;
        if let Err(e) = update_proton_for_key(st, &acct.public_key, |cur| cur.old_keys.clear()).await
        {
            let msg = format!("список старых ключей ProtonVPN не очищен на диске: {e}");
            log::warn(format_args!("ProtonVPN: {msg}"));
            st.proton_rt.set_move_error(reason_for_retry, e.code(), msg);
            return Err(e);
        }
    }
    acct.old_keys.clear();
    st.proton_rt.clear_move_error();
    Ok(())
}

struct MoveServerTarget {
    endpoint: String,
    peer_public_key: String,
    name: String,
    place: Option<Place>,
}

fn select_server_for_move(acct: &ProtonAccount, tun: &TunnelRef, now: i64) -> MoveServerTarget {
    if let Some(srv) = acct
        .find_server(&tun.endpoint)
        .or_else(|| acct.servers.first())
    {
        return MoveServerTarget {
            endpoint: srv.endpoint.clone(),
            peer_public_key: srv.public_key.clone(),
            name: srv.name.clone(),
            place: Place::for_proton(&srv.city, &srv.endpoint, now as u64),
        };
    }
    MoveServerTarget {
        endpoint: tun.endpoint.clone(),
        peer_public_key: tun.peer_public_key.clone(),
        name: tun.endpoint.clone(),
        place: None,
    }
}

pub(super) fn proton_place_from(
    srv: Option<&ProtonServer>,
    fallback_colo: &str,
    endpoint: &str,
    now: i64,
) -> Option<Place> {
    let city = srv
        .map(|s| s.city.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_colo);
    Place::for_proton(city, endpoint, now as u64)
}
