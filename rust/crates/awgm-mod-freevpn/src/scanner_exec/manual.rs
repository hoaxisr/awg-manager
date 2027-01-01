//! Ручной прогон: подготовка, запуск задачи и отмена.

use super::*;

impl ScannerRuntime {
    async fn publish_manual_event(&self, st: &St, kind: StartingKind, suffix: &str) {
        match kind {
            StartingKind::Scan => {
                let snap = self.scan_status();
                st.publish(&format!("scan_{suffix}")).await;
                if st.should_publish_streams() {
                    st.publish_scan_stream(&snap).await;
                }
            }
            StartingKind::FindJunk => {
                let snap = self.find_junk_status();
                st.publish(&format!("find_junk_{suffix}")).await;
                if st.should_publish_streams() {
                    st.publish_find_junk_stream(&snap).await;
                }
            }
        }
    }

    pub(super) async fn finish_manual_preparing(
        &self,
        st: &St,
        kind: StartingKind,
        start_seq: u64,
        run_id: u64,
        err: Option<&FreeVpnError>,
    ) {
        {
            let mut g = self.lock_inner();
            if g.starting.as_ref().is_some_and(|s| s.seq == start_seq) {
                g.starting = None;
            }
            let now = unix_now();
            let (code, msg, aborted) = match err {
                Some(e) => (Some(e.code()), Some(e.to_string()), false),
                None => (None, None, true),
            };
            match kind {
                StartingKind::Scan => {
                    g.scan.finish(run_id, code, msg, aborted, now);
                }
                StartingKind::FindJunk => {
                    g.find_junk.finish(run_id, code, msg, aborted, now);
                }
            }
        }
        self.publish_manual_event(st, kind, "finished").await;
    }

