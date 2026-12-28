//! Стартовое сведение системы и восстановление принадлежащего процесса.

use super::*;

impl Manager {
    /// Идемпотентно приводит систему к желаемому состоянию: восстановление
    /// незавершённой смены владельца, затем запуск принадлежащего `fircd`.
    fn reconcile_owned(
        &self,
        ready_deadline: Instant,
        cleanup_deadline: Instant,
        touched: &mut bool,
    ) -> Result<bool, Failure> {
        if self.owner() != Owner::Awgm {
            return Ok(false);
        }
        if !self.disabled_flag() {
            *touched = true;
        }
        self.ensure_flag()?;
        let info = self.detect_package()?;
        if !matches!(info, PackageInfo::Ready { .. }) {
            return Ok(false);
        }
        let exclusive = self.rt.block_on(self.core.exclusive()).map_err(Failure::from_core)?;
        if !holder_is_firc(&exclusive) {
            return Ok(false);
        }
        if self.lock_state().process.is_some() {
            if self.running() {
                return Ok(true);
            }
            return Err(Failure::new(
                409,
                "firc.launch_failed",
                "предыдущий fircd ещё не перехвачен",
            ));
        }
        let launch = self.launch_spec(&info)?;
        if Instant::now() >= ready_deadline {
            return Err(Failure::new(
                502,
                "firc.launch_failed",
                "срок стартового сведения FIRC истёк до запуска fircd",
            ));
        }
        *touched = true;
        let ready_budget = ready_deadline.saturating_duration_since(Instant::now());
        self.start_process_until(
            launch,
            ready_deadline,
            ready_budget,
            self.timings.stop_start_grace,
            Some(cleanup_deadline),
        )?;
        Ok(true)
    }

    /// Идемпотентное приведение системы к желаемому состоянию на старте
    /// (MODULES.md §4, B32, B37, B40). Весь старт ограничен одним абсолютным
    /// дедлайном; часть его заранее оставлена на cleanup.
    pub fn converge_on_start(&self) -> Result<(), Failure> {
        let _active = self.enter()?;
        let mut touched = false;
        let deadline = Instant::now() + self.timings.start_budget;
        let reserve = self.timings.start_cleanup_reserve.min(self.timings.start_budget);
        let ready_deadline = deadline.checked_sub(reserve).unwrap_or(deadline);
        let result = self
            .recover_pending_start(Some(deadline))
            .map_err(|error| error.failure)
            .and_then(|()| {
                self.reconcile_owned(ready_deadline, deadline, &mut touched)
                    .map(drop)
            });
        if let Err(error) = &result {
            self.start_failed(&error.message);
        }
        result
    }

    /// FIRC на старте модуля не запущен: причина — в журнал и статус (B40).
    pub fn start_failed(&self, message: &str) {
        self.set_last_error(Some(message.to_owned()));
        log::error(format_args!("приведение FIRC: {message}"));
    }
}
