//! Конвейер «Получить WARP»: регистрация, перебор, выбор сервера, запись.

use awgm_proto::check::CheckMethod;

use super::*;

pub(super) async fn run_get_warp_pipeline(
    args: &mut GetWarpTaskArgs,
    scrubber: &mut SecretScrubber,
    found: &mut MaskSearch,
) -> StepOutcome {
    let st = args.st.clone();
    let runtime = args.runtime.clone();
    let run_id = args.run_id;
    let auto = args.auto.as_ref().map(|task| task.run.clone());
    let Some(binary) = args.binary.clone() else {
        let e = FreeVpnError::ScannerUnavailable(ERR_SCANNER_UNAVAILABLE.to_owned());
        return StepOutcome::Failed(GetWarpStage::Search, e);
    };

    // ── Стадия 1: аккаунт (регистрация основного слота при отсутствии + слот сканера) ──
    if *args.cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }
    let mut data = st.data();
    if let Some(acct) = &data.account {
        scrubber.push_account(acct);
    }
    if let Some(acct) = &data.scan_account {
        scrubber.push_account(acct);
    }
    let effective_api_route =
        api::effective_route(args.explicit_api_route.clone(), &data.config.warp_api_route);

    let snapshot = match st.snapshot_with_routes(&data, false).await {
        Ok(s) => s,
        Err(e) => return StepOutcome::Failed(GetWarpStage::Account, e),
    };
    let mut target = if args.req.target_id.is_empty() {
        None
    } else {
        match swap_target(&snapshot, &args.req.target_id) {
            Ok(t) => Some(t),
            Err(e) => return StepOutcome::Failed(GetWarpStage::Account, e),
        }
    };
    let id = &args.req.target_id;
    if let Some(tunnel) = snapshot.raw_tunnel(id) {
        args.undo.remember(&data, tunnel, false);
    }
    let resolved_route = match scan_route::resolve(&snapshot, &args.req.ifname, &data.config.scan_interface)
    {
        Ok(r) => r,
        Err(e) => return StepOutcome::Failed(GetWarpStage::Account, e),
    };
    if *args.cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }

    if data.account.is_none() && auto.is_none() {
        let reg_res = register_primary_account_cancellable(
            &runtime,
            &st,
            &args.req.relay_url,
            effective_api_route.clone(),
            &mut args.cancel_rx,
        )
        .await;
        match reg_res {
            Ok(None) => return StepOutcome::Cancelled,
            Ok(Some(acct)) => {
                scrubber.push_account(&acct);
                runtime.update_get_warp(|gw| {
                    gw.set_account_created(run_id);
                });
                data = st.data();
            }
            Err(e) => return StepOutcome::Failed(GetWarpStage::Account, e),
        }
    }
    if *args.cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }

    let outer_warp = resolved_route.outer_tunnel;
    let picked = if let Some(run) = &auto {
        let target_id = &args.req.target_id;
        let plan = plan_auto_scan_account(&data, snapshot.tunnels(), outer_warp.as_ref(), target_id);
        // Связь есть, а ключа, кроме туннельного, нет: такой поиск её рвёт, и за обрыв он один (B68).
        let link = has_link(run.cause) || run.slow.is_some();
        let key = args.undo.before.as_ref().and_then(|b| b.tunnel.public_key.clone());
        plan.and_then(|(acct, own)| {
            if own && run.slow.is_some() {
                return Err(FreeVpnError::KeyInUse {
                    message: "свободного ключа нет, а сервер быстрее ключом самого туннеля не ищем: \
                              такой поиск рвёт рабочую связь"
                        .to_owned(),
                    tunnels: Vec::new(),
                });
            }
            st.auto().book.search_key(target_id, key.as_deref().unwrap_or_default(), !own && !link);
            if st.auto().book.key_turn(target_id, own, link) {
                return Ok(Some(acct));
            }
            Err(FreeVpnError::KeyInUse {
                message: "свободного ключа нет, а ключом самого туннеля за этот обрыв уже искали: \
                          такой поиск рвёт связь"
                    .to_owned(),
                tunnels: Vec::new(),
            })
        })
    } else {
        resolve_or_register_scan_account_cancellable(
            &runtime,
            &st,
            &data,
            &snapshot,
            outer_warp.as_ref(),
            effective_api_route.clone(),
            Some(&mut args.cancel_rx),
            unix_now(),
            "получение WARP",
            true,
        )
        .await
    };
    let scan_account = match picked {
        Ok(None) => return StepOutcome::Cancelled,
        Ok(Some(acct)) => acct,
        Err(e) => return StepOutcome::Failed(GetWarpStage::Account, e),
    };
    scrubber.push_account(&scan_account);
    runtime.set_get_warp_active_key(run_id, Some(scan_account.public_key.clone()));

    if *args.cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }

    // ── Стадия 2: поиск рабочего сервера (без пропускаемых площадок и нынешнего сервера) ──
    publish_stage(&runtime, &st, run_id, GetWarpStage::Search).await;
    let now_ms = match faster::current_ms(args).await {
        Ok(ms) => ms,
        Err(e) => return StepOutcome::Failed(GetWarpStage::Search, e),
    };
    args.undo.works = now_ms.is_some();

    let own_awg = target.as_ref().filter(|_| auto.is_some()).map(|t| t.awg.clone());
    let mut avoid = data.config.exclude_colos.clone();
    // Проверка принятого — пользователя: сервер в городе, который она считает провалом, пришлось бы менять
    // снова. Город видит только проверка WARP, при другой список ядро не применяет.
    if let Some(tunnel) = args.undo.before.as_ref().map(|b| &b.tunnel).filter(|t| runtime::is_adopted(t))
        && tunnel.check.settings.method == CheckMethod::Warp
    {
        avoid.extend_from_slice(&tunnel.check.settings.exclude_colos);
    }
    let mut filters = build_get_warp_filters(&args.req, &avoid);
    if let Some(run) = &auto {
        filters.adaptive = run.search.masking();
        found.put_last(data.dead_servers(id));
        if let Some(t) = &mut target {
            t.endpoints.extend(run.tried.iter().cloned());
            t.endpoints.sort_unstable();
            t.endpoints.dedup();
        }
    }
    if let Some(now) = now_ms {
        filters.max_rtt_ms = faster::limit(now, filters.max_rtt_ms);
    }
    let scan_req = ScanRequest {
        filters: filters.clone(),
        max_hits: GET_WARP_MAX_HITS,
        max_candidates: args.req.max_candidates,
        timeout_ms: args.req.timeout_ms,
        endpoints: args.req.endpoints.clone(),
        ifname: resolved_route.ifname.clone(),
        override_awg: None,
    };
    let build_ctx = ScanBuildContext {
        ifname: &resolved_route.ifname,
        outer_warp: outer_warp.as_ref(),
        exclude_endpoints: target.as_ref().map_or(&[], |t| t.endpoints.as_slice()),
        used_ipv4: snapshot.used_ipv4(),
        salt: args.salt,
        emit_rejects: true,
    };
    let search_with = |awg: &AwgParams| {
        let awg = warp::resolve_awg_for_conf(awg, None, Protocol::Awg)?;
        let params = build_scan_params_for_route(&scan_req, &scan_account, &awg, &build_ctx)?;
        Ok::<_, FreeVpnError>((awg, params))
    };
    // С этой маскировкой идёт поиск, её же получит туннель. Автоподмена чинит туннель, а не меняет
    // его настройки: начинает с его собственной. Её движок не принимает — это то же, что «с ней не
    // ответил ни один»: сразу наборы подбора, и туннель получает сработавший.
    let mut unfit = false;
    let (base_awg, params) = match (search_with(own_awg.as_ref().unwrap_or(&data.config.awg)), &own_awg) {
        (Ok(ready), _) => ready,
        (Err(e), None) => return StepOutcome::Failed(GetWarpStage::Search, e),
        (Err(_), Some(own)) => {
            unfit = true;
            let set = AwgParams::default();
            match search_with(&merge_preserved_awg3(set.clone(), own)).or_else(|_| search_with(&set)) {
                Ok(ready) => ready,
                Err(e) => return StepOutcome::Failed(GetWarpStage::Search, e),
            }
        }
    };
    filters.adaptive |= unfit;

    let mut last_pub = Instant::now()
        .checked_sub(STREAM_PROGRESS_THROTTLE)
        .unwrap_or_else(Instant::now);
    let step0_deadline = Instant::now()
        + Duration::from_millis(u64::from(params.deadline_ms))
        + HARD_DEADLINE_GRACE;

    found.begin(Some(base_awg.clone()));
    let step0_res = run_get_warp_scan_step(
        &runtime,
        &st,
        &binary,
        run_id,
        &params,
        &mut args.cancel_rx,
        step0_deadline,
        &mut last_pub,
        found,
    )
    .await;

    match step0_res {
        Ok(ProcessOutcome::Cancelled) => return StepOutcome::Cancelled,
        Err(e) => return StepOutcome::Failed(GetWarpStage::Search, e),
        Ok(ProcessOutcome::Completed) => {}
    }
    if *args.cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }

    // ── Стадия 3: адаптивный подбор маскировки (если с нынешней серверы почти не отвечают) ──
    let nested = outer_warp.as_ref().is_some_and(|t| t.is_warp);
    let budget_ms = adaptive_budget_ms(&filters, nested);
    let mut ran_masking = false;
    // Сервер быстрее находится не всегда: о маскировке работающего туннеля говорят ответившие, а не находки.
    let enough = |run: &MaskRun| if now_ms.is_some() { run.is_passing() } else { run.is_convincing() };

    if !enough(found.current()) && budget_ms > 0 {
        let mut planner = AdaptivePlanner::new(&base_awg, budget_ms);
        if !planner.is_empty() {
            ran_masking = true;
            publish_stage(&runtime, &st, run_id, GetWarpStage::Masking).await;
            loop {
                if *args.cancel_rx.borrow() {
                    return StepOutcome::Cancelled;
                }
                let trial = match planner.next_trial(&params) {
                    Ok(Some(t)) => t,
                    Ok(None) => break,
                    Err(e) => return StepOutcome::Failed(GetWarpStage::Masking, e),
                };
                let snap = runtime.update_get_warp(|gw| {
                    gw.set_mask_progress(run_id, (trial.index as u32) + 1, trial.total as u32);
                    gw.status().clone()
                });
                if st.should_publish_streams() {
                    st.publish_get_warp_stream(&snap).await;
                }

                found.begin(Some(trial.candidate));
                let step_res = run_get_warp_scan_step(
                    &runtime,
                    &st,
                    &binary,
                    run_id,
                    &trial.params,
                    &mut args.cancel_rx,
                    trial.hard_deadline,
                    &mut last_pub,
                    found,
                )
                .await;
                match step_res {
                    Ok(ProcessOutcome::Cancelled) => return StepOutcome::Cancelled,
                    Ok(ProcessOutcome::Completed) => {
                        if enough(found.current()) {
                            break;
                        }
                    }
                    Err(e) => {
                        if planner.budget_expired() && !*args.cancel_rx.borrow() {
                            break;
                        }
                        if !found.winner().hits.is_empty() {
                            // Подбор не удался, но сервер уже есть.
                            log::warn(format_args!("подбор маскировки прерван: {e}"));
                            break;
                        }
                        return StepOutcome::Failed(GetWarpStage::Masking, e);
                    }
                }
            }
        }
    }

    if *args.cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }
    let won = found.winner();
    let mut hits = won.hits.clone();
    // Быстрый сервер исключённой площадки человеку предлагают: это не «быстрее не нашлось».
    let offered = auto.is_none() && hits.is_empty() && won.fallback.is_some();
    if let Some(now) = now_ms.filter(|_| won.has_answers() && !offered) {
        hits = match faster::only_faster(hits, now) {
            Ok(hits) => hits,
            Err(e) => return StepOutcome::Failed(GetWarpStage::Search, e),
        };
    }
    if hits.is_empty() {
        let failed_stage = if ran_masking {
            GetWarpStage::Masking
        } else {
            GetWarpStage::Search
        };
        return StepOutcome::Failed(
            failed_stage,
            FreeVpnError::NoWorkingAttempt("подходящий сервер WARP не найден".to_owned()),
        );
    }

    // Маскировку, которую нашёл подбор, получает и туннель. Найденная автоподменой — только он:
    // общие настройки меняет человек. Своя подошла — в записи её нет, туннель остаётся при ней.
    let (selected_awg, put_awg) = if auto.is_some() {
        let picked = found.picked().cloned().or_else(|| unfit.then(|| base_awg.clone()));
        let picked = picked.map(|p| validate_awg_params(merge_preserved_awg3(p, &base_awg)));
        match picked.transpose() {
            Ok(picked) => (picked.clone().unwrap_or(base_awg), picked),
            Err(e) => return StepOutcome::Failed(GetWarpStage::Masking, e),
        }
    } else {
        match save_picked_mask(&st, found).await {
            Ok(picked) => {
                let awg = picked.unwrap_or(base_awg);
                (awg.clone(), Some(awg))
            }
            Err(e) => return StepOutcome::Failed(GetWarpStage::Masking, e),
        }
    };

    runtime.update_get_warp(|gw| {
        gw.set_selection(run_id, hits.clone(), selected_awg.clone());
    });

    if *args.cancel_rx.borrow() {
        return StepOutcome::Cancelled;
    }

    let chosen = Found { hits, awg: selected_awg, put_awg };
    place_found(args, scrubber, target.map(|t| t.mode), chosen, effective_api_route).await
}
