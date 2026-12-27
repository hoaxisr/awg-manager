//! Прогон сканера эндпоинтов.

use super::*;

impl ScannerRuntime {
    /// Запускает ручной скан WARP через `AWGM_MODULE_DIR/bin/awgm-warpscout` (B20–B25, B28–B30).
    pub async fn start_scan(
        &self,
        st: St,
        req: ScanRequest,
        salt: u64,
        now_unix: i64,
    ) -> Result<ScanStatus, FreeVpnError> {
        validate_scan_request_inputs(&req)?;
        let Some(prep) = self
            .prepare_manual_run(
                &st,
                ManualPrepKind::Scan {
                    ifname: &req.ifname,
                },
                now_unix,
                "скан WARP",
            )
            .await?
        else {
            return Ok(self.scan_status());
        };

        let filters = normalize_filters(req.filters.clone());
        let outer_warp = prep.resolved_route.outer_tunnel;
        let nested = outer_warp.as_ref().is_some_and(|t| t.is_warp);
        let budget_ms = if req.override_awg.is_none() {
            adaptive_budget_ms(&filters, nested)
        } else {
            0
        };
        let build_res = (|| {
            let mut awg = resolve_awg_for_conf(
                &prep.fresh_data.config.awg,
                req.override_awg.as_ref(),
                filters.protocol,
            )?;
            if nested {
                // Длинную сигнатуру движок получит укороченной — такой её и показываем.
                awg = fit_signature_runtime(awg, NESTED_SIGNATURE_MAX)?;
            }
            let build_ctx = ScanBuildContext {
                ifname: &prep.resolved_route.ifname,
                outer_warp: outer_warp.as_ref(),
                exclude_endpoints: &[],
                used_ipv4: prep.snapshot.used_ipv4(),
                salt,
                // По отброшенным видно, работает ли маскировка и почему нет находок.
                emit_rejects: true,
            };
            let params =
                build_scan_params_for_route(&req, &prep.scan_account, &awg, &build_ctx)?;
            Ok::<_, FreeVpnError>((awg, params))
        })();
        let (awg, params) = match build_res {
            Ok(v) => v,
            Err(e) => {
                self.finish_manual_preparing(
                    &st,
                    StartingKind::Scan,
                    prep.start_seq,
                    prep.run_id,
                    Some(&e),
                )
                .await;
                return Err(e);
            }
        };

        let run_id = prep.run_id;
        let scan_pub_key = prep.scan_account.public_key.clone();
        let binary = prep.binary;
        let step0_awg = (filters.protocol == Protocol::Awg).then_some(awg);
        let runtime_clone = self.clone();
        let st_clone = st.clone();

        match self
            .activate_manual_task(
                &st,
                StartingKind::Scan,
                prep.start_seq,
                run_id,
                |g| {
                    g.scan.activate_prepared(run_id, scan_pub_key);
                    (g.scan.status().clone(), ActiveKind::Scan(run_id))
                },
                |cancel_rx, started_rx| {
                    tokio::spawn(async move {
                        runtime_clone
                            .execute_scan_task(
                                st_clone,
                                binary,
                                run_id,
                                params,
                                step0_awg,
                                budget_ms,
                                cancel_rx,
                                started_rx,
                            )
                            .await;
                    })
                },
            )
            .await?
        {
            Some(status) => Ok(status),
            None => Ok(self.scan_status()),
        }
    }

