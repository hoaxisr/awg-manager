//! Слот «Получить WARP» и автозамены: занять, остановить, освободить.

use super::*;

impl ScannerRuntime {
    pub(crate) fn update_get_warp<F, T>(&self, f: F) -> T
    where
        F: FnOnce(&mut GetWarpCoordinator) -> T,
    {
        let mut g = self.lock_inner();
        let out = f(&mut g.get_warp);
        g.notify_account_idle_if_free();
        out
    }

    pub(crate) fn set_get_warp_active_key(&self, run_id: u64, key: Option<String>) {
        let mut g = self.lock_inner();
        if g.active_kind == Some(ActiveKind::GetWarp(run_id)) {
            g.active_get_warp_key = key;
        }
    }

    pub(crate) fn release_get_warp_slot(&self, run_id: u64) {
        let mut g = self.lock_inner();
        if g.active_kind == Some(ActiveKind::GetWarp(run_id)) {
            g.active_kind = None;
            g.active_cancel = None;
            g.active_get_warp_key = None;
        }
        g.notify_account_idle_if_free();
    }

    pub fn find_junk_coordinator_snapshot(&self) -> FindJunkCoordinator {
        self.lock_inner().find_junk.clone()
    }

    pub fn mark_find_junk_applied(&self, run_id: u64, attempt: u32) -> Option<FindJunkStatus> {
        let mut g = self.lock_inner();
        if g.find_junk.mark_applied_for_run(run_id, attempt) {
            Some(g.find_junk.status().clone())
        } else {
            None
        }
    }

    /// Запускает единую фоновую операцию «Получить WARP» без сетевых ожиданий в HTTP-обработчике.
    pub async fn start_get_warp(
        &self,
        st: St,
        req: GetWarpRequest,
        salt: u64,
        now_unix: i64,
    ) -> Result<GetWarpStatus, FreeVpnError> {
        self.launch_get_warp(st, req, salt, now_unix, None).await
    }

    /// Начинает автоподмену сервера туннеля `id` тем же путём, что и «Найти другой сервер»; итог
    /// придёт в канал. Занятый пользователем поиск — `ScannerBusy`.
    pub(crate) async fn start_auto_swap(
        &self,
        st: St,
        id: &str,
        run: AutoRun,
        now_unix: i64,
    ) -> Result<oneshot::Receiver<AutoEnd>, FreeVpnError> {
        let (done, end) = oneshot::channel();
        let req = GetWarpRequest {
            target_id: id.to_owned(),
            max_candidates: run.search.candidates(),
            ..GetWarpRequest::default()
        };
        let auto = AutoTask { run, before: None, written: None, mask: String::new(), done };
        self.launch_get_warp(st, req, api::salt_now(), now_unix, Some(auto)).await?;
        Ok(end)
    }

    /// Отменяет автоподмену, если идёт она, и ждёт конца поиска. Уже отправленную ядру запись не
    /// ждёт: до ответа занятость держит она.
    pub(crate) async fn stop_auto(&self) {
        let run_id = {
            let g = self.lock_inner();
            let s = g.get_warp.status();
            (s.running && s.auto).then_some(s.run_id)
        };
        if let Some(run_id) = run_id {
            self.stop_get_warp_for_run(Some(run_id)).await;
        }
    }

    /// Уступает поиск пользователю: автоподмена отменена и не начнётся, пока жива метка.
    pub(crate) async fn yield_auto(&self) -> UserTurn {
        self.lock_inner().user_turns += 1;
        let turn = UserTurn { inner: self.inner.clone() };
        self.stop_auto().await;
        turn
    }

    /// Пишет ли ещё ядро то, что начала автоподмена: саму операцию отменяют раньше ([`Self::yield_auto`]).
    pub(crate) fn is_auto_writing(&self) -> bool {
        let g = self.lock_inner();
        g.in_flight_creates > 0 && g.get_warp.status().auto
    }

