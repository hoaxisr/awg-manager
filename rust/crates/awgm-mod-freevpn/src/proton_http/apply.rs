//! Создание туннеля ProtonVPN и смена сервера.

use super::*;

fn find_created_proton_tunnel(
    fresh: &SnapshotDir,
    known_ids: &BTreeSet<String>,
    expected_local_pub: &str,
    expected_peer_pub: &str,
) -> Option<(String, String)> {
    let local_pub = expected_local_pub.trim();
    let peer_pub = expected_peer_pub.trim();
    fresh.raw_tunnels().iter().find_map(|raw| {
        let id = raw.id.to_string();
        let is_creator = raw
            .created_by
            .as_ref()
            .is_some_and(|m| m.as_str() == crate::api::NAME);
        if !is_creator || known_ids.contains(&id) {
            return None;
        }
        let key_match = raw.public_key.as_deref().map(str::trim) == Some(local_pub);
        let peer_match = raw.peer.public_key.trim() == peer_pub;
        (key_match && peer_match).then(|| (id, raw.name.clone()))
    })
}

struct ProtonSwapCheck<'a> {
    mode: TargetMode,
    target_id: &'a str,
    old_endpoint: &'a str,
    old_peer_pub: &'a str,
    old_local_pub: &'a str,
    new_endpoint: &'a str,
    new_peer_pub: &'a str,
    new_local_pub: &'a str,
}

/// Исход `PUT /tunnels/{id}` при смене сервера ProtonVPN неизвестен (обрыв, 5xx):
/// один раз перечитывает туннель и отвечает по факту либо `freevpn.outcome_unknown`.
async fn check_proton_swap_applied(
    st: &St,
    chk: &ProtonSwapCheck<'_>,
    err: FreeVpnError,
) -> Result<(), FreeVpnError> {
    let unknown = |why: &str| {
        log::warn(format_args!(
            "исход смены сервера туннеля ProtonVPN {} неизвестен: {err}; {why}",
            chk.target_id
        ));
        FreeVpnError::OutcomeUnknown(PROTON_SWAP_UNKNOWN.to_owned())
    };
    let t = st.reread_tunnel(chk.mode, chk.target_id, &unknown).await?;
    let server_matches = t.peer.endpoint == chk.new_endpoint && t.peer.public_key == chk.new_peer_pub;
    if !server_matches {
        return Err(err);
    }
    let cur_pub = t
        .public_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let server_changed =
        chk.old_endpoint != chk.new_endpoint || chk.old_peer_pub != chk.new_peer_pub;
    let unchanged_target =
        !server_changed && chk.old_local_pub.trim() == chk.new_local_pub.trim();
    match cur_pub {
        Some(pk) if pk == chk.new_local_pub.trim() => {
            if unchanged_target {
                Err(unknown("прежние и новые параметры сервера и ключа совпадают"))
            } else {
                Ok(())
            }
        }
        None => {
            if server_changed {
                Ok(())
            } else {
                Err(unknown("ядро не вернуло publicKey при неизменном сервере"))
            }
        }
        Some(_) => Err(err),
    }
}

/// Учётная запись с действующим ключом.
pub(super) fn active_account<'a>(
    data: &'a ModuleData,
    now: i64,
    expired_msg: &str,
) -> Result<&'a ProtonAccount, FreeVpnError> {
    let acct = data
        .proton
        .as_ref()
        .ok_or_else(|| FreeVpnError::NoAccount("ProtonVPN не подключён".to_owned()))?;
    if acct.is_expired(now) {
        return Err(FreeVpnError::ProtonKeyExpired(expired_msg.to_owned()));
    }
    Ok(acct)
}

fn select_active_proton_server(
    data: &ModuleData,
    now: i64,
    endpoint: &str,
    expired_msg: &str,
) -> Result<(ProtonAccount, ProtonServer), FreeVpnError> {
    let acct = active_account(data, now, expired_msg)?.clone();
    let srv = acct
        .find_server(endpoint)
        .cloned()
        .ok_or_else(|| {
            FreeVpnError::InvalidInput(format!("сервера {} нет в списке ProtonVPN", endpoint))
        })?;
    Ok((acct, srv))
}

