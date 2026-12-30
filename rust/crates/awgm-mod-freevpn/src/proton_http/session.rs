//! Запрос с учётной записью: продление токенов, загрузка и обновление серверов.

use super::*;

pub(super) enum AuthedError {
    Api(ProtonApiError),
    Domain(FreeVpnError),
}

impl AuthedError {
    fn needs_new_key(&self) -> bool {
        matches!(self, Self::Api(e) if e.needs_new_key())
    }

    pub(super) fn is_cancelled(&self) -> bool {
        matches!(self, Self::Api(e) if e.cancelled)
    }

    pub(super) fn into_domain(self) -> FreeVpnError {
        match self {
            Self::Api(e) => e.to_domain_error(),
            Self::Domain(e) => e,
        }
    }
}

pub(super) async fn update_proton_for_key(
    st: &St,
    expected_pub: &str,
    f: impl FnOnce(&mut ProtonAccount) + Send + 'static,
) -> Result<(), FreeVpnError> {
    let key = expected_pub.to_owned();
    st.update(move |d| {
        if let Some(cur) = d.proton.as_mut()
            && cur.public_key == key
        {
            f(cur);
        }
        Ok(())
    })
    .await
}

/// Выполняет `call` с сессией `acct`; на `401` однократно обновляет токен через
/// `/auth/v4/refresh` (не обрывая запрос сразу по остановке), держит новые токены в памяти
/// при сбое записи на диск и немедленно сохраняет их на диск до повтора.
async fn proton_authed<T, F, Fut>(
    st: &St,
    acct: &mut ProtonAccount,
    route: Option<&(String, Vec<String>)>,
    mut call: F,
) -> Result<T, AuthedError>
where
    F: FnMut(ProtonSecrets) -> Fut,
    Fut: Future<Output = Result<T, ProtonApiError>>,
{
    match call(acct.secrets.clone()).await {
        Ok(v) => Ok(v),
        Err(err) if err.is_unauthorized() => {
            let (new_access, new_refresh) =
                refresh_access_token(&st.fetch, &acct.secrets, route)
                    .await
                    .map_err(AuthedError::Api)?;
            let expected_uid = acct.secrets.uid.clone();
            acct.secrets.access_token = new_access.clone();
            if let Some(rt) = &new_refresh {
                acct.secrets.refresh_token = rt.clone();
            }
            // Refresh-токен одноразовый: держим в памяти до успешной записи на диск, чтобы
            // сбой I/O не откатил память на уже погашенный токен.
            st.proton_rt.set_unsaved_tokens(UnsavedProtonTokens {
                public_key: acct.public_key.clone(),
                uid: expected_uid.clone(),
                access_token: acct.secrets.access_token.clone(),
                refresh_token: acct.secrets.refresh_token.clone(),
            });
            update_proton_for_key(st, &acct.public_key, move |cur| {
                if cur.secrets.uid == expected_uid {
                    cur.secrets.access_token = new_access;
                    if let Some(rt) = new_refresh {
                        cur.secrets.refresh_token = rt;
                    }
                }
            })
            .await
            .map_err(AuthedError::Domain)?;
            if st.fetch.is_stopped() {
                return Err(AuthedError::Api(ProtonApiError::transport(
                    "операция прервана при остановке модуля".to_owned(),
                    true,
                )));
            }
            call(acct.secrets.clone()).await.map_err(AuthedError::Api)
        }
        Err(err) => Err(AuthedError::Api(err)),
    }
}

/// Загружает `/vpn/v1/logicals`, сливает с рабочими серверами своих туннелей от прежней записи
/// Free (`prev_free`) и сохраняет обновлённый список серверов в `d.proton`.
pub(super) async fn load_and_save_servers(
    st: &St,
    acct: &mut ProtonAccount,
    prev_free: Option<&ProtonAccount>,
    route: Option<&(String, Vec<String>)>,
) -> Result<(), AuthedError> {
    let fresh_data = st.data();
    let snapshot = st.snapshot(&fresh_data).await.map_err(AuthedError::Domain)?;
    let watched = watched_proton_endpoints(snapshot.tunnels());
    let parsed = proton_authed(st, acct, route, |sec| {
        let f = st.fetch.clone();
        let w = watched.clone();
        let r = route.cloned();
        async move { fetch_free_servers(&f, &sec, &w, r.as_ref()).await }
    })
    .await?;

    if parsed.servers.is_empty() {
        return Err(AuthedError::Domain(FreeVpnError::ProtonUpstream(
            "список серверов Proton: бесплатных серверов в работе нет — повторите позже".to_owned(),
        )));
    }

    let used = proton_used_servers(
        snapshot.tunnels(),
        prev_free,
        &parsed.servers,
        &parsed.down_endpoints,
    );
    let merged = merge_proton_servers(parsed.servers, used);
    let now_list = st.proton_rt.now_unix();
    acct.servers = merged.clone();
    acct.servers_at_unix = now_list;
    update_proton_for_key(st, &acct.public_key, move |cur| {
        let was = std::mem::replace(&mut cur.servers, merged);
        for srv in &mut cur.servers {
            srv.ping_ms = was.iter().find(|w| w.endpoint == srv.endpoint).map_or(0, |w| w.ping_ms);
        }
        sort_proton_servers(&mut cur.servers);
        cur.servers_at_unix = now_list;
    })
    .await
    .map_err(AuthedError::Domain)?;
    st.proton_rt.set_servers_refresh_pending(false);
    st.auto().book.servers_renewed();
    Ok(())
}

