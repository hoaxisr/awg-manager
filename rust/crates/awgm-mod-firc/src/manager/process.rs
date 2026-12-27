//! Владение принадлежащим `fircd`: запуск, reaper-поток и остановка.

use super::*;

impl Manager {
    fn shutdown_work_deadline(&self) -> Option<Instant> {
        *self
            .inner
            .shutdown_deadline
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Остановка модуля: уложиться в `STOP_BOUND` (B6, B40). В единый бюджет
    /// входят отмена и завершение активной операции, SIGTERM/SIGKILL и reap
    /// принадлежащего процесса и обязательный `--release` (его отмена модуля не
    /// подавляет, право группы не освобождается).
    pub fn shutdown(&self) {
        self.shutdown_inner(true);
    }

    #[cfg(test)]
    pub(crate) fn shutdown_without_release(&self) {
        self.shutdown_inner(false);
    }

    fn shutdown_inner(&self, cleanup_release: bool) {
        let deadline = Instant::now() + self.timings.stop_shutdown;
        let reserve = self.timings.shutdown_release_reserve.min(self.timings.stop_shutdown);
        let work_deadline = deadline.checked_sub(reserve).unwrap_or(deadline);
        // Активные операции после отмены тоже должны успеть остановить свой
        // процесс и подтвердить reap; оставляем shutdown резерв kill_grace на
        // случай, если активная операция процесс не остановила.
        let active_deadline = work_deadline
            .checked_sub(self.timings.kill_grace)
            .unwrap_or(work_deadline);
        *self
            .inner
            .shutdown_deadline
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(active_deadline);

        let had_process_before = self.has_process();
        {
            let mut active = self.inner.active.lock().unwrap_or_else(PoisonError::into_inner);
            active.stopping = true;
            let mut guard = active;
            self.cancel.cancel();
            #[cfg(test)]
            let mut hook_sent = false;
            while guard.count > 0 {
                #[cfg(test)]
                if !hook_sent
                    && let Some(tx) = self
                        .inner
                        .hooks
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .shutdown_waiting
                        .take()
                {
                    let _ = tx.send(());
                    hook_sent = true;
                }
                let now = Instant::now();
                if now >= active_deadline {
                    log::warn(format_args!(
                        "остановка FIRC: {} активных операций не завершились до срока",
                        guard.count
                    ));
                    break;
                }
                let (next, waited) = self
                    .inner
                    .active_cv
                    .wait_timeout(guard, active_deadline.saturating_duration_since(now))
                    .unwrap_or_else(PoisonError::into_inner);
                guard = next;
                if waited.timed_out() && guard.count > 0 {
                    log::warn(format_args!(
                        "остановка FIRC: {} активных операций не завершились до срока",
                        guard.count
                    ));
                    break;
                }
            }
        }

        if let Err(error) = self.stop_owned_at(
            self.timings.shutdown_stop_grace,
            Some(work_deadline),
            false,
        ) {
            log::error(format_args!("остановка fircd: {}", error.message));
        }

        let owner = self.owner();
        let pending = self.pending();
        let release_needed = cleanup_release
            && (had_process_before
                || self.has_process()
                || owner == Owner::Awgm
                || matches!(pending, Some(Pending::AdoptStarted | Pending::Return)));
        if release_needed {
            if self.has_process() {
                log::error(
                    "fircd --release при остановке пропущен: принадлежащий процесс не подтверждён перехваченным",
                );
                return;
            }
            if self.package_confirmed_absent() {
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                log::error("fircd --release при остановке: срок остановки модуля истёк");
            } else if let Err(error) = self.run_release_shutdown(remaining) {
                log::error(format_args!("fircd --release при остановке: {}", error.message));
            }
        }
    }

    pub(super) fn start_process(
        &self,
        launch: LaunchSpec,
        ready_timeout: Duration,
    ) -> Result<(), Failure> {
        let ready_deadline = Instant::now() + ready_timeout;
        self.start_process_until(
            launch,
            ready_deadline,
            ready_timeout,
            self.timings.stop_operation,
            None,
        )
    }

    /// Запуск с абсолютным дедлайном готовности и отдельным сроком cleanup
    /// неготового/отменённого процесса (стартовое сведение, B40).
    pub(super) fn start_process_until(
        &self,
        launch: LaunchSpec,
        ready_deadline: Instant,
        ready_budget: Duration,
        stop_grace: Duration,
        cleanup_deadline: Option<Instant>,
    ) -> Result<(), Failure> {
        if self.cancel.is_cancelled() {
            return Err(Failure::unavailable("модуль останавливается"));
        }
        if self.has_process() {
            return Err(Failure::new(
                409,
                "firc.launch_failed",
                "fircd уже запущен или не перехвачен",
            ));
        }
        self.ensure_flag()?;
        self.lock_state().snapshot.phase = Phase::Starting;
        let process = match FircdProcess::spawn(launch) {
            Ok(process) => process,
            Err(error) => {
                self.lock_state().snapshot.phase = Phase::Stopped;
                return Err(spawn_failure(error));
            }
        };
        self.note_budget("ready", ready_budget);
        match process.wait_ready(ready_deadline, &self.cancel) {
            Ok(process) => {
                self.install_ready_process(process, stop_grace, cleanup_deadline)
            }
            Err(error) => {
                let mut message = format!("fircd не готов: {}", error.error);
                if let Some(process) = error.process
                    && let Err(stop) =
                        self.track_stopping_until(process, stop_grace, cleanup_deadline)
                {
                    message.push_str("; ");
                    message.push_str(&stop.message);
                }
                if !self.has_process() {
                    self.lock_state().snapshot.phase = Phase::Stopped;
                }
                Err(Failure::new(502, "firc.launch_failed", message))
            }
        }
    }

    fn install_ready_process(
        &self,
        process: FircdProcess,
        stop_grace: Duration,
        cleanup_deadline: Option<Instant>,
    ) -> Result<(), Failure> {
        if self.cancel.is_cancelled() {
            // Остановка модуля пришла между готовностью и перехватом: процесс
            // нельзя оставить без владельца — сразу ставим его на остановку.
            self.track_stopping_until(process, stop_grace, cleanup_deadline)?;
            return Err(Failure::unavailable("модуль останавливается"));
        }
        self.install_tracked(process, false, Phase::Running)
    }

    fn track_stopping_until(
        &self,
        process: FircdProcess,
        stop_grace: Duration,
        cleanup_deadline: Option<Instant>,
    ) -> Result<(), Failure> {
        self.install_tracked(process, true, Phase::Stopping)?;
        self.stop_owned_until(stop_grace, cleanup_deadline).map(drop)
    }

    fn install_tracked(
        &self,
        process: FircdProcess,
        stop_requested: bool,
        phase: Phase,
    ) -> Result<(), Failure> {
        let pid = process.id();
        log::info(format_args!("fircd запущен (pid {pid})"));
        let (control, watcher) = process.into_tracked();
        let signal = Arc::new(ExitSignal::new());
        let run = {
            let mut state = self.lock_state();
            state.next_run += 1;
            let run = state.next_run;
            state.process = Some(ManagedProcess {
                run,
                pid,
                control: control.clone(),
                signal: Arc::clone(&signal),
                stop_requested,
            });
            state.snapshot.phase = phase;
            run
        };
        let manager = self.clone();
        let reap_signal = Arc::clone(&signal);
        // Слот остаётся у вызывающего: если поток не создался, ExitWatcher
        // возвращается сюда же и процесс перехватывается синхронно, не теряя
        // владения и не оставляя зомби/PID для повторного запуска.
        let slot = Arc::new(Mutex::new(Some(watcher)));
        let worker_slot = Arc::clone(&slot);
        #[cfg(test)]
        let injected_failure = self
            .inner
            .fail_reaper_spawn
            .swap(false, AtomicOrdering::AcqRel);
        #[cfg(not(test))]
        let injected_failure = false;
        let spawned = if injected_failure {
            Err(io::Error::other("отказ потока перехвата (тест)"))
        } else {
            thread::Builder::new()
                .name("fircd-reap".to_owned())
                .spawn(move || {
                    let watcher = worker_slot
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .take()
                        .expect("поток перехвата получает ExitWatcher один раз");
                    manager.reap_process(run, reap_signal, watcher);
                })
        };
        let Err(error) = spawned else {
            return Ok(());
        };
        let kill = control.kill();
        let watcher = slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let result = match watcher {
            Some(watcher) => match watcher.wait() {
                Ok(status) => ExitResult::Exited(ExitInfo::from_status(status)),
                Err(wait_error) => ExitResult::WaitFailed(wait_error.to_string()),
            },
            None => ExitResult::WaitFailed("ExitWatcher не возвращён из потока".to_owned()),
        };
        signal.set(result.clone());
        {
            let mut state = self.lock_state();
            if state.process.as_ref().is_some_and(|p| p.run == run) {
                state.process.take();
            }
            state.snapshot.phase = Phase::Failed;
        }
        let mut message = format!("поток перехвата fircd ({pid}): {error}");
        if let Err(kill_error) = kill
            && !matches!(kill_error, TerminateError::NotRunning)
        {
            message.push_str(&format!("; SIGKILL: {kill_error}"));
        }
        if let ExitResult::WaitFailed(wait_error) = result {
            message.push_str(&format!("; перехват: {wait_error}"));
        }
        Err(Failure::new(502, "firc.launch_failed", message))
    }

    fn reap_process(&self, run: u64, signal: Arc<ExitSignal>, watcher: ExitWatcher) {
        let result = match watcher.wait() {
            Ok(status) => ExitResult::Exited(ExitInfo::from_status(status)),
            Err(error) => ExitResult::WaitFailed(error.to_string()),
        };
        let mut action: Option<ExitAction> = None;
        {
            let mut state = self.lock_state();
            if state.process.as_ref().is_some_and(|p| p.run == run) {
                let process = state.process.take().expect("проверено выше");
                if process.stop_requested {
                    state.snapshot.phase = Phase::Stopped;
                } else {
                    let normal = matches!(
                        &result,
                        ExitResult::Exited(info)
                            if info.code == Some(0) && info.signal.is_none()
                    );
                    if normal {
                        state.snapshot.phase = Phase::Stopped;
                        state.snapshot.last_error = None;
                        action = Some(ExitAction::NormalExit);
                    } else {
                        state.snapshot.phase = Phase::Failed;
                        let text = exit_text(&result);
                        state.snapshot.last_error = Some(text.clone());
                        action = Some(ExitAction::Crash(text));
                    }
                }
            }
        }
        signal.set(result.clone());
        match action {
            Some(ExitAction::Crash(text)) => {
                log::error(format_args!("fircd: {text}"));
                if self.inner.armed.load(AtomicOrdering::Acquire) {
                    self.publish_status("crash");
                    let info = match result {
                        ExitResult::Exited(info) => info,
                        ExitResult::WaitFailed(_) => ExitInfo {
                            code: None,
                            signal: None,
                        },
                    };
                    let _ = self.crash_tx.send(info);
                }
            }
            Some(ExitAction::NormalExit) => {
                log::info("fircd штатно остановлен извне (B37)");
                if self.inner.armed.load(AtomicOrdering::Acquire) {
                    self.publish_status("exit");
                }
            }
            None => {}
        }
    }

    pub(super) fn stop_owned_inner(&self, grace: Duration) -> Result<bool, Failure> {
        self.stop_owned_at(grace, None, true)
    }

    /// SIGTERM, ограниченное ожидание, SIGKILL и подтверждённый reap. При
    /// абсолютном дедлайне резервирует `kill_grace` до него, чтобы SIGKILL и
    /// reap успели завершиться в срок; принудительное снятие — W.
    pub(super) fn stop_owned_until(
        &self,
        grace: Duration,
        deadline: Option<Instant>,
    ) -> Result<bool, Failure> {
        self.stop_owned_at(grace, deadline, true)
    }

    fn stop_owned_at(
        &self,
        grace: Duration,
        deadline: Option<Instant>,
        cap_by_shutdown: bool,
    ) -> Result<bool, Failure> {
        let deadline = if cap_by_shutdown {
            match (deadline, self.shutdown_work_deadline()) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            }
        } else {
            deadline
        };
        self.note_budget("stop", grace);
        let (control, signal, pid) = {
            let mut state = self.lock_state();
            let Some(process) = state.process.as_mut() else {
                return Ok(false);
            };
            process.stop_requested = true;
            let values = (
                process.control.clone(),
                Arc::clone(&process.signal),
                process.pid,
            );
            state.snapshot.phase = Phase::Stopping;
            values
        };
        let terminate = control.terminate();
        let now = Instant::now();
        let term_deadline = deadline.map_or(now + grace, |at| {
            let latest = at.checked_sub(self.timings.kill_grace).unwrap_or(now).max(now);
            (now + grace).min(latest)
        });
        if signal.wait_until(term_deadline).is_some() {
            return Ok(true);
        }
        log::warn(format_args!(
            "fircd (pid {pid}) не завершился после SIGTERM, отправлен SIGKILL"
        ));
        let kill = control.kill();
        let now = Instant::now();
        let kill_deadline = deadline.map_or(now + self.timings.kill_grace, |at| {
            (now + self.timings.kill_grace).min(at.max(now))
        });
        if signal.wait_until(kill_deadline).is_some() {
            return Ok(true);
        }
        self.lock_state().snapshot.phase = Phase::Failed;
        let mut why = format!("fircd (pid {pid}) не завершился после SIGTERM и SIGKILL");
        if let Err(error) = terminate
            && !matches!(error, TerminateError::NotRunning)
        {
            why.push_str(&format!("; SIGTERM: {error}"));
        }
        if let Err(error) = kill
            && !matches!(error, TerminateError::NotRunning)
        {
            why.push_str(&format!("; SIGKILL: {error}"));
        }
        Err(Failure::new(502, "firc.stop_failed", why))
    }
}

enum ExitAction {
    Crash(String),
    NormalExit,
}

fn exit_text(result: &ExitResult) -> String {
    match result {
        ExitResult::Exited(info) => format!("fircd завершился ({info})"),
        ExitResult::WaitFailed(error) => format!("статус fircd не получен: {error}"),
    }
}