/// Создание собственного туннеля ProtonVPN (`POST /api/m/freevpn/apply`, `provider="proton"`,
/// `action="create"`). Ввод уже проверен в `api/apply.rs`. Выполняется под `st.proton_lock`;
/// `op_lock` отпускается на время `POST /tunnels` и сверки, занятость держит `ProtonCoreWriteGuard`.
pub(crate) async fn proton_create(
    st: &St,
    req: ProtonApplyRequest,
) -> Result<ApplyResult, FreeVpnError> {
    let (acct, srv, place, mask, name, known_ids, body, core_guard) = {
        let _op = st.op_lock.lock().await;
        ensure_not_getting_warp(st)?;
        let data = st.data();
        let snapshot = st.snapshot(&data).await?;
        let (acct, srv) = select_active_proton_server(
            &data,
            st.proton_rt.now_unix(),
            &req.endpoint,
            "срок ключа ProtonVPN истёк — нажмите «Сменить ключ» и создайте туннель снова",
        )?;
        let awg = warp::resolve_awg_for_conf(&data.config.awg, req.awg.as_ref(), req.protocol)?;
        let mask = runtime::generated_mask_print(&awg, Some(req.protocol));

        // Ключ Proton на два туннеля не делится (как в Go 2.x).
        let owners = proton_key_owners(snapshot.tunnels(), &data, &data.proton_keys());
        if !owners.is_empty() {
            let names: Vec<String> = owners.into_iter().map(|t| t.name).collect();
            return Err(FreeVpnError::KeyInUse {
                message: format!(
                    "ключ ProtonVPN уже используется туннелями: {} — смените сервер в нём",
                    names.join(", ")
                ),
                tunnels: names,
            });
        }
        check_wan(&snapshot, &req.wan)?;
        check_address_free(st, &snapshot).await?;

        let name = if req.name.trim().is_empty() {
            "ProtonVPN".to_owned()
        } else {
            req.name.trim().to_owned()
        };
        let known_ids: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
        let body = runtime::build_tunnel_create_body(TunnelCreateSpec {
            mode: req.mode.unwrap_or_default(),
            name: &name,
            private_key: &acct.secrets.private_key,
            address_v4: PROTON_TUNNEL_IPV4,
            peer_public_key: &srv.public_key,
            endpoint: &srv.endpoint,
            protocol: req.protocol,
            awg: &awg,
            wan: &req.wan,
            exclude_colos: None,
        })?;
        let place = proton_place_from(Some(&srv), &req.colo, &srv.endpoint, st.proton_rt.now_unix());
        let core_guard = st.proton_rt.begin_core_write()?;
        (acct, srv, place, mask, name, known_ids, body, core_guard)
    };

    let (tunnel_id, final_name) = match st.core.create_tunnel(&body).await {
        Ok(id) => (id.to_string(), name),
        Err(e) => match runtime::write_error(e) {
            CoreWriteError::Definite(err) => return Err(err),
            CoreWriteError::Ambiguous(err) => {
                let data_now = st.data();
                match st.snapshot(&data_now).await {
                    Ok(fresh) => {
                        if let Some(found) = find_created_proton_tunnel(
                            &fresh,
                            &known_ids,
                            &acct.public_key,
                            &srv.public_key,
                        ) {
                            found
                        } else {
                            return Err(err);
                        }
                    }
                    Err(read_err) => {
                        log::warn(format_args!(
                            "исход создания туннеля ProtonVPN неизвестен: {err}; {read_err}"
                        ));
                        return Err(FreeVpnError::OutcomeUnknown(
                            PROTON_CREATE_UNKNOWN.to_owned(),
                        ));
                    }
                }
            }
        },
    };

    {
        let _op = st.op_lock.lock().await;
        let tid_save = tunnel_id.clone();
        st.update(move |d| {
            d.mark_owned(tid_save.clone());
            d.set_place(&tid_save, place);
            d.set_mask(&tid_save, mask);
            if !req.autoswap {
                d.autoswap_off.insert(tid_save);
            }
            Ok(())
        })
        .await?;
        st.proton_rt.note_proton_tunnel(&tunnel_id);
    }
    drop(core_guard);

    let result = ApplyResult {
        tunnel_id,
        name: final_name,
        endpoint: srv.endpoint,
        account_reused: false,
        warnings: Vec::new(),
        before: BeforeWrite::NEW,
    };
    st.publish("apply_create").await;
    Ok(result)
}

