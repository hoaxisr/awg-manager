//! Задача операции: запуск конвейера, итог и возврат прежнего сервера.

use super::*;

/// Контейнер известных секретов текущей операции для вычистки из ошибок и журнала; затирается в `Drop`.
#[derive(Default, Clone)]
pub(super) struct SecretScrubber {
    items: Vec<String>,
}

impl SecretScrubber {
    fn push(&mut self, value: &str) {
        let trimmed = value.trim();
        if !trimmed.is_empty() && !self.items.iter().any(|s| s == trimmed) {
            self.items.push(trimmed.to_owned());
        }
    }

    fn push_relay_url(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        self.push(trimmed);
        self.push(trimmed.trim_end_matches('/'));
        if let Ok(norm) = warp::normalize_relay_base_url(trimmed)
            && !norm.is_empty()
        {
            self.push(&norm);
            if let Some(base) = norm.strip_suffix("/v0a4005") {
                self.push(base);
            }
        }
    }

    pub(super) fn push_account(&mut self, acct: &WarpAccount) {
        self.push(&acct.private_key);
        self.push(&acct.token);
        self.push(&acct.license);
    }

    pub(super) fn redact(&self, raw: &str) -> String {
        let refs: Vec<&str> = self.items.iter().map(String::as_str).collect();
        redact_secrets_list(raw, &refs)
    }
}

impl Drop for SecretScrubber {
    fn drop(&mut self) {
        for s in &mut self.items {
            s.zeroize();
        }
    }
}

/// Операция автоподмены: чем искать и кому сказать итог.
pub(crate) struct AutoTask {
    pub run: AutoRun,
    pub done: oneshot::Sender<AutoEnd>,
}

/// Чем отменить смену сервера (B67, B88).
#[derive(Default)]
pub(crate) struct Undo {
    /// Туннель, каким он был до операции: ему может вернуться прежний сервер.
    pub before: Option<Before>,
    /// Последний сервер, который операция поставила.
    pub written: Option<String>,
    /// Отпечаток маскировки туннеля: до операции, а потом — той, что поставила она.
    pub mask: String,
    /// Прежний сервер работал, и искали быстрее него.
    pub works: bool,
}

impl Undo {
    /// Запоминает туннель, каким его застала операция; `proton` — туннель ProtonVPN.
    pub(super) fn remember(&mut self, data: &ModuleData, tunnel: Tunnel, proton: bool) {
        let id = tunnel.id.to_string();
        self.mask = runtime::mask_print(&tunnel.interface.awg);
        self.before = Some(Before {
            place: data.place_of(&id, &tunnel.peer.endpoint).cloned(),
            mask: data.masks.get(&id).cloned(),
            proton,
            tunnel,
        });
    }
}

/// Туннель и всё, что модуль о нём помнит.
pub(crate) struct Before {
    pub tunnel: Tunnel,
    pub place: Option<Place>,
    pub mask: Option<String>,
    /// Туннель ProtonVPN: сервер принимает только ключ своей учётной записи.
    pub proton: bool,
}

pub(crate) struct GetWarpTaskArgs {
    pub runtime: ScannerRuntime,
    pub st: St,
    /// `awgm-warpscout`; нет — только у операции, которая ничего не ищет.
    pub binary: Option<PathBuf>,
    pub run_id: u64,
    pub req: GetWarpRequest,
    pub explicit_api_route: Option<(String, Vec<String>)>,
    pub salt: u64,
    pub cancel_rx: watch::Receiver<bool>,
    pub auto: Option<AutoTask>,
    pub undo: Undo,
}

pub(super) enum StepOutcome {
    Done(ApplyResult),
    Cancelled,
    Failed(GetWarpStage, FreeVpnError),
}

