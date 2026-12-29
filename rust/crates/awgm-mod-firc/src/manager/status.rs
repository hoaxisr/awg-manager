//! Публичные запросы состояния, общие обёртки владельца и учёт активных операций.

use super::*;

impl Manager {
    /// Общий замок изменяющих операций (B33).
    pub fn op_lock(&self) -> Arc<OpLock> {
        Arc::clone(&self.lock)
    }

    /// Снимок состояния интеграции для `GET /status`.
    pub fn snapshot(&self) -> Snapshot {
        self.lock_state().snapshot.clone()
    }

    pub fn owner(&self) -> Owner {
        self.lock_state().snapshot.owner
    }

    pub fn running(&self) -> bool {
        self.lock_state().snapshot.running()
    }

    /// Состояние сменилось само, не операцией: о своих началах и концах говорит `OpLock`.
    pub(super) fn publish_status(&self, reason: &str) {
        self.lock.publish_status(reason);
    }

    /// Наличие метки `disabled` (B32).
    pub fn disabled_flag(&self) -> bool {
        system::disabled_present(&self.root)
    }

    /// Право на группу `routing` сейчас у FIRC (`GET /exclusive`).
    pub fn right_held(&self) -> Result<bool, Failure> {
        let state = self.rt.block_on(self.core.exclusive()).map_err(Failure::from_core)?;
        Ok(holder_is_firc(&state))
    }

    #[cfg(test)]
    pub(crate) fn set_crash_after(&self, point: Option<&'static str>) {
        self.inner
            .hooks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .crash_after = point;
    }

    #[cfg(test)]
    pub(crate) fn fail_next_write(&self, label: &'static str) {
        self.inner
            .hooks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .fail_write = Some(label);
    }

    #[cfg(test)]
    pub(crate) fn set_shutdown_waiting_hook(&self, tx: tokio::sync::oneshot::Sender<()>) {
        self.inner
            .hooks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .shutdown_waiting = Some(tx);
    }

    pub(super) fn enter(&self) -> Result<ActiveGuard<'_>, Failure> {
        let mut active = self.inner.active.lock().unwrap_or_else(PoisonError::into_inner);
        if active.stopping {
            return Err(Failure::unavailable("модуль останавливается"));
        }
        active.count += 1;
        Ok(ActiveGuard { inner: &self.inner })
    }

    pub(super) fn lock_state(&self) -> MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn has_process(&self) -> bool {
        self.lock_state().process.is_some()
    }

    pub(super) fn set_last_error(&self, error: Option<String>) {
        self.lock_state().snapshot.last_error = error;
    }

    /// [`Manager::operation`], до которой доведена незавершённая смена владельца.
    pub(super) fn run_operation(
        &self,
        reason: &str,
        run: impl FnOnce(&mut bool) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        self.operation(reason, |touched| {
            self.settle_pending(touched).map_err(|error| error.failure)?;
            run(touched)
        })
    }

    /// Изменяющая операция: пока ставит пакет `opkg` прежнего запуска модуля — отказ, итог — в статус и
    /// журнал. `run` ставит `touched`, как только что-то изменил.
    pub(super) fn operation(
        &self,
        reason: &str,
        run: impl FnOnce(&mut bool) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        let _active = self.enter()?;
        let mut touched = false;
        let result = self.opkg_idle().and_then(|()| run(&mut touched));
        self.finish_operation(reason, result, touched)
    }

    fn finish_operation(
        &self,
        reason: &str,
        result: Result<(), Failure>,
        touched: bool,
    ) -> Result<(), Failure> {
        match &result {
            Ok(()) => {
                self.set_last_error(None);
            }
            Err(failure) => {
                // Чистый отказ до любых действий не меняет ни lastError, ни
                // наблюдаемое состояние (B40); штатный
                // пользовательский отказ — W, реальная ошибка без действий — E.
                if touched {
                    log::error(format_args!("{reason}: {}", failure.message));
                    self.set_last_error(Some(failure.message.clone()));
                } else if failure.status >= 500 {
                    log::error(format_args!("{reason}: {}", failure.message));
                } else {
                    log::warn(format_args!("{reason}: {}", failure.message));
                }
            }
        }
        result
    }
}