    /// Общая стадия подготовки для `start_scan` и `start_find_junk`:
    /// фиксирует `running: true, stage: preparing` до сетевых вызовов (видно в `/state`),
    /// защищает ключи без удержания `op_lock` поверх сети и подбирает/регистрирует `scanAccount`.
    pub(super) async fn prepare_manual_run(
        &self,
        st: &St,
        prep: ManualPrepKind<'_>,
        now_unix: i64,
        op_label: &str,
    ) -> Result<Option<PreparedManualRun>, FreeVpnError> {
        let Some(binary) = self.binary_path() else {
            return Err(FreeVpnError::ScannerUnavailable(
                ERR_SCANNER_UNAVAILABLE.to_owned(),
            ));
        };
        let (kind, req_ifname, custom_i1_required) = match prep {
            ManualPrepKind::Scan { ifname } => (StartingKind::Scan, ifname, false),
            ManualPrepKind::FindJunk { norm } => (
                StartingKind::FindJunk,
                norm.ifname.as_str(),
                norm.i1_profile == "custom",
            ),
        };

        // Короткий `op_lock` только на чтение состояния, проверку занятости и перевод в `preparing`.
        let (data, initial_primary_pub, start_seq, run_id, mut start_cancel_rx, done_tx) = {
            let _op_lock = st.op_lock.lock().await;
            let data = st.data();
            let Some(primary) = &data.account else {
                return Err(FreeVpnError::NoAccount(
                    "учётная запись WARP не зарегистрирована".to_owned(),
                ));
            };
            if custom_i1_required && data.config.awg.i1.trim().is_empty() {
                return Err(FreeVpnError::InvalidInput(
                    "для режима custom сначала задайте сигнатуру I1 в настройках маскировки"
                        .to_owned(),
                ));
            }
            let primary_pub = primary.public_key.clone();
            let mut protected_keys = vec![primary_pub.clone()];
            if let Some(scan_acct) = &data.scan_account
                && !scan_acct.public_key.is_empty()
                && scan_acct.public_key != primary_pub
            {
                protected_keys.push(scan_acct.public_key.clone());
            }
            let mut g = self.lock_inner();
            if g.closing {
                return Err(FreeVpnError::ScannerUnavailable(
                    "модуль останавливается".to_owned(),
                ));
            }
            if g.is_any_busy() {
                return Err(FreeVpnError::ScannerBusy(
                    "сканирование или подбор маскировки уже выполняется".to_owned(),
                ));
            }
            let run_id = match prep {
                ManualPrepKind::Scan { .. } => g.scan.begin_preparing(now_unix),
                ManualPrepKind::FindJunk { norm } => g.find_junk.begin_preparing(norm, now_unix),
            };
            g.next_start_seq = g.next_start_seq.wrapping_add(1);
            let seq = g.next_start_seq;
            let (cancel_tx, cancel_rx) = watch::channel(false);
            let (done_tx, done_rx) = watch::channel(false);
            g.starting = Some(StartingRun {
                kind,
                seq,
                run_id,
                cancelled: false,
                cancel_tx,
                done_rx,
                protected_keys,
            });
            (data, primary_pub, seq, run_id, cancel_rx, done_tx)
        };
        let starting_guard = StartingGuard {
            inner: self.inner.clone(),
            st: st.clone(),
            seq: start_seq,
            kind,
            run_id,
            done_tx,
        };

        // Публикуем старт сразу, чтобы `/state` видел стадию подготовки (`preparing`).
        self.publish_manual_event(st, kind, "started").await;

        let prep_res: Result<
            Option<(ModuleData, SnapshotDir, ResolvedScanRoute, WarpAccount)>,
            FreeVpnError,
        > = async {
            if *start_cancel_rx.borrow() {
                if self.lock_inner().closing {
                    return Err(FreeVpnError::ScannerUnavailable(
                        "модуль останавливается".to_owned(),
                    ));
                }
                return Ok(None);
            }
            let snapshot = tokio::select! {
                biased;
                _ = start_cancel_rx.changed() => {
                    if self.lock_inner().closing {
                        return Err(FreeVpnError::ScannerUnavailable(
                            "модуль останавливается".to_owned(),
                        ));
                    }
                    return Ok(None);
                }
                res = st.snapshot_with_routes(&data, false) => res?,
            };
            let resolved_route = scan_route::resolve(&snapshot, req_ifname, &data.config.scan_interface)?;
            if custom_i1_required && !resolved_route.outer_tunnel.as_ref().is_some_and(|t| t.is_warp)
            {
                let _ = signature_hex_runtime(&data.config.awg, MAX_SCAN_SIGNATURE_RAW_BYTES)?;
            }
            {
                let g = self.lock_inner();
                if g.closing {
                    return Err(FreeVpnError::ScannerUnavailable(
                        "модуль останавливается".to_owned(),
                    ));
                }
                if g.starting
                    .as_ref()
                    .is_none_or(|s| s.seq != start_seq || s.cancelled)
                {
                    return Ok(None);
                }
            }
            let Some(scan_account) = resolve_or_register_scan_account_cancellable(
                self,
                st,
                &data,
                &snapshot,
                resolved_route.outer_tunnel.as_ref(),
                None,
                Some(&mut start_cancel_rx),
                now_unix,
                op_label,
                // Ручной скан — секунды, подбор маскировки — минуты.
                kind == StartingKind::Scan,
            )
            .await?
            else {
                if self.lock_inner().closing {
                    return Err(FreeVpnError::ScannerUnavailable(
                        "модуль останавливается".to_owned(),
                    ));
                }
                return Ok(None);
            };
            self.add_starting_protected_key(start_seq, &scan_account.public_key);

            // Короткий `op_lock` при переходе к активному прогону: сверяем актуальность аккаунта и настроек.
            let fresh_data = {
                let _op_lock = st.op_lock.lock().await;
                st.data()
            };
            if fresh_data.account.as_ref().map(|a| a.public_key.as_str())
                != Some(initial_primary_pub.as_str())
            {
                return Err(FreeVpnError::Conflict(
                    "учётная запись WARP изменилась во время подготовки — повторите запуск"
                        .to_owned(),
                ));
            }
            let scan_key_valid = fresh_data
                .account
                .as_ref()
                .is_some_and(|a| a.public_key == scan_account.public_key)
                || fresh_data
                    .scan_account
                    .as_ref()
                    .is_some_and(|a| a.public_key == scan_account.public_key);
            if !scan_key_valid {
                return Err(FreeVpnError::Conflict(
                    "ключ сканера WARP изменился во время подготовки — повторите запуск".to_owned(),
                ));
            }
            if req_ifname.trim().is_empty()
                && fresh_data.config.scan_interface != data.config.scan_interface
            {
                return Err(FreeVpnError::Conflict(
                    "интерфейс сканирования изменился во время подготовки — повторите запуск"
                        .to_owned(),
                ));
            }
            if custom_i1_required {
                if fresh_data.config.awg.i1.trim().is_empty() {
                    return Err(FreeVpnError::InvalidInput(
                        "для режима custom сначала задайте сигнатуру I1 в настройках маскировки"
                            .to_owned(),
                    ));
                }
                if !resolved_route.outer_tunnel.as_ref().is_some_and(|t| t.is_warp) {
                    let _ =
                        signature_hex_runtime(&fresh_data.config.awg, MAX_SCAN_SIGNATURE_RAW_BYTES)?;
                }
            }
            Ok(Some((fresh_data, snapshot, resolved_route, scan_account)))
        }
        .await;

        match prep_res {
            Ok(Some((fresh_data, snapshot, resolved_route, scan_account))) => {
                Ok(Some(PreparedManualRun {
                    binary,
                    run_id,
                    start_seq,
                    fresh_data,
                    snapshot,
                    resolved_route,
                    scan_account,
                    _starting_guard: starting_guard,
                }))
            }
            Ok(None) => {
                self.finish_manual_preparing(st, kind, start_seq, run_id, None)
                    .await;
                Ok(None)
            }
            Err(e) => {
                self.finish_manual_preparing(st, kind, start_seq, run_id, Some(&e))
                    .await;
                Err(e)
            }
        }
    }

