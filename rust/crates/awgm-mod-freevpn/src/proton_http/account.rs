//! Учётная запись: получение, смена ключа, импорт, удаление, остановка автозамены.

use super::*;

/// Останавливает автозамену ключа при отказе автоматической регистрации нового аккаунта.
/// Флаг `no_auto` выставляется в памяти до записи на диск, чтобы сломанный диск не вернул повторы.
async fn stop_auto_replace(st: &St, err: &FreeVpnError) {
    let msg = format!(
        "ключ больше не действует, а новый зарегистрировать не удалось: {err} — нажмите «Сменить ключ»"
    );
    log::warn(format_args!("ProtonVPN: {msg}"));
    st.proton_rt.set_no_auto(msg.clone(), err.code());
    if let Err(se) = st
        .update(move |d| {
            if let Some(a) = d.proton.as_mut() {
                a.need_key = msg;
            }
            Ok(())
        })
        .await
    {
        log::warn(format_args!(
            "ProtonVPN: состояние needKey не сохранено: {se}"
        ));
    }
    st.publish("proton_need_key").await;
}

/// Автоподмена уступает смене ключа, как и `/apply`: иначе она дописала бы туннелю сервер прежней учётной
/// записи. Пока жива метка, новая не начнётся.
async fn stop_autoswap(st: &St) -> Result<UserTurn, FreeVpnError> {
    let turn = st.scanner.yield_auto().await;
    if st.scanner.is_auto_writing() {
        return Err(FreeVpnError::ScannerBusy(
            "автоподмена сейчас меняет сервер туннеля — повторите через несколько секунд".to_owned(),
        ));
    }
    Ok(turn)
}

async fn stop_auto_if_needed(st: &St, by_user: bool, cancelled: bool, err: &FreeVpnError) {
    if !by_user && !cancelled && !st.fetch.is_stopped() {
        stop_auto_replace(st, err).await;
    }
}

pub(super) enum ProtonRenewFailure {
    Renew(FreeVpnError),
    Servers(FreeVpnError),
}

impl ProtonRenewFailure {
    pub(super) fn into_error(self) -> FreeVpnError {
        match self {
            Self::Renew(e) | Self::Servers(e) => e,
        }
    }
}

/// Подключение новой гостевой учётной записи ProtonVPN Free или «Смена ключа» с переводом
/// собственных туннелей без их удаления. `save_route` — новый `config.protonApiRoute`: запросы идут уже
/// им, а сохраняется он той же записью, что и учётная запись. Выполняется под `st.proton_lock`.
pub(crate) async fn connect_or_rotate(
    st: &St,
    explicit_route: Route,
    save_route: Option<Option<FetchRoute>>,
) -> Result<PublicProtonAccount, FreeVpnError> {
    let route = match &save_route {
        Some(new) => new.as_ref().map(FetchRoute::to_tuple),
        None => effective_route(explicit_route, &st.data().config.proton_api_route),
    };
    connect_or_rotate_inner(st, route, save_route, true)
        .await
        .map_err(ProtonRenewFailure::into_error)
}

