//! Фоновый поток: автопродление, повтор замены сервера, ожидание по настенным часам.

use super::*;

pub(super) fn watched_proton_endpoints(tunnels: &[TunnelRef]) -> BTreeSet<String> {
    tunnels
        .iter()
        .filter(|t| t.is_proton && !t.endpoint.trim().is_empty())
        .map(|t| t.endpoint.trim().to_owned())
        .collect()
}

// ── Фильтрация причин повтора (как в 2.x: маршрут/WAN и туннели ProtonVPN) ──

/// Является ли событие `iface.changed` для `iface_id` причиной повторить продление/перевод:
/// - работающий туннель ProtonVPN (без собственного эха неудачного `PUT`) или его родитель;
/// - интерфейс выбранного `config.protonApiRoute` (в т.ч. NDMS ID → kernel WAN);
/// - WAN-интерфейс (по метаданным NDMS без LAN-VLAN), если маршрут не задан.
pub(crate) fn is_proton_retry_iface(
    iface_id: &str,
    data: &ModuleData,
    snapshot: &SnapshotDir,
    rt: &ProtonRuntime,
) -> bool {
    let iface = iface_id.trim();
    if iface.is_empty() {
        return false;
    }
    let matches_link = |raw: &awgm_proto::tunnel::Tunnel| {
        raw.link
            .as_ref()
            .is_some_and(|l| l.ndms == iface || l.kernel == iface)
    };

    // 1. Туннели ProtonVPN и их родительский маршрут (`wan`).
    for (tun, raw) in snapshot.tunnels().iter().zip(snapshot.raw_tunnels().iter()) {
        if !tun.is_proton {
            continue;
        }
        if matches_link(raw) && tun.running && !rt.echo_suppresses_tunnel(&tun.id) {
            return true;
        }
        match &raw.wan {
            WanRef::Iface(w) if w == iface => return true,
            WanRef::Tunnel(pid)
                if snapshot
                    .tunnels()
                    .iter()
                    .zip(snapshot.raw_tunnels().iter())
                    .any(|(pt, p)| p.id == *pid && pt.running && matches_link(p)) =>
            {
                return true;
            }
            _ => {}
        }
    }

    // 2. Явно выбранный маршрут `config.protonApiRoute` (включая NDMS -> kernel для WAN).
    if let Some(route) = &data.config.proton_api_route {
        return snapshot.matches_route_iface(iface, &route.ifname);
    }

    // 3. Маршрут не выбран — только WAN из `SnapshotDir` (LAN-VLAN без IP отсеиваются).
    snapshot.is_wan_iface(iface)
}

/// Является ли `tunnel.changed` для работающего `tunnel_id` причиной повторить продление/перевод:
/// туннель ProtonVPN, родитель туннеля ProtonVPN или туннель выбранного маршрута.
pub(crate) fn is_proton_retry_tunnel(
    tunnel_id: &str,
    data: &ModuleData,
    snapshot: &SnapshotDir,
) -> bool {
    let tid = tunnel_id.trim();
    if tid.is_empty() {
        return false;
    }
    for (tun, raw) in snapshot.tunnels().iter().zip(snapshot.raw_tunnels().iter()) {
        if tun.id == tid && tun.is_proton {
            return true;
        }
        if tun.is_proton
            && matches!(&raw.wan, WanRef::Tunnel(pid) if pid.to_string() == tid)
        {
            return true;
        }
    }
    if let Some(route) = &data.config.proton_api_route {
        return snapshot.raw_tunnels().iter().any(|raw| {
            raw.id.to_string() == tid
                && raw
                    .link
                    .as_ref()
                    .is_some_and(|l| l.kernel == route.ifname || l.ndms == route.ifname)
        });
    }
    false
}

enum RefreshWait {
    None,
    At(i64),
    WatchClockSet,
}

async fn wait_refresh_deadline(st: &St, wait: RefreshWait) {
    match wait {
        RefreshWait::None => std::future::pending::<()>().await,
        RefreshWait::At(target) => {
            #[cfg(target_os = "linux")]
            if !st.proton_rt.uses_custom_clock() {
                if let Err(e) = wait_realtime_timespec(target, 0).await {
                    log::warn(format_args!("ProtonVPN: timerfd CLOCK_REALTIME недоступен ({e})"));
                    std::future::pending::<()>().await;
                }
                return;
            }
            let secs = u64::try_from(target.saturating_sub(st.proton_rt.now_unix())).unwrap_or(0);
            tokio::time::sleep(Duration::from_secs(secs)).await;
        }
        RefreshWait::WatchClockSet => {
            #[cfg(target_os = "linux")]
            if !st.proton_rt.uses_custom_clock()
                && let Some(target) = watch_clock_set_target(st.proton_rt.now_unix())
            {
                if let Err(e) = wait_realtime_timespec(target, 0).await {
                    log::warn(format_args!(
                        "ProtonVPN: timerfd CLOCK_REALTIME недоступен ({e})"
                    ));
                    std::future::pending::<()>().await;
                }
                return;
            }
            std::future::pending::<()>().await;
        }
    }
}

