//! Прогон `find-junk`.

use super::*;

impl ScannerRuntime {
    /// Запускает серию `find-junk` через `AWGM_MODULE_DIR/bin/awgm-warpscout` (B31–B36).
    pub async fn start_find_junk(
        &self,
        st: St,
        req: FindJunkRequest,
        salt: u64,
        now_unix: i64,
    ) -> Result<FindJunkStatus, FreeVpnError> {
        let norm = normalize_find_junk_request(req)?;
        let Some(prep) = self
            .prepare_manual_run(
                &st,
                ManualPrepKind::FindJunk { norm: &norm },
                now_unix,
                "подбор маскировки",
            )
            .await?
        else {
            return Ok(self.find_junk_status());
        };

        let run_id = prep.run_id;
        let binary = prep.binary;
        let scan_account = prep.scan_account;
        let scan_pub_key = scan_account.public_key.clone();
        let base_awg = prep.fresh_data.config.awg.clone();
        let scan_iface = prep.resolved_route.ifname;
        let scan_iface_for_coord = scan_iface.clone();
        let outer_warp = prep.resolved_route.outer_tunnel;
        let used_ipv4 = prep.snapshot.used_ipv4().to_vec();
        let sample = attempt_sample(norm.per_subnet, outer_warp.as_ref(), salt);
        let sample_size = sample.len() as u32;
        let runtime_clone = self.clone();
        let st_clone = st.clone();

        match self
            .activate_manual_task(
                &st,
                StartingKind::FindJunk,
                prep.start_seq,
                run_id,
                |g| {
                    g.find_junk.activate_prepared(run_id, scan_iface_for_coord, sample_size);
                    g.active_find_junk_key = Some(scan_pub_key);
                    (g.find_junk.status().clone(), ActiveKind::FindJunk(run_id))
                },
                |cancel_rx, started_rx| {
                    tokio::spawn(async move {
                        runtime_clone
                            .execute_find_junk_task(
                                st_clone,
                                binary,
                                run_id,
                                norm,
                                scan_account,
                                base_awg,
                                scan_iface,
                                outer_warp,
                                used_ipv4,
                                sample,
                                salt,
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
            None => Ok(self.find_junk_status()),
        }
    }

    // Фоновая задача подбора маскировки принимает неизменяемый снимок параметров запуска по значению.
    #[allow(clippy::too_many_arguments)]
    async fn execute_find_junk_task(
        &self,
        st: St,
        binary: PathBuf,
        run_id: u64,
        norm: FindJunkRequest,
        scan_account: WarpAccount,
        base_awg: AwgParams,
        pinned_iface: String,
        outer_warp: Option<TunnelRef>,
        used_ipv4: Vec<String>,
        sample: Vec<String>,
        salt: u64,
        mut cancel_rx: watch::Receiver<bool>,
        started_rx: oneshot::Receiver<()>,
    ) {
        let _ = started_rx.await;
        let outer_is_warp = outer_warp.as_ref().is_some_and(|t| t.is_warp);

        let mut run_error: Option<(String, String)> = None;
        let mut was_cancelled = false;

        let mut tried = BTreeSet::new();
        for attempt_num in 1..=norm.max_attempts {
            if *cancel_rx.borrow() {
                was_cancelled = true;
                break;
            }
            let mut attempt_salt =
                salt.wrapping_add(u64::from(attempt_num).wrapping_mul(0x9e37_79b9));
            // `auto` — виды-генераторы по кругу (B89), остальные серии идут одним видом.
            let profile = if norm.i1_profile == "auto" {
                GENERATED_PROFILES[(attempt_num as usize - 1) % GENERATED_PROFILES.len()]
            } else {
                norm.i1_profile.as_str()
            };
            // Испробованное сочетание вида и мусора не повторяется: мусора 16 605, попыток — не больше 30.
            let candidate = loop {
                match generate_find_junk_candidate(profile, &base_awg, attempt_salt) {
                    Ok((awg, used))
                        if !tried.insert((used.clone(), awg.jc, awg.jmin, awg.jmax)) =>
                    {
                        attempt_salt = attempt_salt.wrapping_add(1);
                    }
                    other => break other,
                }
            };
            let (awg, used_profile) = match candidate {
                Ok(v) => v,
                Err(e) => {
                    run_error = Some((e.code().to_owned(), e.to_string()));
                    break;
                }
            };

            let progress_snap = {
                let mut g = self.lock_inner();
                g.find_junk.set_current_attempt(run_id, attempt_num);
                g.find_junk.status().clone()
            };
            if st.should_publish_streams() {
                st.publish_find_junk_stream(&progress_snap).await;
            }

            let attempt_req = ScanRequest {
                filters: Filters {
                    protocol: Protocol::Awg,
                    ..Filters::default()
                },
                max_hits: sample.len() as u32,
                max_candidates: sample.len() as u32,
                timeout_ms: 1500,
                endpoints: sample.clone(),
                ifname: pinned_iface.clone(),
                override_awg: None,
            };

            let build_ctx = ScanBuildContext {
                ifname: &pinned_iface,
                outer_warp: outer_warp.as_ref(),
                exclude_endpoints: &[],
                used_ipv4: &used_ipv4,
                salt: attempt_salt,
                emit_rejects: false,
            };
            let mut params =
                match build_scan_params_for_route(&attempt_req, &scan_account, &awg, &build_ctx) {
                    Ok(p) => p,
                    Err(e) => {
                        run_error = Some((e.code().to_owned(), e.to_string()));
                        break;
                    }
                };
            params.ifname = pinned_iface.clone();
            params.deadline_ms = find_junk_deadline_ms(sample.len(), outer_is_warp);
            if !outer_is_warp {
                params.concurrency = 24;
                params.pps = 120;
                params.durability_pings = 3;
                params.durability_interval_ms = 120;
            }

            let attempt_started = Instant::now();
            let expected_total = sample.len() as u32;
            let mut total = expected_total;
            let mut hit_endpoints = BTreeSet::new();
            let mut ping_sum: u64 = 0;
            let mut ping_count: u64 = 0;
            let mut saw_done = false;
            let mut done_scanned = 0u32;
            let mut done_aborted = false;

            let hard_deadline = Instant::now()
                + Duration::from_millis(u64::from(params.deadline_ms))
                + HARD_DEADLINE_GRACE;

            let outcome = run_warpscout_process(
                &binary,
                &params,
                &mut cancel_rx,
                hard_deadline,
                self.kill_grace,
                |ev| match ev.kind.as_str() {
                    "start" => {
                        if ev.total > expected_total {
                            total = ev.total;
                        }
                    }
                    "hit" => {
                        let ep = ev.endpoint.trim();
                        if !ep.is_empty()
                            && hit_endpoints.insert(ep.to_owned())
                            && ev.ping_ms > 0
                        {
                            ping_sum = ping_sum.saturating_add(u64::from(ev.ping_ms));
                            ping_count += 1;
                        }
                    }
                    "done" => {
                        saw_done = true;
                        done_scanned = ev.scanned;
                        done_aborted = ev.aborted;
                    }
                    _ => {}
                },
            )
            .await;

            match outcome {
                Ok(ProcessOutcome::Cancelled) => {
                    was_cancelled = true;
                    break;
                }
                Err(e) => {
                    run_error = Some((e.code().to_owned(), e.to_string()));
                    break;
                }
                Ok(ProcessOutcome::Completed) => {}
            }

            if *cancel_rx.borrow() {
                was_cancelled = true;
                break;
            }

            if total == 0 {
                total = expected_total;
            }
            let working = (hit_endpoints.len() as u32).min(total);
            let complete = saw_done && !done_aborted && total > 0 && done_scanned >= total;
            let avg_ping_ms = ping_sum.checked_div(ping_count).unwrap_or(0) as u32;
            let duration_ms = attempt_started
                .elapsed()
                .as_millis()
                .min(u32::MAX as u128) as u32;

            let attempt = JunkAttempt {
                attempt: attempt_num,
                awg,
                profile: used_profile,
                working,
                scanned: done_scanned,
                total,
                pct: 0,
                avg_ping_ms,
                duration_ms,
                incomplete: !complete,
                good_enough: false,
            };

            let (stop_early, snap) = {
                let mut g = self.lock_inner();
                let stop_early = g.find_junk.record_attempt(run_id, attempt);
                (stop_early, g.find_junk.status().clone())
            };
            if st.should_publish_streams() {
                st.publish_find_junk_stream(&snap).await;
            }
            if stop_early {
                break;
            }
        }

        // Автоприменение лучшей завершённой попытки при `autoApply=true` и отсутствии ошибки (B33, B35).
        let mut applied_attempt = None;
        if run_error.is_none() && !was_cancelled && norm.auto_apply {
            let best_opt = {
                let g = self.lock_inner();
                g.find_junk
                    .status()
                    .best
                    .clone()
                    .filter(is_usable_junk_attempt)
            };
            if let Some(best) = best_opt {
                let _op_lock = st.op_lock.lock().await;
                let best_awg = best.awg.clone();
                match st
                    .update(move |d| {
                        let merged = merge_preserved_awg3(best_awg, &d.config.awg);
                        let valid = validate_awg_params(merged)?;
                        d.set_awg(valid);
                        Ok(())
                    })
                    .await
                {
                    Ok(()) => {
                        applied_attempt = Some(best.attempt);
                    }
                    Err(e) => {
                        run_error = Some((
                            e.code().to_owned(),
                            format!("не удалось сохранить подобранную маскировку: {e}"),
                        ));
                    }
                }
            }
        }

        let final_status = {
            let mut g = self.lock_inner();
            let (err_code, err_msg) = match &run_error {
                Some((code, msg)) => (Some(code.as_str()), Some(msg.clone())),
                None => (None, None),
            };
            g.find_junk
                .finish(run_id, err_code, err_msg, was_cancelled, unix_now());
            if let Some(att_no) = applied_attempt {
                g.find_junk.mark_applied_for_run(run_id, att_no);
            }
            if g.active_kind == Some(ActiveKind::FindJunk(run_id)) {
                g.active_kind = None;
                g.active_cancel = None;
                g.active_find_junk_key = None;
            }
            g.find_junk.status().clone()
        };

        if let Some((_, ref err)) = run_error {
            log::warn(format_args!("подбор маскировки завершился ошибкой: {err}"));
        }
        // Инвалидируем `freevpn.state` при завершении/остановке/ошибке/применении.
        if applied_attempt.is_some() {
            st.publish("find_junk_applied").await;
        }
        st.publish("find_junk_finished").await;
        if st.should_publish_streams() {
            st.publish_find_junk_stream(&final_status).await;
        }
    }

    /// Останавливает активный `find-junk` (идемпотентно), сохраняя лучшую завершённую попытку
    /// и `run_id` для ручного `POST /find-junk/apply` (B34), без вмешательства в новый прогон.
    pub async fn stop_find_junk(&self) -> FindJunkStatus {
        self.stop_find_junk_for_run(None).await
    }

    /// Останавливает `find-junk` (при заданном `expected_run_id` — только совпадающий прогон, B34).
    pub async fn stop_find_junk_for_run(&self, expected_run_id: Option<u64>) -> FindJunkStatus {
        let (active, prep_done) =
            self.cancel_manual_target(StartingKind::FindJunk, expected_run_id);
        if let Some(mut rx) = prep_done {
            let _ = rx.wait_for(|&done| done).await;
        }
        if let Some(kind) = active {
            self.stop_active_kind(kind).await;
        }
        self.find_junk_status()
    }
}

/// Выборка серверов одной серии; внешний WARP свой же адрес не проверяет (B31, B40).
fn attempt_sample(per_subnet: usize, outer_warp: Option<&TunnelRef>, salt: u64) -> Vec<String> {
    let outer_is_warp = outer_warp.is_some_and(|t| t.is_warp);
    let mut sample = build_sample_endpoints(per_subnet, outer_is_warp, salt);
    if let Some(outer) = outer_warp
        && outer.is_warp
        && let Some((host, _)) = outer.endpoint.trim().split_once(':')
        && let Some(outer_ip) = bare_ip_host(host)
    {
        sample.retain(|ep| ep.split_once(':').is_none_or(|(ip, _)| ip != outer_ip));
    }
    sample
}