pub(super) async fn connect_or_rotate_inner(
    st: &St,
    route: Route,
    save_route: Option<Option<FetchRoute>>,
    by_user: bool,
) -> Result<PublicProtonAccount, ProtonRenewFailure> {
    // Без пользователя смена ключа автоподмену не прерывает: перевод туннелей её дожидается.
    let _turn = match by_user {
        true => Some(stop_autoswap(st).await.map_err(ProtonRenewFailure::Renew)?),
        false => None,
    };
    let data = st.data();
    // Снимаем прежнюю запись Free ДО сохранения новой: серверы своих конфигов (`custom`)
    // никогда не переносятся в список Free.
    let prev_free = data
        .proton
        .clone()
        .filter(|p| p.source == ProtonSource::Free);
    let snapshot = st.snapshot(&data).await.map_err(ProtonRenewFailure::Renew)?;
    check_proton_key_moveable(snapshot.tunnels(), &data, &data.proton_keys(), "")
        .map_err(ProtonRenewFailure::Renew)?;

    let keys = generate_proton_keys(random_secret_bytes().map_err(ProtonRenewFailure::Renew)?);
    check_proton_key_moveable(snapshot.tunnels(), &data, &[], &keys.wg_public_key)
        .map_err(ProtonRenewFailure::Renew)?;

    let session = match fetch_guest_session(&st.fetch, route.as_ref()).await {
        Ok(s) => s,
        Err(err) => {
            let dom = err.to_domain_error();
            stop_auto_if_needed(st, by_user, err.cancelled, &dom).await;
            return Err(ProtonRenewFailure::Renew(dom));
        }
    };

    let secrets = ProtonSecrets {
        private_key: keys.wg_private_key.clone(),
        uid: session.uid,
        access_token: session.access_token,
        refresh_token: session.refresh_token,
    };

    let cert = match register_certificate(
        &st.fetch,
        &secrets,
        &keys.cert_public_pem,
        false,
        route.as_ref(),
    )
    .await
    {
        Ok(c) => c,
        Err(err) => {
            let dom = err.to_domain_error();
            stop_auto_if_needed(st, by_user, err.cancelled, &dom).await;
            return Err(ProtonRenewFailure::Renew(dom));
        }
    };

    let now = st.proton_rt.now_unix();
    let mut promoted = ProtonAccount {
        source: ProtonSource::Free,
        public_key: keys.wg_public_key.clone(),
        cert_expires_unix: 0,
        cert_refresh_unix: 0,
        servers: prev_free
            .as_ref()
            .map(|p| p.servers.clone())
            .unwrap_or_default(),
        servers_at_unix: 0,
        old_keys: Vec::new(),
        need_key: String::new(),
        secrets,
    };
    apply_cert_times(&mut promoted, cert.expiration_unix, cert.refresh_unix, now);

    // П. 17: сохраняем новый аккаунт, токены, срок сертификата и `oldKeys` СРАЗУ после
    // `/vpn/v1/certificate`, до загрузки `/vpn/v1/logicals`.
    let mut active = match st
        .update(move |d| {
            let mut next = promoted;
            next.old_keys = d
                .proton_keys()
                .into_iter()
                .filter(|k| k != &next.public_key)
                .collect();
            d.proton = Some(next.clone());
            if let Some(new) = save_route {
                d.config.proton_api_route = new;
            }
            Ok(next)
        })
        .await
    {
        Ok(a) => a,
        Err(dom) => {
            stop_auto_if_needed(st, by_user, false, &dom).await;
            return Err(ProtonRenewFailure::Renew(dom));
        }
    };
    st.proton_rt.clear_no_auto();
    st.proton_rt.clear_unsaved_tokens();
    st.proton_rt.clear_renew_error(String::new());
    st.proton_rt.set_servers_refresh_pending(true);

    if let Err(err) = load_and_save_servers(st, &mut active, prev_free.as_ref(), route.as_ref()).await {
        let cancelled = err.is_cancelled();
        let dom = err.into_domain();
        let now_fail = st.proton_rt.now_unix();
        let why_fail = renew_why(
            st.proton_rt.reason_seq(),
            &route_key_from_config(&st.data()),
            &active,
            now_fail,
            st.proton_rt.is_servers_refresh_pending(),
        );
        // Помечаем текущую причину исчерпанной: фоновая задача проснётся, взведёт срок
        // сертификата и не уйдёт в мгновенный повтор без нового события.
        st.proton_rt.mark_renew_tried(why_fail);
        // Переводим туннели на новый ключ, только если уже есть рабочие серверы Free
        // (при переходе с custom без списка Free сервер из конфига не подходит).
        // В фоновом режиме при активной «Получить WARP» отпускаем `proton_lock` и даём
        // `maintain_move_old_keys` дождаться её окончания без удержания замка.
        if !active.old_keys.is_empty()
            && !active.servers.is_empty()
            && !cancelled
            && !st.fetch.is_stopped()
            && (by_user || !st.scanner.is_operation_busy_for_account())
        {
            let _ = move_proton_tunnels(st, &mut active, Some(st.proton_rt.reason_seq())).await;
        }
        st.publish("proton_connected").await;
        return Err(ProtonRenewFailure::Servers(dom));
    }

    let move_res = if !by_user
        && !active.old_keys.is_empty()
        && st.scanner.is_operation_busy_for_account()
    {
        Ok(())
    } else {
        move_proton_tunnels(st, &mut active, Some(st.proton_rt.reason_seq())).await
    };
    st.publish("proton_connected").await;
    // Автозамена: аккаунт уже новый, ошибка перевода видна в `protonMoveError`.
    if let Err(err) = move_res
        && by_user
    {
        return Err(ProtonRenewFailure::Renew(err));
    }
    let final_acct = st.data().proton.unwrap_or(active);
    log::info(format_args!(
        "ProtonVPN: зарегистрирован ключ, серверов: {}",
        final_acct.servers.len()
    ));
    Ok(final_acct.to_public(st.proton_rt.now_unix()))
}

