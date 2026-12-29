//! Crash-safe смена владельца FIRC: маркер в файле данных, восстановление на старте
//! модуля и в хуке удаления (B25, B32, B36, B40).

use super::*;

impl Manager {
    /// Разрешить незавершённую смену владельца перед пользовательской операцией.
    pub(super) fn settle_pending(&self, touched: &mut bool) -> Result<(), RecoveryFailure> {
        if self.pending().is_none() {
            return Ok(());
        }
        *touched = true;
        self.recover_pending(None)
    }

    pub(super) fn recover_pending_start(
        &self,
        deadline: Option<Instant>,
    ) -> Result<(), RecoveryFailure> {
        let pending = self.pending();
        self.recover_pending(deadline)?;
        if pending == Some(Pending::Install) && self.package_confirmed_absent() {
            return Err(RecoveryFailure::returned(Failure::new(
                502,
                "firc.package_failed",
                "установка FIRC прервана вместе с модулем, пакет не поставлен — повторите",
            )));
        }
        // Владелец сменился без человека: журнал — единственное место, где это видно.
        match pending {
            Some(Pending::Install) => log::info("прерванная установка FIRC закончена: им управляет AWGM"),
            Some(Pending::Return) => log::info("прерванный возврат FIRC пользователю доведён до конца"),
            Some(_) => log::info("прерванная передача FIRC отменена: им снова управляет пользователь"),
            None => {}
        }
        Ok(())
    }

    fn recover_pending(&self, deadline: Option<Instant>) -> Result<(), RecoveryFailure> {
        match self.pending() {
            None => Ok(()),
            Some(Pending::Adopt | Pending::AdoptStarted) => {
                self.recover_adopt_impl(deadline, true)
            }
            Some(Pending::Return) => self.recover_return_impl(deadline, true),
            Some(Pending::Install) => self.settle_install().map_err(RecoveryFailure::incomplete),
        }
    }

    /// Хук удаления: вернуть FIRC пользователю и восстановить незавершённую передачу.
    pub(crate) fn uninstall_owner(&self, deadline: Instant) -> Result<(), RecoveryFailure> {
        self.settle_interrupted_install()?;
        if self.pending().is_some() || self.store.get().owner != Owner::Awgm {
            return self.recover_pending(Some(deadline));
        }
        let exclusive = self.exclusive().map_err(RecoveryFailure::incomplete)?;
        let right_held = holder_is_firc(&exclusive);
        self.set_pending_return()
            .map_err(RecoveryFailure::incomplete)?;
        self.run_return_from(Some(deadline), right_held, false, true)
    }

    /// Прерванная установка — до остального: от неё зависит, чей FIRC.
    pub(super) fn settle_interrupted_install(&self) -> Result<(), RecoveryFailure> {
        if self.pending() == Some(Pending::Install) {
            self.settle_install().map_err(RecoveryFailure::incomplete)?;
        }
        Ok(())
    }

    fn budget(base: Duration, deadline: Option<Instant>) -> Duration {
        deadline.map_or(base, |at| base.min(at.saturating_duration_since(Instant::now())))
    }

    pub(super) fn recover_adopt_impl(
        &self,
        deadline: Option<Instant>,
        start_service: bool,
    ) -> Result<(), RecoveryFailure> {
        let pending = self.pending();
        let requires_release = matches!(pending, Some(Pending::AdoptStarted));
        // Метку, стоявшую до передачи, модуль не снимает: нет её — снял человек, и
        // обратно она не ставится.
        let initial_disabled = self.pending_disabled() && self.disabled_flag();
        if self.has_process() {
            self.stop_owned_until(Self::budget(self.timings.stop_operation, deadline), deadline)
                .map_err(RecoveryFailure::incomplete)?;
            self.crash_if("recover-adopt:stop");
        }
        let exclusive = self.exclusive().map_err(RecoveryFailure::incomplete)?;
        if holder_is_firc(&exclusive) {
            if requires_release && !self.package_confirmed_absent() {
                if !self.has_process() {
                    self.stop_standalone(deadline)
                        .map_err(RecoveryFailure::incomplete)?;
                }
                self.run_release_until(deadline)
                    .map_err(RecoveryFailure::incomplete)?;
                self.crash_if("recover-adopt:release");
            }
            self.free_right().map_err(RecoveryFailure::incomplete)?;
            self.crash_if("recover-adopt:free");
        }
        if !initial_disabled {
            system::remove_disabled(&self.root).map_err(|error| {
                RecoveryFailure::incomplete(Failure::internal(format!(
                    "снять метку {}: {error}",
                    self.disabled_path()
                )))
            })?;
        }
        self.crash_if("recover-adopt:flag");
        if self.store.get().owner != Owner::User {
            self.write_owner(Owner::User)
                .map_err(RecoveryFailure::incomplete)?;
        }
        let attempt = if start_service && !initial_disabled {
            self.recover_standalone_attempt(deadline, true, Some("recover-adopt:start"))
        } else {
            Ok(())
        };
        self.finish_after_service_attempt(attempt, "recover-adopt:clear")
    }