/// Фоновая задача автопродления сертификата ProtonVPN и доведения перевода туннелей:
/// - работает строго после `POST /ready`, останавливается немедленно по `stop`;
/// - держит `timerfd` (`CLOCK_REALTIME`, `TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET`) взведённым
///   всегда (и при `now < cert_refresh_unix`, и при `now >= cert_refresh_unix` на случай перевода
///   часов назад);
/// - после неудачи ждёт только целевого события (маршрут/WAN, туннель ProtonVPN, `connected`,
///   смена маршрута или действие пользователя), не повторяя по таймеру.
pub(crate) async fn run_proton_worker(st: St, mut wake_rx: mpsc::UnboundedReceiver<()>) {
    loop {
        if st.fetch.is_stopped() {
            break;
        }
        st.proton_rt.mark_worker_busy(true);
        proton_maintain_once(&st).await;
        st.proton_rt.mark_worker_pass_done();
        if st.fetch.is_stopped() {
            break;
        }
        let next_wait = next_refresh_wait(&st);
        tokio::select! {
            biased;
            () = st.fetch.stopped() => break,
            msg = wake_rx.recv() => {
                if msg.is_none() {
                    break;
                }
                while wake_rx.try_recv().is_ok() {}
            }
            () = wait_refresh_deadline(&st, next_wait) => {}
        }
    }
}

fn next_refresh_wait(st: &St) -> RefreshWait {
    if st.proton_rt.is_no_auto() {
        return RefreshWait::None;
    }
    let data = st.data();
    let Some(acct) = data.proton.as_ref() else {
        return RefreshWait::None;
    };
    if acct.source != ProtonSource::Free || !acct.has_session() || !acct.need_key.is_empty() {
        return RefreshWait::None;
    }
    let now = st.proton_rt.now_unix();
    if acct.cert_refresh_unix > now {
        RefreshWait::At(acct.cert_refresh_unix)
    } else {
        // Срок уже наступил: повтор по таймеру запрещён, но держим `timerfd` с
        // `TFD_TIMER_CANCEL_ON_SET`, чтобы перевод часов назад разбудил задачу и взвёл новый срок.
        RefreshWait::WatchClockSet
    }
}

pub(super) fn route_key_from_config(data: &ModuleData) -> String {
    data.config
        .proton_api_route
        .as_ref()
        .map(|r| format!("{}:{}", r.ifname, r.dns.join(",")))
        .unwrap_or_default()
}

pub(super) fn renew_why(
    reason: u64,
    route_key: &str,
    acct: &ProtonAccount,
    now: i64,
    servers_refresh_pending: bool,
) -> String {
    format!(
        "{reason}|{route_key}|{}|{}|{}|{}|{}|{servers_refresh_pending}",
        acct.public_key,
        acct.cert_refresh_unix,
        acct.needs_cert_refresh(now),
        acct.needs_initial_servers(),
        acct.is_expired(now),
    )
}

/// Возвращает `(reason, route_key, why)`, если автопродление/загрузка серверов требуются и
/// ещё не исчерпаны для текущей причины.
fn pending_auto_renew(st: &St, data: &ModuleData) -> Option<(u64, String, String)> {
    if st.proton_rt.is_no_auto() {
        return None;
    }
    let acct = data.proton.as_ref()?;
    if acct.source != ProtonSource::Free || !acct.has_session() || !acct.need_key.is_empty() {
        return None;
    }
    let now = st.proton_rt.now_unix();
    let servers_pending = st.proton_rt.is_servers_refresh_pending();
    if !acct.needs_cert_refresh(now) && !acct.needs_initial_servers() && !servers_pending {
        st.proton_rt.clear_tried_renew_key();
        return None;
    }
    let route_key = route_key_from_config(data);
    let reason = st.proton_rt.reason_seq();
    let why = renew_why(reason, &route_key, acct, now, servers_pending);
    (!st.proton_rt.should_skip_renew(&why)).then_some((reason, route_key, why))
}

async fn lock_proton_or_stop(st: &St) -> Option<tokio::sync::MutexGuard<'_, ()>> {
    tokio::select! {
        biased;
        () = st.fetch.stopped() => None,
        guard = st.proton_lock.lock() => Some(guard),
    }
}

async fn wait_get_warp_or_stop(st: &St) -> bool {
    if !st.scanner.is_operation_busy_for_account() {
        return true;
    }
    tokio::select! {
        biased;
        () = st.fetch.stopped() => false,
        () = st.scanner.wait_account_idle() => true,
    }
}

fn can_move_old_keys(acct: &ProtonAccount) -> bool {
    if acct.old_keys.is_empty() {
        return false;
    }
    acct.source != ProtonSource::Free || !acct.servers.is_empty()
}

