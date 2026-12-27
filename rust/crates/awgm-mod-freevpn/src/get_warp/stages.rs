//! Стадии конвейера: регистрация, перебор, туннель и ожидание соединения.

use super::*;

/// Чем кончилась проверка сервера после записи туннеля.
pub(super) enum Connection {
    Up,
    Silent,
    /// Операцию отменили, либо туннелем занялся пользователь.
    Cancelled,
}

/// Ждёт связи туннеля с только что записанным сервером: перечитывает его по `tunnel.changed`, а
/// по сроку — ещё раз (у kernel события о рукопожатии нет). Опроса нет. Срок связи идёт с чтения,
/// где ядро уже на новом адресе: применение записи сервера не касается.
pub(super) async fn await_connection(
    st: &St,
    written: &ApplyResult,
    changes: &mut watch::Receiver<()>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<Connection, FreeVpnError> {
    let mut deadline = Instant::now() + st.waits.apply;
    let mut applied = false;
    let mut last = false;
    loop {
        let read = tokio::select! {
            biased;
            _ = cancel_rx.wait_for(|c| *c) => return Ok(Connection::Cancelled),
            r = st.core.tunnels() => r,
        };
        match read {
            Ok(tunnels) => match look(&tunnels, written, last)? {
                Seen::Connected => return Ok(Connection::Up),
                Seen::Taken => {
                    log::warn(format_args!(
                        "туннель {} изменён или выключен во время «Получить WARP»: операция закончена",
                        written.tunnel_id
                    ));
                    return Ok(Connection::Cancelled);
                }
                Seen::Applied if !applied => {
                    applied = true;
                    last = false;
                    deadline = Instant::now() + st.waits.connect;
                }
                Seen::Applied | Seen::Pending => {}
            },
            Err(e) if last => return Err(FreeVpnError::TunnelsUnavailable(e.to_string())),
            // Решит чтение по следующему событию или по сроку.
            Err(_) => {}
        }
        if last && applied {
            return Ok(Connection::Silent);
        }
        if last {
            return Err(FreeVpnError::TunnelError(format!(
                "Роутер не применил настройки за {} с",
                st.waits.apply.as_secs()
            )));
        }
        tokio::select! {
            biased;
            _ = cancel_rx.wait_for(|c| *c) => return Ok(Connection::Cancelled),
            () = tokio::time::sleep_until(deadline) => last = true,
            Ok(()) = changes.changed() => {}
        }
    }
}

/// Туннель после записи `written`, как его показывает ядро.
enum Seen {
    /// Запись ещё не применена.
    Pending,
    /// Ядро на новом адресе, рукопожатия нет.
    Applied,
    Connected,
    /// Туннелем занялся пользователь: в записи другой сервер, либо включённый туннель выключен.
    Taken,
}

/// Связь доказывает рукопожатие, которого до записи не было, при ядре уже на новом адресе: до
/// применения рукопожатие — прежнего сервера. `state` не спрашивается: `running` у nativewg ставит
/// NDMS через несколько секунд после рукопожатия (стенд KN-1810, NDMS 5.2.2), и работающий туннель
/// казался бы молчащим.
///
/// Ошибка ядра кончает операцию сразу. Кроме двух: прежняя причина (правка её, может быть, снимет) и
/// «NDMS не отвечает» (это не о туннеле) — ошибки, лишь если пережили срок (`last`).
///
/// У выключенного до операции туннеля связи не бывает — ждать нечего.
fn look(tunnels: &[Tunnel], written: &ApplyResult, last: bool) -> Result<Seen, FreeVpnError> {
    let id = &written.tunnel_id;
    let before = &written.before;
    let t = tunnels
        .iter()
        .find(|t| t.id.to_string() == *id)
        .ok_or_else(|| FreeVpnError::TunnelGone(format!("туннель {id} не найден")))?;
    // Запись ложится в хранилище ядра до его ответа: другой адрес — уже не наш.
    if t.peer.endpoint != written.endpoint || (before.enabled && !t.enabled) {
        return Ok(Seen::Taken);
    }
    if !t.enabled {
        return Ok(Seen::Connected);
    }
    let failed = t.state == TunnelState::Error;
    let passing = t.reason == before.reason || t.reason.as_deref() == Some(NDMS_SILENT);
    let error = || FreeVpnError::TunnelError(t.reason.clone().unwrap_or_default());
    if failed && !passing {
        return Err(error());
    }
    let moved = written
        .endpoint
        .parse::<SocketAddr>()
        .is_ok_and(|ep| t.endpoint == Some(ep));
    if moved && t.handshake.is_some() && t.handshake != before.handshake {
        return Ok(Seen::Connected);
    }
    if failed && last {
        return Err(error());
    }
    Ok(if moved { Seen::Applied } else { Seen::Pending })
}

/// Регистрирует основной аккаунт WARP в координируемой отслеживаемой задаче через `pendingRegister`
/// с немедленной записью на диск, чтобы отмена или обрыв клиента не теряли регистрацию и не плодили дубли.
pub(super) async fn register_primary_account_cancellable(
    runtime: &ScannerRuntime,
    st: &St,
    relay_url: &str,
    api_route: Option<(String, Vec<String>)>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<Option<WarpAccount>, FreeVpnError> {
    if *cancel_rx.borrow() {
        return Ok(None);
    }
    let st_check = st.clone();
    let st_c = st.clone();
    let relay_c = relay_url.to_owned();
    let route_c = api_route;
    let rx = runtime.start_or_join_registration(
        InFlightRegKind::Primary,
        move || {
            st_check
                .data()
                .account
                .filter(|a| !a.private_key.trim().is_empty() && !a.public_key.trim().is_empty())
        },
        move || async move {
            let secret = warp_http::random_secret_bytes()?;
            let reg_res = warp_http::register_persisted_slot(
                &st_c.fetch,
                &st_c.store,
                &relay_c,
                secret,
                unix_now(),
                route_c.clone(),
            )
            .await;
            if !st_c.data().pending_retire.is_empty() {
                st_c.wake_retire(route_c.clone());
            }
            let acct = reg_res?;
            let to_store = acct.clone();
            let saved = {
                let _op_lock = st_c.op_lock.lock().await;
                st_c.update(move |d| {
                    if d.account.is_some() {
                        return Ok(false);
                    }
                    d.pending_register = None;
                    d.account = Some(to_store);
                    Ok(true)
                })
                .await
            };
            match saved {
                Ok(true) => {
                    st_c.publish("account_registered").await;
                    Ok(acct)
                }
                Ok(false) => {
                    retire_pending_register_and_clear(
                        &st_c,
                        &acct,
                        route_c,
                        "дублирующая основная регистрация WARP",
                    )
                    .await;
                    st_c.data().account.ok_or_else(|| {
                        FreeVpnError::NoAccount("учётная запись WARP недоступна".to_owned())
                    })
                }
                Err(err) => {
                    retire_pending_register_and_clear(
                        &st_c,
                        &acct,
                        route_c,
                        "несохранённая основная регистрация WARP",
                    )
                    .await;
                    Err(err)
                }
            }
        },
    );
    await_in_flight_reg(rx, Some(cancel_rx)).await
}

/// Выполняет один шаг `awgm-warpscout` для стадии `Search` или `Masking`, собирая
/// дедуплицированные и отсортированные `hits` и публикуя ход в поток при наличии зрителей.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_get_warp_scan_step(
    runtime: &ScannerRuntime,
    st: &St,
    binary: &Path,
    run_id: u64,
    params: &ScanParams,
    cancel_rx: &mut watch::Receiver<bool>,
    hard_deadline: Instant,
    last_pub: &mut Instant,
    found: &mut MaskSearch,
) -> Result<ProcessOutcome, FreeVpnError> {
    let (pub_tx, mut pub_rx) = tokio::sync::mpsc::unbounded_channel::<GetWarpStatus>();
    let st_pub = st.clone();
    let pub_task = tokio::spawn(async move {
        while let Some(snap) = pub_rx.recv().await {
            if st_pub.should_publish_streams() {
                st_pub.publish_get_warp_stream(&snap).await;
            }
        }
    });

    let mut cur_done = 0u32;
    let mut cur_total = 0u32;

    let res = run_warpscout_process(
        binary,
        params,
        cancel_rx,
        hard_deadline,
        runtime.kill_grace(),
        |ev| {
            found.on_event(&ev, params);
            let mut is_immediate = false;
            match ev.kind.as_str() {
                "start" => {
                    cur_total = ev.total;
                    is_immediate = true;
                }
                "progress" => {
                    cur_done = ev.done;
                    cur_total = ev.total;
                }
                "hit" => is_immediate = true,
                "reject" => return,
                "done" => {
                    cur_done = ev.scanned;
                    is_immediate = true;
                }
                _ => {}
            }
            let snap = runtime.update_get_warp(|gw| {
                gw.set_scan_progress(run_id, cur_done, cur_total, found.current().hits.len() as u32);
                gw.status().clone()
            });
            let now = Instant::now();
            if is_immediate || now.duration_since(*last_pub) >= STREAM_PROGRESS_THROTTLE {
                *last_pub = now;
                let _ = pub_tx.send(snap);
            }
        },
    )
    .await;

    drop(pub_tx);
    let _ = pub_task.await;
    res
}

/// Стадия 4 получения: создание включённого туннеля общим путём `api::warp_create_unified`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn create_warp_tunnel_stage(
    runtime: &ScannerRuntime,
    st: &St,
    run_id: u64,
    req: &GetWarpRequest,
    api_route: Option<(String, Vec<String>)>,
    best_hit: &Hit,
    selected_awg: &AwgParams,
    scrubber: SecretScrubber,
    cancel_rx: &mut watch::Receiver<bool>,
) -> StepOutcome {
    if *cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }
    let apply_req = ApplyRequest {
        action: "create".to_owned(),
        endpoint: best_hit.endpoint.clone(),
        colo: best_hit.colo.clone(),
        mode: req.mode,
        target_id: String::new(),
        name: req.name.clone(),
        address_v4: req.address_v4.clone(),
        protocol: "awg".to_owned(),
        awg: Some(selected_awg.clone()),
        reuse_account: req.reuse_account.unwrap_or(false),
    };
    let opts = WarpCreateOptions {
        req: apply_req,
        explicit_route: api_route,
        relay_url: req.relay_url.clone(),
        now: unix_now(),
        reuse_account: req.reuse_account,
        hold_op_lock: false,
        cancel_rx: Some(cancel_rx.clone()),
    };
    let st_post = st.clone();
    write_tunnel_stage(
        runtime,
        st,
        run_id,
        GetWarpStage::Create,
        best_hit,
        async move { api::warp_create_unified(&st_post, opts).await },
        scrubber,
        cancel_rx,
    )
    .await
}