    pub(super) fn recover_return_impl(
        &self,
        deadline: Option<Instant>,
        start_service: bool,
    ) -> Result<(), RecoveryFailure> {
        let right_held = if self.store.get().owner == Owner::Awgm {
            let exclusive = self.exclusive().map_err(RecoveryFailure::incomplete)?;
            holder_is_firc(&exclusive)
        } else {
            false
        };
        self.run_return_from(deadline, right_held, false, start_service)
    }

    /// Общие шаги возврата: от остановки процесса до `S99firc restart` и снятия маркера.
    /// С `rollback_precommit` ошибка до записи `owner=user` откатывает изменения к AWGM;
    /// без `start_service` служба остаётся стоять.
    pub(super) fn run_return_from(
        &self,
        deadline: Option<Instant>,
        right_held: bool,
        rollback_precommit: bool,
        start_service: bool,
    ) -> Result<(), RecoveryFailure> {
        let flag_before = self.disabled_flag();
        if self.store.get().owner == Owner::Awgm {
            let mut was_running = false;
            if let Err(error) = self.quiet(deadline, right_held, &mut was_running) {
                return Err(self.precommit_error(
                    error,
                    rollback_precommit,
                    was_running,
                    right_held,
                    flag_before,
                ));
            }
            self.crash_if("return:release");
            if let Err(error) = system::remove_disabled(&self.root) {
                let failure = Failure::internal(format!(
                    "снять метку {}: {error}",
                    self.disabled_path()
                ));
                return Err(self.precommit_error(
                    failure,
                    rollback_precommit,
                    was_running,
                    right_held,
                    flag_before,
                ));
            }
            self.crash_if("return:flag");
            if right_held && let Err(error) = self.free_right() {
                return Err(self.precommit_error(
                    error,
                    rollback_precommit,
                    was_running,
                    right_held,
                    flag_before,
                ));
            }
            self.crash_if("return:free");
            if let Err(error) = self.commit_return_owner() {
                return Err(self.precommit_error(
                    error,
                    rollback_precommit,
                    was_running,
                    right_held,
                    flag_before,
                ));
            }
            self.crash_if("return:owner");
        }

        // Владелец уже пользователь: обратно в AWGM не откатываем (B36/B40).
        let attempt = if start_service {
            self.recover_standalone_attempt(deadline, false, Some("return:start"))
        } else {
            Ok(())
        };
        self.finish_after_service_attempt(attempt, "return:clear")
    }

    /// Остановить `fircd` и снять его правила; `was_running` — свой процесс работал.
    /// Без права и без процесса снимать нечего.
    pub(super) fn quiet(
        &self,
        deadline: Option<Instant>,
        right_held: bool,
        was_running: &mut bool,
    ) -> Result<(), Failure> {
        if self.has_process() {
            *was_running = self.stop_owned_until(
                Self::budget(self.timings.stop_operation, deadline),
                deadline,
            )?;
            self.crash_if("return:stop");
        }
        if (*was_running || right_held) && !self.package_confirmed_absent() {
            if !self.has_process() {
                self.stop_standalone(deadline)?;
            }
            self.run_release_until(deadline)?;
        }
        Ok(())
    }