/// Исполняет полный жизненный цикл операции «Получить WARP» в фоновой задаче модуля.
pub(crate) async fn execute_get_warp_task(
    mut args: GetWarpTaskArgs,
    started_rx: oneshot::Receiver<()>,
) {
    let mut scrubber = SecretScrubber::default();
    scrubber.push_relay_url(&args.req.relay_url);
    let _ = started_rx.await;

    let mut found = MaskSearch::default();
    let outcome = if args.auto.as_ref().is_some_and(|task| task.run.proton) {
        run_proton_swap(&mut args, &scrubber).await
    } else {
        run_get_warp_pipeline(&mut args, &mut scrubber, &mut found).await
    };
    let outcome = bring_back(&mut args, outcome).await;
    let auto = args.auto.take().map(|task| {
        let end = match &outcome {
            StepOutcome::Done(_) => AutoEnd { ended: Ended::Swapped, ..AutoEnd::cancelled() },
            StepOutcome::Cancelled => AutoEnd::cancelled(),
            StepOutcome::Failed(_, e) => AutoEnd::failed(e),
        };
        (task.done, end)
    });

    let final_status = match outcome {
        StepOutcome::Done(result) => args.runtime.update_get_warp(|gw| {
            gw.finish_done(args.run_id, result, unix_now());
            gw.status().clone()
        }),
        StepOutcome::Cancelled => args.runtime.update_get_warp(|gw| {
            gw.finish_cancelled(args.run_id, unix_now());
            gw.status().clone()
        }),
        StepOutcome::Failed(stage, err) => {
            let safe_msg = scrubber.redact(&err.to_string());
            let (what, news) = if auto.is_some() {
                let news = args.st.auto().book.is_news(&args.req.target_id, err.code());
                ("автоподмена сервера", news)
            } else {
                ("операция «Получить WARP»", true)
            };
            if matches!(err, FreeVpnError::NoFaster(_)) {
                log::info(format_args!("туннель {}: {safe_msg}", args.req.target_id));
            } else if news {
                log::warn(format_args!("{what} завершилась ошибкой на этапе «{stage}»: {safe_msg}"));
            }
            let won = found.winner();
            // Запасной сервер предлагают человеку: сама автоподмена в пропускаемый город не уходит.
            let mut fallback =
                won.fallback.clone().filter(|_| won.hits.is_empty() && auto.is_none());
            // Подключение через запасной сервер — новый запуск с настройками: без этой маскировки
            // сервер мог бы и не ответить.
            if fallback.is_some()
                && let Err(e) = save_picked_mask(&args.st, &found).await
            {
                log::warn(format_args!("маскировка запасного сервера не сохранена: {e}"));
                fallback = None;
            }
            args.runtime.update_get_warp(|gw| {
                gw.finish_failed(args.run_id, stage, &err, &safe_msg, fallback, unix_now());
                gw.status().clone()
            })
        }
    };

    args.runtime.release_get_warp_slot(args.run_id);
    if let Some((done, end)) = auto {
        let _ = done.send(end);
    }
    args.st.publish("get_warp_finished").await;
    if args.st.should_publish_streams() {
        args.st.publish_get_warp_stream(&final_status).await;
    }
}

/// Сохраняет в настройках победившую маскировку, если её нашёл подбор (AWG 3.0/3.1 — нынешние);
/// `None` — победила исходная, сохранять нечего.
pub(super) async fn save_picked_mask(
    st: &St,
    found: &MaskSearch,
) -> Result<Option<AwgParams>, FreeVpnError> {
    let Some(picked) = found.picked().cloned() else {
        return Ok(None);
    };
    let saved = {
        let _op_lock = st.op_lock.lock().await;
        st.update(move |d| {
            let merged = merge_preserved_awg3(picked, &d.config.awg);
            let valid = validate_awg_params(merged)?;
            Ok(d.set_awg(valid))
        })
        .await?
    };
    st.publish("config_saved").await;
    Ok(Some(saved))
}

pub(super) async fn publish_stage(runtime: &ScannerRuntime, st: &St, run_id: u64, stage: GetWarpStage) {
    let snap = runtime.update_get_warp(|gw| {
        gw.set_stage(run_id, stage);
        gw.status().clone()
    });
    st.publish("get_warp_stage").await;
    if st.should_publish_streams() {
        st.publish_get_warp_stream(&snap).await;
    }
}

