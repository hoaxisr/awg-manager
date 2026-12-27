//! Включение, выключение и перезапуск принадлежащего FIRC.

use super::*;

impl Manager {
    /// Подтвердить `--release` и только затем вернуть вновь взятое право.
    /// `Err` — текст для исходного отказа: без подтверждения право остаётся FIRC.
    fn release_and_free_taken_right(&self, timeout: Duration) -> Result<(), String> {
        match self.run_release_timeout(timeout) {
            Ok(()) => self.free_right().map_err(|error| error.message),
            Err(release) => Err(format!(
                "высвобождение трафика перед отказом: {}",
                release.message
            )),
        }
    }

    /// Включить FIRC: взять право группы и запустить принадлежащий `fircd` (B7, B10).
    pub fn enable(&self) -> Result<(), Failure> {
        let _active = self.enter()?;
        let mut touched = false;
        if let Err(error) = self.settle_pending(&mut touched) {
            return self.finish_operation("enable", Err(error.failure), touched);
        }
        let result = self.enable_inner(&mut touched);
        self.finish_operation("enable", result, touched)
    }

    fn enable_inner(&self, touched: &mut bool) -> Result<(), Failure> {
        if self.owner() != Owner::Awgm {
            return Err(Failure::owner_user("включение"));
        }
        let launch = self.package_launch()?;
        let exclusive = self.exclusive()?;
        let took_right = self.claim_right(&exclusive, touched)?;
        if !self.disabled_flag() {
            *touched = true;
        }
        if let Err(mut failure) = self.ensure_flag() {
            if took_right && let Err(detail) =
                self.release_and_free_taken_right(self.timings.release)
            {
                failure.message = format!("{}; {}", failure.message, detail);
            }
            return Err(failure);
        }

        if self.lock_state().process.is_some() {
            if self.running() {
                return Ok(());
            }
            let mut error = Failure::new(
                409,
                "firc.launch_failed",
                "предыдущий fircd ещё не перехвачен",
            );
            if took_right {
                *touched = true;
                if let Err(detail) = self.release_and_free_taken_right(self.timings.release) {
                    error.message = format!("{}; {}", error.message, detail);
                }
            }
            return Err(error);
        }

        *touched = true;
        if let Err(error) = self.start_process(launch, self.timings.ready_operation) {
            let mut errors = vec![error.message.clone()];
            if took_right
                && !self.has_process()
                && let Err(detail) = self.release_and_free_taken_right(self.timings.release)
            {
                errors.push(detail);
            }
            return Err(with_message(error, errors.join("; ")));
        }
        Ok(())
    }

    /// Выключить FIRC: остановить дочерний процесс, подтвердить `--release`
    /// и освободить право группы (B8, B25). Подтверждённое отсутствие пакета
    /// позволяет освободить право без `--release` (B55).
    pub fn disable(&self) -> Result<(), Failure> {
        let _active = self.enter()?;
        let mut touched = false;
        if let Err(error) = self.settle_pending(&mut touched) {
            return self.finish_operation("disable", Err(error.failure), touched);
        }
        let result = self.disable_inner(&mut touched);
        self.finish_operation("disable", result, touched)
    }

    fn disable_inner(&self, touched: &mut bool) -> Result<(), Failure> {
        if self.owner() != Owner::Awgm {
            return Err(Failure::owner_user("выключение"));
        }
        let exclusive = self.exclusive()?;
        let right_held = holder_is_firc(&exclusive);
        if !self.disabled_flag() {
            *touched = true;
        }
        self.ensure_flag()?;
        let was_running = self.stop_and_release(right_held, touched)?;
        if right_held {
            *touched = true;
            if let Err(error) = self.free_right() {
                let mut errors = vec![error.message.clone()];
                self.restore_running(was_running, &mut errors);
                return Err(Failure::new(error.status, error.code, errors.join("; ")));
            }
        }
        Ok(())
    }

    /// Перезапустить принадлежащий `fircd`, не меняя выбор движка (B10).
    pub fn restart(&self) -> Result<(), Failure> {
        let _active = self.enter()?;
        let mut touched = false;
        if let Err(error) = self.settle_pending(&mut touched) {
            return self.finish_operation("restart", Err(error.failure), touched);
        }
        let result = self.restart_inner(&mut touched);
        self.finish_operation("restart", result, touched)
    }

    fn restart_inner(&self, touched: &mut bool) -> Result<(), Failure> {
        if self.owner() != Owner::Awgm {
            return Err(Failure::owner_user("перезапуск"));
        }
        let launch = self.package_launch()?;
        let exclusive = self.exclusive()?;
        if !holder_is_firc(&exclusive) {
            return Err(Failure::new(
                409,
                "firc.not_enabled",
                "FIRC не выбран движком маршрутизации (право группы не у FIRC)",
            ));
        }
        if !self.disabled_flag() {
            *touched = true;
        }
        self.ensure_flag()?;
        if self.has_process() {
            *touched = true;
        }
        self.stop_owned_inner(self.timings.stop_operation)?;
        *touched = true;
        self.start_process(launch, self.timings.ready_operation)?;
        Ok(())
    }
}