    fn precommit_error(
        &self,
        failure: Failure,
        rollback_precommit: bool,
        was_running: bool,
        right_held: bool,
        flag_before: bool,
    ) -> RecoveryFailure {
        if !rollback_precommit {
            return RecoveryFailure::incomplete(failure);
        }
        let mut ownership_errors = Vec::new();
        self.restore_flag(flag_before, &mut ownership_errors);
        if right_held && let Err(right) = self.take_right() {
            ownership_errors.push(format!("вернуть право группы: {}", right.message));
        }
        let mut process_errors = Vec::new();
        self.restore_running(was_running, &mut process_errors);
        let mut parts = vec![failure.message.clone()];
        parts.extend(ownership_errors.iter().cloned());
        parts.extend(process_errors);
        let failure = with_message(failure, parts.join("; "));
        // Метка/право/владелец восстановлены — это уже не незавершённый return:
        // маркер снимается даже если managed fircd не удалось снова запустить.
        if ownership_errors.is_empty()
            && let Err(clear) = self.clear_pending_marker()
        {
            let message = format!(
                "{}; снять маркер незавершённого возврата: {}",
                failure.message, clear.message
            );
            return RecoveryFailure::incomplete(Failure::new(clear.status, clear.code, message));
        }
        RecoveryFailure {
            failure,
            ownership_returned: false,
        }
    }

    fn recover_standalone_attempt(
        &self,
        deadline: Option<Instant>,
        still_starting_ok: bool,
        crash_point: Option<&'static str>,
    ) -> Result<(), RecoveryFailure> {
        // Вместе с пакетом удалён и S99firc: запускать нечего.
        if self.package_confirmed_absent() {
            return Ok(());
        }
        let timeout = Self::budget(self.timings.start_standalone, deadline);
        match self.restart_standalone_for_rollback(timeout) {
            Ok(StartOutcome::Ok | StartOutcome::Deferred { .. } | StartOutcome::Cancelled) => {}
            Ok(StartOutcome::StillStarting) if still_starting_ok => {}
            Ok(outcome) => {
                return Err(RecoveryFailure::returned(
                    self.start_failure_after_return(start_outcome_detail(outcome)),
                ));
            }
            Err(error) if self.has_process() => return Err(RecoveryFailure::incomplete(error)),
            Err(error) => {
                return Err(RecoveryFailure::returned(
                    self.start_failure_after_return(error.message),
                ));
            }
        }
        if let Some(point) = crash_point {
            self.crash_if(point);
        }
        Ok(())
    }

    /// Попытка службы сделана (или не требовалась) — маркер снимается при любом
    /// её исходе, кроме незавершённого восстановления владельца/метки/права.
    fn finish_after_service_attempt(
        &self,
        attempt: Result<(), RecoveryFailure>,
        crash_clear: &'static str,
    ) -> Result<(), RecoveryFailure> {
        let attempt = match attempt {
            Err(error) if !error.ownership_returned => return Err(error),
            other => other,
        };
        let clear = self.clear_pending_marker().map_err(|error| {
            Failure::new(
                error.status,
                error.code,
                format!(
                    "снять маркер незавершённой смены владельца: {}",
                    error.message
                ),
            )
        });
        match (attempt, clear) {
            (Ok(()), Ok(())) => {
                self.crash_if(crash_clear);
                Ok(())
            }
            (Ok(()), Err(clear)) => Err(RecoveryFailure::incomplete(clear)),
            (Err(attempt), Ok(())) => Err(attempt),
            (Err(attempt), Err(clear)) => Err(RecoveryFailure::incomplete(Failure::new(
                clear.status,
                clear.code,
                format!("{}; {}", attempt.failure.message, clear.message),
            ))),
        }
    }

    fn start_failure_after_return(&self, detail: String) -> Failure {
        let holder = self
            .exclusive()
            .ok()
            .and_then(|state| state.holder)
            .filter(|holder| !holder_is_firc_value(holder.as_str()));
        let message = match holder {
            Some(holder) => format!(
                "FIRC возвращён пользователю, но не запустится, пока включён другой движок {holder}: {detail}"
            ),
            None => format!("FIRC возвращён пользователю; {detail}"),
        };
        Failure::new(502, "firc.standalone_failed", message)
    }
}

fn start_outcome_detail(outcome: StartOutcome) -> String {
    match outcome {
        StartOutcome::StillStarting => {
            "S99firc restart не завершился до срока; служба продолжает запуск".to_owned()
        }
        StartOutcome::Failed { exit, reason } => {
            with_reason(&format!("S99firc restart завершился ({exit})"), &reason)
        }
        _ => unreachable!("успешный StartOutcome не является отказом"),
    }
}