/// Доводит фоновый перевод туннелей с `oldKeys`, дожидаясь окончания «Получить WARP»
/// БЕЗ удержания `st.proton_lock` (чтобы ручные запросы Proton не висели на замке).
async fn maintain_move_old_keys(st: &St) {
    if !st.data().proton.as_ref().is_some_and(can_move_old_keys) {
        return;
    }
    loop {
        let reason_pre = st.proton_rt.reason_seq();
        if st.proton_rt.should_skip_move(reason_pre) {
            return;
        }
        if !wait_get_warp_or_stop(st).await {
            return;
        }
        let Some(_guard) = lock_proton_or_stop(st).await else {
            return;
        };
        if st.scanner.is_operation_busy_for_account() {
            drop(_guard);
            continue;
        }
        let reason = st.proton_rt.reason_seq();
        if !st.proton_rt.should_skip_move(reason)
            && let Some(mut acct) = st.data().proton
            && can_move_old_keys(&acct)
        {
            if move_proton_tunnels(st, &mut acct, Some(reason)).await.is_ok() {
                st.publish("proton_tunnels_moved").await;
            } else {
                st.publish("proton_move_failed").await;
            }
        }
        return;
    }
}

async fn proton_maintain_once(st: &St) {
    if let Some(acct) = st.data().proton.as_ref()
        && !acct.is_expired(st.proton_rt.now_unix())
        && st.proton_rt.clear_clock_hint_if_set()
    {
        st.publish("proton_clock_ok").await;
    }

    // 1. Сначала доводим незавершённый перевод туннелей (`oldKeys`), если уже есть подходящий
    //    список серверов (при переходе с custom на Free без `/logicals` перевод ждёт шага 2).
    //    Если идёт «Получить WARP» — дожидаемся её окончания без удержания `proton_lock`.
    maintain_move_old_keys(st).await;

    // 2. Автопродление сертификата Free по дедлайну `certRefreshUnix` и целевым событиям
    //    (включая догрузку списка серверов после частичного продления).
    let data = st.data();
    if pending_auto_renew(st, &data).is_some() {
        // Ждём замок (с выходом по остановке), не пропуская проход из-за занятости.
        let Some(_guard) = lock_proton_or_stop(st).await else {
            return;
        };

        // Перепроверяем после захвата замка: ручной запрос мог уже продлить сертификат или
        // зафиксировать попытку по той же причине.
        let fresh_data = st.data();
        if let Some((reason, route_key, why)) = pending_auto_renew(st, &fresh_data) {
            let res = refresh_proton_inner(st, None, false).await;
            let now_done = st.proton_rt.now_unix();
            let fresh_after = st.data();
            let servers_pending_after = st.proton_rt.is_servers_refresh_pending();
            let why_after = fresh_after
                .proton
                .as_ref()
                .map(|a| renew_why(reason, &route_key, a, now_done, servers_pending_after))
                .unwrap_or(why);

            match res {
                Ok(pub_acct) => {
                    if pub_acct.expired {
                        log::warn(format_args!("ProtonVPN: {PROTON_CLOCK_HINT}"));
                        st.proton_rt.set_renew_error(
                            why_after,
                            PROTON_ERR_CLOCK_SKEW,
                            PROTON_CLOCK_HINT.to_owned(),
                        );
                        st.publish("proton_clock_skew").await;
                    } else {
                        // Запоминаем пост-состояние и при успехе: если сервер вернул `RefreshTime <= now`,
                        // повторный вызов без новой причины не случится; когда наступит будущий дедлайн,
                        // `needs_cert_refresh(now)` сменится с `false` на `true` и ключ причины изменится.
                        st.proton_rt.clear_renew_error(why_after);
                    }
                }
                Err(failure) => {
                    if !st.fetch.is_stopped()
                        && !st.proton_rt.is_no_auto()
                        && fresh_after
                            .proton
                            .as_ref()
                            .is_none_or(|a| a.need_key.is_empty())
                    {
                        let (code, msg) = match failure {
                            ProtonRenewFailure::Servers(err) => (
                                PROTON_ERR_SERVERS_REFRESH_FAILED,
                                format!(
                                    "Ключ продлён, список серверов обновить не удалось: {err}"
                                ),
                            ),
                            ProtonRenewFailure::Renew(err) => (
                                PROTON_ERR_RENEW_FAILED,
                                format!("Продление ключа не удалось: {err}"),
                            ),
                        };
                        log::warn(format_args!("ProtonVPN: {msg}"));
                        st.proton_rt.set_renew_error(why_after, code, msg);
                        st.publish("proton_renew_failed").await;
                    }
                }
            }
        }
    }

    // 3. Если шаг 2 создал или разблокировал `oldKeys` во время активной «Получить WARP»
    //    (автозамена мёртвой сессии или загрузка `/logicals` после custom -> Free), дожидаемся
    //    окончания «Получить WARP» уже БЕЗ `proton_lock` и переводим туннели.
    if !st.fetch.is_stopped() {
        maintain_move_old_keys(st).await;
    }
}