    // Фоновая задача сканера принимает зафиксированные параметры запуска по значению без лишней обёртки.
    #[allow(clippy::too_many_arguments)]
    async fn execute_scan_task(
        &self,
        st: St,
        binary: PathBuf,
        run_id: u64,
        params: ScanParams,
        step0_awg: Option<AwgParams>,
        budget_ms: u32,
        mut cancel_rx: watch::Receiver<bool>,
        started_rx: oneshot::Receiver<()>,
    ) {
        let _ = started_rx.await;
        let started = Instant::now();
        let mut last_pub = Instant::now()
            .checked_sub(STREAM_PROGRESS_THROTTLE)
            .unwrap_or_else(Instant::now);

        let mut run_error: Option<(String, String)> = None;
        let mut was_cancelled = false;
        let mut last_done: Option<EngineEvent> = None;

        let step0_deadline = Instant::now()
            + Duration::from_millis(u64::from(params.deadline_ms))
            + HARD_DEADLINE_GRACE;

        let step0_res = self
            .run_single_scan_step(
                &st,
                &binary,
                run_id,
                &params,
                step0_awg.clone(),
                budget_ms > 0,
                &mut cancel_rx,
                step0_deadline,
                &mut last_pub,
                &mut last_done,
            )
            .await;

        match step0_res {
            Ok(ProcessOutcome::Cancelled) => {
                was_cancelled = true;
            }
            Err(e) => {
                run_error = Some((e.code().to_owned(), e.to_string()));
            }
            Ok(ProcessOutcome::Completed) => {
                let convincing = self.lock_inner().scan.masks().current().is_convincing();
                if let Some(base_awg) = step0_awg
                    && !convincing
                    && !*cancel_rx.borrow()
                {
                    let mut planner = AdaptivePlanner::new(&base_awg, budget_ms);
                    if !planner.is_empty() {
                        let stage_snap = {
                            let mut g = self.lock_inner();
                            g.scan.set_stage(run_id, ScanStage::Masking);
                            g.scan.status().clone()
                        };
                        st.publish("scan_stage").await;
                        if st.should_publish_streams() {
                            st.publish_scan_stream(&stage_snap).await;
                        }
                    }
                    loop {
                        if *cancel_rx.borrow() {
                            was_cancelled = true;
                            break;
                        }
                        let trial = match planner.next_trial(&params) {
                            Ok(Some(t)) => t,
                            Ok(None) => break,
                            Err(e) => {
                                run_error = Some((e.code().to_owned(), e.to_string()));
                                break;
                            }
                        };
                        let step_res = self
                            .run_single_scan_step(
                                &st,
                                &binary,
                                run_id,
                                &trial.params,
                                Some(trial.candidate),
                                true,
                                &mut cancel_rx,
                                trial.hard_deadline,
                                &mut last_pub,
                                &mut last_done,
                            )
                            .await;
                        match step_res {
                            Ok(ProcessOutcome::Cancelled) => {
                                was_cancelled = true;
                                break;
                            }
                            Ok(ProcessOutcome::Completed) => {
                                if self.lock_inner().scan.masks().current().is_convincing() {
                                    break;
                                }
                            }
                            Err(e) => {
                                if planner.budget_expired() && !*cancel_rx.borrow() {
                                    break;
                                }
                                // Подбор не удался, но серверы уже есть — они и остаются итогом.
                                if self.lock_inner().scan.keep_hits_on_trial_error(run_id) {
                                    log::warn(format_args!("подбор маскировки прерван: {e}"));
                                    break;
                                }
                                run_error = Some((e.code().to_owned(), e.to_string()));
                                break;
                            }
                        }
                    }
                }
            }
        }

        let final_status = {
            let mut g = self.lock_inner();
            if let Some(done_ev) = last_done {
                let elapsed_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
                g.scan.set_totals(run_id, done_ev.scanned, elapsed_ms);
            }
            let (err_code, err_msg) = match &run_error {
                Some((code, msg)) => (Some(code.as_str()), Some(msg.clone())),
                None => (None, None),
            };
            g.scan
                .finish(run_id, err_code, err_msg, was_cancelled, unix_now());
            if g.active_kind == Some(ActiveKind::Scan(run_id)) {
                g.active_kind = None;
                g.active_cancel = None;
            }
            g.scan.status().clone()
        };

        if let Some((_, ref err)) = run_error {
            log::warn(format_args!("скан WARP завершился ошибкой: {err}"));
        }
        // Инвалидируем `freevpn.state` при завершении/остановке/ошибке скана.
        st.publish("scan_finished").await;
        if st.should_publish_streams() {
            st.publish_scan_stream(&final_status).await;
        }
    }

    // Один шаг запуска `awgm-warpscout` принимает ссылки на состояние адаптивного цикла без клонирования.
    #[allow(clippy::too_many_arguments)]
    async fn run_single_scan_step(
        &self,
        st: &St,
        binary: &Path,
        run_id: u64,
        params: &ScanParams,
        awg: Option<AwgParams>,
        defer_done: bool,
        cancel_rx: &mut watch::Receiver<bool>,
        hard_deadline: Instant,
        last_pub: &mut Instant,
        last_done: &mut Option<EngineEvent>,
    ) -> Result<ProcessOutcome, FreeVpnError> {
        self.lock_inner().scan.begin_mask(run_id, awg);
        let (pub_tx, mut pub_rx) = tokio::sync::mpsc::unbounded_channel::<ScanStatus>();
        let st_pub = st.clone();
        let pub_task = tokio::spawn(async move {
            while let Some(snap) = pub_rx.recv().await {
                if st_pub.should_publish_streams() {
                    st_pub.publish_scan_stream(&snap).await;
                }
            }
        });

        let res = run_warpscout_process(
            binary,
            params,
            cancel_rx,
            hard_deadline,
            self.kill_grace,
            |mut ev| {
                if ev.kind == "done" && defer_done {
                    // Итог всего скана подведёт `execute_scan_task`, прогону нужно число проверенных.
                    *last_done = Some(ev.clone());
                    ev.aborted = false;
                    ev.elapsed_ms = 0;
                }
                let is_immediate = matches!(ev.kind.as_str(), "start" | "hit" | "done" | "error");
                let mut g = self.lock_inner();
                if !g.scan.on_event(run_id, &ev, params) {
                    return;
                }
                let now = Instant::now();
                if is_immediate || now.duration_since(*last_pub) >= STREAM_PROGRESS_THROTTLE {
                    *last_pub = now;
                    let _ = pub_tx.send(g.scan.status().clone());
                }
            },
        )
        .await;

        drop(pub_tx);
        let _ = pub_task.await;
        res
    }

    /// Останавливает активный ручной скан (идемпотентно), гарантированно завершая процесс
    /// и сохраняя уже найденные узлы (B23, B25), без вмешательства в новый прогон.
    pub async fn stop_scan(&self) -> ScanStatus {
        self.stop_scan_for_run(None).await
    }

    /// Останавливает ручной скан (при заданном `expected_run_id` — только совпадающий прогон, B25).
    pub async fn stop_scan_for_run(&self, expected_run_id: Option<u64>) -> ScanStatus {
        let (active, prep_done) = self.cancel_manual_target(StartingKind::Scan, expected_run_id);
        if let Some(mut rx) = prep_done {
            let _ = rx.wait_for(|&done| done).await;
        }
        if let Some(kind) = active {
            self.stop_active_kind(kind).await;
        }
        self.scan_status()
    }
}
