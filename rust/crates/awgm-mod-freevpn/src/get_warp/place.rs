//! Стадия 4 «Получить WARP»: найденные серверы — туннелю, по одному, пока он не соединится.

use super::*;

/// Что выбрал поиск.
pub(super) struct Found {
    pub(super) hits: Vec<Hit>,
    /// Маскировка, с которой серверы ответили.
    pub(super) awg: AwgParams,
    /// Она же, если её получает и туннель; `None` — он остаётся при своей.
    pub(super) put_awg: Option<AwgParams>,
}

/// Меняет сервер у туннеля `target` (`None` — создаёт включённый туннель). Сервер, с которым туннель не
/// соединился, сменяет следующая находка — у того же туннеля.
///
/// Находки отвечали поиску чужим ключом, а туннелю — ни одна: набралось три таких — автоподмена получает
/// ему новый ключ (B68) и проходит те же находки ещё раз. Искать заново незачем: они только что ответили.
pub(super) async fn place_found(
    args: &mut GetWarpTaskArgs,
    scrubber: &SecretScrubber,
    target: Option<TargetMode>,
    found: Found,
    api_route: Option<(String, Vec<String>)>,
) -> StepOutcome {
    let st = args.st.clone();
    let runtime = args.runtime.clone();
    let run_id = args.run_id;
    let auto = args.auto.is_some();
    let (stage, mode) = match target {
        Some(mode) => (GetWarpStage::Swap, mode),
        None => (GetWarpStage::Create, args.req.mode),
    };
    publish_stage(&runtime, &st, run_id, stage).await;
    let mut candidates = found.hits;
    candidates.truncate(CONNECT_ATTEMPTS);
    let mut left = candidates.len();
    let mut written: Option<ApplyResult> = None;
    while left > 0 {
        left -= 1;
        // Поставленная находка — в конец круга: с новым ключом до неё дойдут последней.
        let hit = candidates[0].clone();
        candidates.rotate_left(1);
        // Список серверов ProtonVPN обновился, и этого в нём больше нет: очередь следующего.
        if args.auto.as_ref().is_some_and(|task| task.run.proton)
            && st.data().proton.is_some_and(|p| p.find_server(&hit.endpoint).is_none())
        {
            continue;
        }
        // Подписка — до записи: событие, пришедшее раньше её ответа, не теряется.
        let mut changes = st.tunnel_changes();
        let target_id = written
            .as_ref()
            .map_or(args.req.target_id.as_str(), |w| w.tunnel_id.as_str());
        let outcome = if target_id.is_empty() {
            create_warp_tunnel_stage(
                &runtime,
                &st,
                run_id,
                &args.req,
                api_route.clone(),
                &hit,
                &found.awg,
                scrubber.clone(),
                &mut args.cancel_rx,
            )
            .await
        } else {
            let req = ApplyRequest {
                action: "swap".to_owned(),
                endpoint: hit.endpoint.clone(),
                colo: hit.colo.clone(),
                mode: Some(mode),
                target_id: target_id.to_owned(),
                name: String::new(),
                address_v4: String::new(),
                protocol: if found.put_awg.is_some() { "awg".to_owned() } else { String::new() },
                awg: found.put_awg.clone(),
                reuse_account: false,
            };
            let refused_key = if auto { st.rekey_due(target_id) } else { None };
            let st_put = st.clone();
            let put = GetWarpPut {
                cancel: args.cancel_rx.clone(),
                ping_ms: hit.ping_ms,
                step: match (target, &written) {
                    (None, _) => SwapStep::Created,
                    (_, None) => SwapStep::First,
                    (_, Some(_)) => SwapStep::Next,
                },
                auto: args.auto.as_ref().map(|task| AutoPut {
                    cause: task.run.cause,
                    moved_to: task.run.moved_to.clone(),
                    mask: task.mask.clone(),
                    key: None,
                }),
            };
            write_tunnel_stage(
                &runtime,
                &st,
                run_id,
                stage,
                &hit,
                async move {
                    match refused_key {
                        Some(old) => api::swap_with_new_key(&st_put, req, put, old).await,
                        None => api::warp_swap_unified(&st_put, req, SwapBy::GetWarp(put)).await,
                    }
                },
                scrubber.clone(),
                &mut args.cancel_rx,
            )
            .await
        };
        let StepOutcome::Done(mut result) = outcome else {
            return outcome;
        };
        if let Some(task) = &mut args.auto {
            task.written = Some(result.endpoint.clone());
            if let Some(awg) = &found.put_awg {
                let awg = runtime::proto_awg_from_warp(awg, Some(Protocol::Awg));
                task.mask = runtime::mask_print(&awg);
            }
        }
        // Смена сервера о создании не знает: это из первой записи.
        if let Some(first) = written.take() {
            result.account_reused = first.account_reused;
            result.warnings = first.warnings;
            result.before.enabled = first.before.enabled;
        }
        let snap = runtime.update_get_warp(|gw| {
            gw.set_written(run_id, &hit, result.clone());
            gw.status().clone()
        });
        st.publish("get_warp_stage").await;
        if st.should_publish_streams() {
            st.publish_get_warp_stream(&snap).await;
        }
        match await_connection(&st, &result, &mut changes, &mut args.cancel_rx).await {
            Ok(Connection::Up) => return StepOutcome::Done(result),
            Ok(Connection::Cancelled) => return StepOutcome::Cancelled,
            // Автоподмена повторяет поиск, пока туннель лежит: о неудаче говорит строка об операции.
            Ok(Connection::Silent) if auto => {
                st.auto().book.deaf(&result.tunnel_id, &result.endpoint);
                if st.rekey_due(&result.tunnel_id).is_some() {
                    left = candidates.len();
                }
            }
            Ok(Connection::Silent) => log::warn(format_args!(
                "туннель {} не подключился к серверу {}",
                result.tunnel_id, result.endpoint
            )),
            Err(e) => return StepOutcome::Failed(stage, e),
        }
        written = Some(result);
    }
    StepOutcome::Failed(
        stage,
        FreeVpnError::NotConnected(
            "серверы нашлись, но туннель ни к одному не подключился".to_owned(),
        ),
    )
}