/// Смена сервера собственного туннеля ProtonVPN (`POST /api/m/freevpn/apply`, `provider="proton"`,
/// `action="swap"`). Ввод уже проверен в `api/apply.rs`. Выполняется под `st.proton_lock`;
/// `op_lock` отпускается на время `PUT /tunnels/{id}` и сверки, занятость держит `ProtonCoreWriteGuard`.
pub(crate) async fn proton_swap(
    st: &St,
    req: ProtonApplyRequest,
) -> Result<ApplyResult, FreeVpnError> {
    let target_id = req.target_id.trim();
    let endpoint = req.endpoint.trim();

    let (tun, mut acct_for_move, srv, place, raw_t, tid, body, core_guard) = {
        let _op = st.op_lock.lock().await;
        ensure_not_getting_warp(st)?;
        let data = st.data();
        let snapshot = st.snapshot(&data).await?;

        let tun = snapshot.get_tunnel(req.mode, target_id)?;
        check_owned_proton_target(&tun, tun.mode, target_id, &data)?;

        let (acct, srv) = select_active_proton_server(
            &data,
            st.proton_rt.now_unix(),
            endpoint,
            "срок ключа ProtonVPN истёк — нажмите «Сменить ключ» и повторите смену сервера",
        )?;
        let raw_t = snapshot.raw_tunnel(tun.mode, target_id).ok_or_else(|| {
            FreeVpnError::TunnelGone(format!("туннель {target_id} не найден"))
        })?;
        let tid = runtime::tunnel_id(target_id)?;
        let body = runtime::build_proton_edit_body(
            &raw_t,
            &srv.endpoint,
            &srv.public_key,
            Some(&acct.secrets.private_key),
        )?;
        let place = proton_place_from(Some(&srv), &req.colo, &srv.endpoint, st.proton_rt.now_unix());
        let core_guard = st.proton_rt.begin_core_write()?;
        (tun, acct, srv, place, raw_t, tid, body, core_guard)
    };

    if let Err(e) = st.core.edit_tunnel(&tid, &body).await {
        match runtime::write_error(e) {
            CoreWriteError::Definite(err) => return Err(err),
            CoreWriteError::Ambiguous(err) => {
                let chk = ProtonSwapCheck {
                    mode: tun.mode,
                    target_id,
                    old_endpoint: &raw_t.peer.endpoint,
                    old_peer_pub: &raw_t.peer.public_key,
                    old_local_pub: &tun.local_public_key,
                    new_endpoint: &srv.endpoint,
                    new_peer_pub: &srv.public_key,
                    new_local_pub: &acct_for_move.public_key,
                };
                check_proton_swap_applied(st, &chk, err).await?;
            }
        }
    }

    {
        let _op = st.op_lock.lock().await;
        let id_save = target_id.to_owned();
        st.update(move |d| {
            if d.is_owned(&id_save) {
                d.set_place(&id_save, place);
            }
            Ok(())
        })
        .await?;
    }
    drop(core_guard);

    let result = ApplyResult {
        tunnel_id: tun.id,
        name: tun.name,
        endpoint: srv.endpoint,
        account_reused: false,
        warnings: Vec::new(),
        before: BeforeWrite::NEW,
    };

    if !acct_for_move.old_keys.is_empty()
        && let Err(err @ (FreeVpnError::Storage(_) | FreeVpnError::OutcomeUnknown(_))) =
            move_proton_tunnels(st, &mut acct_for_move, Some(st.proton_rt.reason_seq())).await
    {
        st.publish("apply_swap").await;
        return Err(err);
    }
    st.publish("apply_swap").await;
    Ok(result)
}