    /// Атомарно переводит подготовленный ручной прогон в активный и публикует смену стадии.
    pub(super) async fn activate_manual_task<S, Act, Spawn>(
        &self,
        st: &St,
        kind: StartingKind,
        start_seq: u64,
        run_id: u64,
        activate: Act,
        spawn_task: Spawn,
    ) -> Result<Option<S>, FreeVpnError>
    where
        Act: FnOnce(&mut ScannerInner) -> (S, ActiveKind),
        Spawn: FnOnce(watch::Receiver<bool>, oneshot::Receiver<()>) -> JoinHandle<()>,
    {
        enum Ready<S> {
            Closing(FreeVpnError),
            Cancelled,
            Activated(S, ActiveKind, watch::Receiver<bool>),
        }
        // Короткий `op_lock` для взаимоисключения с `account/*` и `/apply` (без удержания поверх сети).
        let (initial_status, started_tx) = {
            let _op_lock = st.op_lock.lock().await;
            let mut task_slot = self.task.lock().await;
            let ready = {
                let mut g = self.lock_inner();
                if g.closing {
                    Ready::Closing(FreeVpnError::ScannerUnavailable(
                        "модуль останавливается".to_owned(),
                    ))
                } else if g
                    .starting
                    .as_ref()
                    .is_none_or(|s| s.seq != start_seq || s.cancelled)
                {
                    Ready::Cancelled
                } else {
                    let (snap, active_kind) = activate(&mut g);
                    let (cancel_tx, cancel_rx) = watch::channel(false);
                    g.active_kind = Some(active_kind);
                    g.active_cancel = Some(cancel_tx);
                    g.starting = None;
                    Ready::Activated(snap, active_kind, cancel_rx)
                }
            };
            match ready {
                Ready::Closing(err) => {
                    drop(task_slot);
                    drop(_op_lock);
                    self.finish_manual_preparing(st, kind, start_seq, run_id, Some(&err))
                        .await;
                    return Err(err);
                }
                Ready::Cancelled => {
                    drop(task_slot);
                    drop(_op_lock);
                    self.finish_manual_preparing(st, kind, start_seq, run_id, None)
                        .await;
                    return Ok(None);
                }
                Ready::Activated(snap, active_kind, cancel_rx) => {
                    let (started_tx, started_rx) = oneshot::channel::<()>();
                    let handle = spawn_task(cancel_rx, started_rx);
                    *task_slot = Some(ActiveTask {
                        kind: active_kind,
                        handle,
                    });
                    (snap, started_tx)
                }
            }
        };
        self.publish_manual_event(st, kind, "stage").await;
        let _ = started_tx.send(());
        Ok(Some(initial_status))
    }

    pub(super) fn cancel_manual_target(
        &self,
        kind: StartingKind,
        expected_run_id: Option<u64>,
    ) -> (Option<ActiveKind>, Option<watch::Receiver<bool>>) {
        let mut g = self.lock_inner();
        let mut prep_done = None;
        if let Some(ref mut s) = g.starting
            && s.kind == kind
            && expected_run_id.is_none_or(|wanted| wanted == s.run_id)
        {
            s.cancelled = true;
            let _ = s.cancel_tx.send(true);
            prep_done = Some(s.done_rx.clone());
        }
        let matched = match (kind, g.active_kind) {
            (StartingKind::Scan, Some(ActiveKind::Scan(id)))
                if expected_run_id.is_none_or(|wanted| wanted == id) =>
            {
                Some(ActiveKind::Scan(id))
            }
            (StartingKind::FindJunk, Some(ActiveKind::FindJunk(id)))
                if expected_run_id.is_none_or(|wanted| wanted == id) =>
            {
                Some(ActiveKind::FindJunk(id))
            }
            _ => None,
        };
        if matched.is_some()
            && let Some(tx) = &g.active_cancel
        {
            let _ = tx.send(true);
        }
        (matched, prep_done)
    }
}
