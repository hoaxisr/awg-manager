//! Передача FIRC под управление AWGM и возврат пользователю.

use super::*;

impl Manager {
    /// Передать FIRC под управление AWGM (B32).
    pub fn adopt(&self) -> Result<(), Failure> {
        let _active = self.enter()?;
        let mut touched = false;
        if let Err(error) = self.settle_pending(&mut touched) {
            return self.finish_operation("adopt", Err(error.failure), touched);
        }
        let result = self.adopt_inner(&mut touched);
        self.finish_operation("adopt", result, touched)
    }

    fn adopt_inner(&self, touched: &mut bool) -> Result<(), Failure> {
        if self.owner() == Owner::Awgm {
            // Повтор передачи не запускает второй экземпляр: метка остаётся,
            // состояние процесса не трогается.
            if !self.disabled_flag() {
                *touched = true;
            }
            self.ensure_flag()?;
            return Ok(());
        }
        let launch = self.package_launch()?;
        let exclusive = self.exclusive()?;
        if let Some(failure) = right_conflict(&exclusive) {
            return Err(failure);
        }
        if self.has_process() {
            return Err(Failure::new(
                409,
                "firc.launch_failed",
                "принадлежащий fircd уже существует",
            ));
        }
        let right_present = holder_is_firc(&exclusive);
        let initial_disabled = self.disabled_flag();

        // Маркер (вместе с исходным состоянием метки) — до первого побочного
        // эффекта: гибель после него откатывается на старте и в хуке удаления.
        self.set_pending_adopt(initial_disabled)?;
        *touched = true;
        self.crash_if("adopt:pending");

        if !right_present && let Err(error) = self.take_right() {
            return self.adopt_rollback(error, false);
        }
        self.crash_if("adopt:right");

        if !initial_disabled && let Err(error) = system::set_disabled(&self.root) {
            let failure = Failure::internal(format!("метка {}: {error}", self.disabled_path()));
            return self.adopt_rollback(failure, false);
        }
        self.crash_if("adopt:flag");

        let stop_restore = match self.stop_standalone_outcome(self.timings.stop_standalone) {
            Ok(StopOutcome::Ok) => {
                self.crash_if("adopt:stop");
                true
            }
            Ok(StopOutcome::Timeout { reason }) => {
                let failure = Failure::new(
                    502,
                    "firc.standalone_failed",
                    format!("S99firc stop: {reason}"),
                );
                return self.adopt_rollback(failure, true);
            }
            Ok(StopOutcome::Cancelled) => {
                return self.adopt_rollback(
                    Failure::unavailable("S99firc stop отменён остановкой модуля"),
                    true,
                );
            }
            Ok(StopOutcome::Failed { exit, reason }) => {
                let failure = Failure::new(
                    502,
                    "firc.standalone_failed",
                    with_reason(&format!("S99firc stop завершился ({exit})"), &reason),
                );
                return self.adopt_rollback(failure, false);
            }
            Err(error) => return self.adopt_rollback(error, false),
        };

        // С этого момента принадлежащий fircd может изменить маршрутизацию:
        // откат обязан подтвердить `--release` перед освобождением права.
        if let Err(error) = self.set_pending_adopt_started(initial_disabled) {
            return self.adopt_rollback(error, stop_restore);
        }
        self.crash_if("adopt:launch-marker");

        if let Err(error) = self.start_process(launch, self.timings.ready_operation) {
            return self.adopt_rollback(error, stop_restore);
        }
        self.crash_if("adopt:start");

        if let Err(error) = self.commit_adopt_owner() {
            return self.adopt_rollback(error, stop_restore);
        }
        self.crash_if("adopt:owner");
        Ok(())
    }

    fn adopt_rollback(&self, failure: Failure, restore_service: bool) -> Result<(), Failure> {
        let mut message = failure.message.clone();
        if let Err(rollback) = self.recover_adopt_impl(None, restore_service, false) {
            message = format!("{message}; откат: {}", rollback.failure.message);
        }
        Err(with_message(failure, message))
    }

    /// Вернуть FIRC пользователю (B36): остановить дочерний `fircd`, снять
    /// метку, записать владельца и запустить `S99firc start`.
    pub fn return_to_user(&self) -> Result<(), Failure> {
        let _active = self.enter()?;
        let mut touched = false;
        if matches!(self.pending(), Some(Pending::Adopt | Pending::AdoptStarted))
            && let Err(error) = self.settle_pending(&mut touched)
        {
            return self.finish_operation("return", Err(error.failure), touched);
        }
        let result = self.return_inner(&mut touched);
        self.finish_operation("return", result, touched)
    }

    fn return_inner(&self, touched: &mut bool) -> Result<(), Failure> {
        if matches!(self.pending(), Some(Pending::Return)) {
            *touched = true;
            return self
                .recover_return_impl(None, false)
                .map_err(|error| error.failure);
        }
        if self.owner() != Owner::Awgm {
            return Err(Failure::new(
                409,
                "firc.owner_user",
                "FIRC уже принадлежит пользователю",
            ));
        }
        let exclusive = self.exclusive()?;
        let right_held = holder_is_firc(&exclusive);
        self.set_pending_return()?;
        *touched = true;
        self.crash_if("return:pending");
        self.run_return_from(None, right_held, true, false)
            .map_err(|error| error.failure)
    }
}