/// Продление сертификата и обновление серверов ProtonVPN Free (ручное и автоматическое).
/// Выполняется под `st.proton_lock`.
pub(crate) async fn refresh_proton(
    st: &St,
    explicit_route: Route,
    by_user: bool,
) -> Result<PublicProtonAccount, FreeVpnError> {
    refresh_proton_inner(st, explicit_route, by_user)
        .await
        .map_err(ProtonRenewFailure::into_error)
}

pub(super) async fn refresh_proton_inner(
    st: &St,
    explicit_route: Route,
    by_user: bool,
) -> Result<PublicProtonAccount, ProtonRenewFailure> {
    let data = st.data();
    let mut acct = data.proton.clone().ok_or_else(|| {
        ProtonRenewFailure::Renew(FreeVpnError::NoAccount("ProtonVPN не подключён".to_owned()))
    })?;
    if acct.source != ProtonSource::Free || !acct.has_session() {
        return Err(ProtonRenewFailure::Renew(FreeVpnError::ProtonNoSession(
            "импортированный аккаунт ProtonVPN не имеет сессии для обновления".to_owned(),
        )));
    }

    let route = effective_warp_route(explicit_route.clone(), &data.config);
    let now = st.proton_rt.now_unix();
    let need_cert = by_user || acct.needs_cert_refresh(now);
    let need_servers = by_user
        || need_cert
        || acct.needs_initial_servers()
        || st.proton_rt.is_servers_refresh_pending();

    if need_cert {
        let cert_pem = proton_cert_public_pem(&acct.secrets.private_key).map_err(|_| {
            ProtonRenewFailure::Renew(FreeVpnError::Storage(
                "повреждённый ключ учётной записи ProtonVPN".to_owned(),
            ))
        })?;
        let renew_flag = acct.cert_expires_unix > 0;
        let cert_res = proton_authed(st, &mut acct, route.as_ref(), |sec| {
            let f = st.fetch.clone();
            let pem = cert_pem.clone();
            let r = route.clone();
            async move { register_certificate(&f, &sec, &pem, renew_flag, r.as_ref()).await }
        })
        .await;

        let cert = match cert_res {
            Ok(c) => c,
            Err(err) if err.needs_new_key() => {
                let dom = err.into_domain();
                log::warn(format_args!(
                    "ProtonVPN: прежний ключ продлить нельзя, регистрирую новый: {dom}"
                ));
                return connect_or_rotate_inner(st, explicit_route, by_user).await;
            }
            Err(err) => return Err(ProtonRenewFailure::Renew(err.into_domain())),
        };

        apply_cert_times(&mut acct, cert.expiration_unix, cert.refresh_unix, now);
        acct.need_key.clear();

        // П. 17: срок сертификата сохраняется СРАЗУ после `/vpn/v1/certificate`,
        // до загрузки `/vpn/v1/logicals`.
        let exp = acct.cert_expires_unix;
        let ref_t = acct.cert_refresh_unix;
        update_proton_for_key(st, &acct.public_key, move |cur| {
            cur.cert_expires_unix = exp;
            cur.cert_refresh_unix = ref_t;
            cur.need_key.clear();
        })
        .await
        .map_err(ProtonRenewFailure::Renew)?;
        st.proton_rt.clear_no_auto();
        st.proton_rt.clear_proton_error_only();
        st.proton_rt.set_servers_refresh_pending(true);
    }

    if need_servers {
        let prev_for_merge = acct.clone();
        if let Err(err) =
            load_and_save_servers(st, &mut acct, Some(&prev_for_merge), route.as_ref()).await
        {
            if err.needs_new_key() {
                let dom = err.into_domain();
                log::warn(format_args!(
                    "ProtonVPN: сессия недействительна при загрузке серверов, регистрирую новый ключ: {dom}"
                ));
                return connect_or_rotate_inner(st, explicit_route, by_user).await;
            }
            let cancelled = err.is_cancelled();
            let dom = err.into_domain();
            if by_user {
                let why_fail = renew_why(
                    st.proton_rt.reason_seq(),
                    &route_key_from_config(&st.data()),
                    &acct,
                    st.proton_rt.now_unix(),
                    st.proton_rt.is_servers_refresh_pending(),
                );
                if cancelled || st.fetch.is_stopped() {
                    st.proton_rt.clear_renew_error(why_fail);
                } else {
                    let msg = format!("Ключ продлён, список серверов обновить не удалось: {dom}");
                    log::warn(format_args!("ProtonVPN: {msg}"));
                    st.proton_rt.set_renew_error(
                        why_fail,
                        PROTON_ERR_SERVERS_REFRESH_FAILED,
                        msg,
                    );
                }
                st.publish("proton_refreshed").await;
            }
            return Err(ProtonRenewFailure::Servers(dom));
        }
    }

    if by_user {
        st.proton_rt.clear_renew_error(String::new());
    } else if !acct.is_expired(st.proton_rt.now_unix()) {
        st.proton_rt.clear_proton_error_only();
    }
    let move_res = if !by_user
        && !acct.old_keys.is_empty()
        && st.scanner.is_operation_busy_for_account()
    {
        Ok(())
    } else {
        move_proton_tunnels(st, &mut acct, Some(st.proton_rt.reason_seq())).await
    };
    st.publish("proton_refreshed").await;
    if let Err(err) = move_res
        && by_user
    {
        return Err(ProtonRenewFailure::Renew(err));
    }
    let final_acct = st.data().proton.unwrap_or(acct);
    Ok(final_acct.to_public(st.proton_rt.now_unix()))
}