    async fn launch_get_warp(
        &self,
        st: St,
        req: GetWarpRequest,
        salt: u64,
        now_unix: i64,
        auto: Option<AutoTask>,
    ) -> Result<GetWarpStatus, FreeVpnError> {
        let explicit_api_route = validate_get_warp_request(&req)?;
        // Туннелю ProtonVPN поиск не нужен: серверы дал Proton.
        let binary = self.binary_path();
        if binary.is_none() && !auto.as_ref().is_some_and(|a| a.run.proton) {
            return Err(FreeVpnError::ScannerUnavailable(
                ERR_SCANNER_UNAVAILABLE.to_owned(),
            ));
        }

        // Короткий `op_lock` для взаимоисключения с `account/*` и `/apply` (без удержания поверх сети).
        let (initial_status, started_tx) = {
            let _op_lock = st.op_lock.lock().await;
            let mut task_slot = self.task.lock().await;
            let (run_id, initial_status, cancel_rx) = {
                let mut g = self.lock_inner();
                if g.closing {
                    return Err(FreeVpnError::ScannerUnavailable(
                        "модуль останавливается".to_owned(),
                    ));
                }
                let other_busy = g.is_any_busy() || (auto.is_some() && g.user_turns > 0);
                let run_id = g.get_warp.start(true, other_busy, &req.target_id, now_unix)?;
                g.get_warp.mark_auto(run_id, auto.is_some());
                let (cancel_tx, cancel_rx) = watch::channel(false);
                g.active_kind = Some(ActiveKind::GetWarp(run_id));
                g.active_cancel = Some(cancel_tx);
                g.active_get_warp_key = None;
                let snap = g.get_warp.status().clone();
                (run_id, snap, cancel_rx)
            };

            let (started_tx, started_rx) = oneshot::channel::<()>();
            let task_args = GetWarpTaskArgs {
                runtime: self.clone(),
                st: st.clone(),
                binary,
                run_id,
                req,
                explicit_api_route,
                salt,
                cancel_rx,
                auto,
            };
            let handle = tokio::spawn(async move {
                execute_get_warp_task(task_args, started_rx).await;
            });
            *task_slot = Some(ActiveTask {
                kind: ActiveKind::GetWarp(run_id),
                handle,
            });
            (initial_status, started_tx)
        };

        st.publish("get_warp_started").await;
        if st.should_publish_streams() {
            st.publish_get_warp_stream(&initial_status).await;
        }
        let _ = started_tx.send(());
        Ok(initial_status)
    }

    pub(super) async fn stop_active_kind(&self, target: ActiveKind) {
        let handle = {
            let mut slot = self.task.lock().await;
            if slot.as_ref().map(|t| t.kind) == Some(target) {
                slot.take().map(|t| t.handle)
            } else {
                None
            }
        };
        if let Some(h) = handle {
            let _ = h.await;
        }
        let now = unix_now();
        let mut g = self.lock_inner();
        match target {
            ActiveKind::Scan(run_id) => {
                g.scan.stop_for_run(run_id, now);
            }
            ActiveKind::FindJunk(run_id) => {
                g.find_junk.stop_for_run(run_id, now);
                if g.active_kind == Some(target) {
                    g.active_find_junk_key = None;
                }
            }
            ActiveKind::GetWarp(run_id) => {
                g.get_warp.stop_for_run(run_id, now);
                if g.active_kind == Some(target) {
                    g.active_get_warp_key = None;
                }
            }
        }
        if g.active_kind == Some(target) {
            g.active_kind = None;
            g.active_cancel = None;
        }
        g.notify_account_idle_if_free();
    }

    /// Идемпотентно отменяет активную операцию «Получить WARP» без влияния на ручной `scan`/`find-junk`.
    pub async fn stop_get_warp(&self) -> GetWarpStatus {
        self.stop_get_warp_for_run(None).await
    }

    /// Идемпотентно отменяет операцию «Получить WARP» (при заданном `expected_run_id` — только совпадающий
    /// прогон, без него — только операцию пользователя).
    pub async fn stop_get_warp_for_run(&self, expected_run_id: Option<u64>) -> GetWarpStatus {
        let target = {
            let g = self.lock_inner();
            if let Some(ActiveKind::GetWarp(run_id)) = g.active_kind
                && expected_run_id.map_or(!g.get_warp.status().auto, |wanted| wanted == run_id)
            {
                if let Some(tx) = &g.active_cancel {
                    let _ = tx.send(true);
                }
                Some(ActiveKind::GetWarp(run_id))
            } else {
                None
            }
        };
        if let Some(kind) = target {
            self.stop_active_kind(kind).await;
        }
        self.get_warp_status()
    }
}