/// Выполняет запись туннеля в ядро (стадии `create` и `swap`) в отслеживаемой фоновой задаче под
/// `in_flight_guard`. `stop_get_warp` не блокируется на ответе ядра (в это время новые мутации
/// отклоняются `409 scanner_busy` через `in_flight_creates > 0`); если ядро запись всё же приняло,
/// `set_late_result` переводит итог в `done`, поздняя ошибка уходит в журнал.
#[allow(clippy::too_many_arguments)]
pub(super) async fn write_tunnel_stage(
    runtime: &ScannerRuntime,
    st: &St,
    run_id: u64,
    stage: GetWarpStage,
    hit: &Hit,
    write: impl Future<Output = Result<Option<ApplyResult>, FreeVpnError>> + Send + 'static,
    scrubber: SecretScrubber,
    cancel_rx: &mut watch::Receiver<bool>,
) -> StepOutcome {
    let in_flight_guard = runtime.mark_create_in_flight();
    let (res_tx, mut res_rx) = oneshot::channel::<Result<Option<ApplyResult>, FreeVpnError>>();
    let st_bg = st.clone();
    let runtime_bg = runtime.clone();
    let hit = hit.clone();
    runtime.spawn_bg_task(async move {
        let _in_flight_guard = in_flight_guard;
        let Err(late) = res_tx.send(write.await) else {
            return;
        };
        match late {
            Ok(None) => return,
            Ok(Some(result)) => {
                runtime_bg.update_get_warp(|gw| gw.set_late_result(run_id, &hit, result, unix_now()));
            }
            Err(err) => {
                let msg = scrubber.redact(&err.to_string());
                log::warn(format_args!(
                    "операция «Получить WARP» отменена на этапе {stage:?}, запись туннеля кончилась ошибкой: {msg}"
                ));
                if !matches!(err, FreeVpnError::OutcomeUnknown(_)) {
                    return;
                }
                runtime_bg.update_get_warp(|gw| {
                    gw.set_late_unknown(run_id, stage, &err, &msg, unix_now())
                });
            }
        }
        st_bg.publish("get_warp_finished").await;
        if st_bg.should_publish_streams() {
            let snap = runtime_bg.update_get_warp(|gw| gw.status().clone());
            st_bg.publish_get_warp_stream(&snap).await;
        }
    });

    let map_res = |r: Result<Option<ApplyResult>, FreeVpnError>| match r {
        Ok(Some(result)) => StepOutcome::Done(result),
        Err(err) => StepOutcome::Failed(stage, err),
        Ok(None) => StepOutcome::Cancelled,
    };
    loop {
        if *cancel_rx.borrow() {
            res_rx.close();
            return res_rx.try_recv().map(map_res).unwrap_or(StepOutcome::Cancelled);
        }
        tokio::select! {
            biased;
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() {
                    res_rx.close();
                    return res_rx.try_recv().map(map_res).unwrap_or(StepOutcome::Cancelled);
                }
            }
            received = &mut res_rx => {
                return received.map(map_res).unwrap_or(StepOutcome::Cancelled);
            }
        }
    }
}