/// Импорт пользовательских `.conf` ProtonVPN (с переводом собственных туннелей на новый ключ).
/// Выполняется под `st.proton_lock`.
pub(crate) async fn import_proton(
    st: &St,
    req: ProtonImportRequest,
) -> Result<PublicProtonAccount, FreeVpnError> {
    let (priv_key, pub_key, servers) = parse_import_confs(&req)?;
    let _turn = stop_autoswap(st).await?;
    let now = st.proton_rt.now_unix();

    let data = st.data();
    let snapshot = st.snapshot(&data).await?;
    let old_keys: Vec<String> = data
        .proton_keys()
        .into_iter()
        .filter(|k| k != &pub_key)
        .collect();
    check_proton_key_moveable(snapshot.tunnels(), &data, &old_keys, &pub_key)?;

    let mut acct = ProtonAccount {
        source: ProtonSource::Custom,
        public_key: pub_key,
        cert_expires_unix: 0,
        cert_refresh_unix: 0,
        servers,
        servers_at_unix: now,
        old_keys,
        need_key: String::new(),
        secrets: ProtonSecrets {
            private_key: priv_key,
            uid: String::new(),
            access_token: String::new(),
            refresh_token: String::new(),
        },
    };
    let save = acct.clone();
    let save_route = req.proton_api_route.clone();
    st.update(move |d| {
        d.proton = Some(save);
        if let Some(new) = save_route {
            d.config.proton_api_route = new;
        }
        Ok(())
    })
    .await?;
    st.auto().book.servers_renewed();
    st.proton_rt.clear_no_auto();
    st.proton_rt.set_servers_refresh_pending(false);
    st.proton_rt.clear_unsaved_tokens();
    st.proton_rt.clear_renew_error(String::new());

    let move_res = move_proton_tunnels(st, &mut acct, Some(st.proton_rt.reason_seq())).await;
    st.publish("proton_imported").await;
    move_res?;
    let final_acct = st.data().proton.unwrap_or(acct);
    Ok(final_acct.to_public(now))
}

/// Удаление учётной записи ProtonVPN (только если её ключ не занят ни одним туннелем).
/// Выполняется под `st.proton_lock`.
pub(crate) async fn delete_proton(st: &St) -> Result<(), FreeVpnError> {
    {
        let _op = st.op_lock.lock().await;
        let data = st.data();
        let snapshot = st.snapshot(&data).await?;
        check_proton_key_free_for_delete(snapshot.tunnels(), &data)?;
        st.update(|d| {
            d.proton = None;
            Ok(())
        })
        .await?;
    }
    st.proton_rt.clear_all();
    st.publish("proton_deleted").await;
    Ok(())
}