/// Сервер «переехал» либо искали быстрее него, но он работал, а найденные туннелю не ответили: связь важнее
/// города и задержки — туннелю возвращается прежний, а исход операции остаётся. Так же, если записанный
/// автоподменой сервер ядро не применило: проверка у ждущей правки молчит, и новой серии провалов не было бы,
/// пока запись не станет прежней.
/// Отменённая операция возвращает его, только если автоподмену выключили: иначе туннель починит
/// следующая серия провалов.
async fn bring_back(args: &mut GetWarpTaskArgs, outcome: StepOutcome) -> StepOutcome {
    let moved = args.undo.works
        || args.auto.as_ref().is_some_and(|task| task.run.cause == Some(CheckCause::SkippedPlace));
    let stuck = args.auto.is_some() && matches!(outcome, StepOutcome::Failed(_, FreeVpnError::TunnelError(_)));
    if !(moved || stuck) {
        return outcome;
    }
    let (Some(before), Some(from)) = (args.undo.before.take(), args.undo.written.take()) else {
        return outcome;
    };
    let cancelled = match &outcome {
        StepOutcome::Done(_)
        | StepOutcome::Failed(_, FreeVpnError::OutcomeUnknown(_) | FreeVpnError::TunnelGone(_)) => {
            return outcome;
        }
        StepOutcome::Failed(..) => false,
        StepOutcome::Cancelled => {
            let off = args.st.data().autoswap_off.contains(&args.req.target_id);
            if !off || args.runtime.is_create_in_flight() {
                return outcome;
            }
            true
        }
    };
    let mask = std::mem::take(&mut args.undo.mask);
    let guard = args.runtime.mark_create_in_flight();
    let (tx, rx) = oneshot::channel();
    let (st, runtime, run_id) = (args.st.clone(), args.runtime.clone(), args.run_id);
    args.runtime.spawn_bg_task(async move {
        let _guard = guard;
        match api::return_server(&st, &before, &from, &mask, moved).await {
            Ok(true) => runtime.update_get_warp(|gw| gw.clear_written(run_id)),
            Ok(false) => {}
            Err(e) => log::warn(format_args!("прежний сервер туннеля {} не возвращён: {e}", before.tunnel.id)),
        }
        let _ = tx.send(());
    });
    if cancelled {
        return outcome;
    }
    tokio::select! {
        biased;
        _ = args.cancel_rx.wait_for(|c| *c) => StepOutcome::Cancelled,
        _ = rx => outcome,
    }
}

/// Туннель, у которого операция меняет сервер.
pub(super) struct SwapTarget {
    pub(super) mode: TargetMode,
    /// Нынешний сервер: адрес из карточки и действующий адрес ядра (в карточке может стоять имя).
    pub(super) endpoints: Vec<String>,
    /// Маскировка самого туннеля.
    pub(super) awg: AwgParams,
}

pub(super) fn swap_target(
    snapshot: &SnapshotDir,
    id: &str,
    owned: &[String],
) -> Result<SwapTarget, FreeVpnError> {
    let tun = snapshot
        .tunnels()
        .iter()
        .find(|t| t.id == id)
        .ok_or_else(|| FreeVpnError::TunnelGone(format!("туннель {id} не найден")))?;
    warp::check_owned_warp_target_exact(tun, tun.mode, id, owned)?;
    let mut endpoints = vec![tun.endpoint.clone()];
    let raw = snapshot.raw_tunnel(id);
    if let Some(actual) = raw.as_ref().and_then(|t| t.endpoint) {
        endpoints.push(actual.to_string());
    }
    // Имя и IPv6 движок не разбирает и отказал бы целиком.
    endpoints.retain(|ep| warp::valid_ipv4_endpoint(ep).is_ok());
    endpoints.dedup();
    Ok(SwapTarget {
        mode: tun.mode,
        endpoints,
        awg: raw.map(|t| runtime::warp_awg_from_proto(&t.interface.awg)).unwrap_or_default(),
    })
}
