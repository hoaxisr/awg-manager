//! Общие вспомогательные шаги операций: метка, пакет, право, данные и внешние команды.

use awgm_store::{Changed, UpdateError};
use serde_json::json;

use super::*;

#[derive(Clone, Copy)]
pub(super) enum DataEdit {
    Pending {
        pending: Option<Pending>,
        disabled: Option<bool>,
    },
    Owner(Owner),
    OwnerAndPending {
        owner: Owner,
        pending: Option<Pending>,
        disabled: Option<bool>,
    },
}

impl DataEdit {
    #[cfg(test)]
    fn label(self) -> &'static str {
        match self {
            Self::Pending { .. } => "pending",
            Self::Owner(_) => "owner",
            Self::OwnerAndPending { .. } => "owner_clear",
        }
    }

    fn owner(self) -> Option<Owner> {
        match self {
            Self::Pending { .. } => None,
            Self::Owner(owner) | Self::OwnerAndPending { owner, .. } => Some(owner),
        }
    }
}

impl Manager {
    pub(super) fn disabled_path(&self) -> String {
        self.root.join(DISABLED_PATH).display().to_string()
    }

    pub(super) fn ensure_flag(&self) -> Result<(), Failure> {
        if system::disabled_present(&self.root) {
            return Ok(());
        }
        system::set_disabled(&self.root)
            .map_err(|e| Failure::internal(format!("метка {}: {e}", self.disabled_path())))
    }

    pub(super) fn restore_flag(&self, previous: bool, errors: &mut Vec<String>) {
        if system::disabled_present(&self.root) == previous {
            return;
        }
        let result = if previous {
            system::set_disabled(&self.root)
        } else {
            system::remove_disabled(&self.root)
        };
        if let Err(error) = result {
            errors.push(format!("вернуть метку {}: {error}", self.disabled_path()));
        }
    }

    pub(super) fn pending(&self) -> Option<Pending> {
        self.store.get().pending
    }

    fn write_data(&self, edit: DataEdit) -> Result<(), Failure> {
        #[cfg(test)]
        {
            let mut hooks = self.inner.hooks.lock().unwrap_or_else(PoisonError::into_inner);
            if hooks.fail_write == Some(edit.label()) {
                hooks.fail_write = None;
                return Err(Failure::internal("тестовая ошибка записи данных"));
            }
        }
        let owner = edit.owner();
        let result = self.rt.block_on(self.store.update(move |data| {
            match edit {
                DataEdit::Pending { pending, disabled } => {
                    data.pending = pending;
                    data.pending_disabled = disabled;
                }
                DataEdit::Owner(owner) => data.owner = owner,
                DataEdit::OwnerAndPending {
                    owner,
                    pending,
                    disabled,
                } => {
                    data.owner = owner;
                    data.pending = pending;
                    data.pending_disabled = disabled;
                }
            }
            Ok::<(), Infallible>(())
        }));
        match result {
            Ok(Changed::Written | Changed::Unchanged) => {
                if let Some(owner) = owner {
                    self.lock_state().snapshot.owner = owner;
                }
                Ok(())
            }
            Err(UpdateError::Rejected(never)) => match never {},
            Err(UpdateError::Io(error)) => Err(Failure::internal(error.to_string())),
            Err(UpdateError::Closed) => Err(Failure::internal("хранилище модуля закрыто")),
        }
    }

    pub(super) fn pending_disabled(&self) -> bool {
        match self.pending() {
            Some(Pending::Adopt | Pending::AdoptStarted | Pending::Install) => {
                self.store.get().pending_disabled.unwrap_or(false)
            }
            _ => false,
        }
    }

    pub(super) fn set_pending_adopt(&self, disabled: bool) -> Result<(), Failure> {
        self.write_data(DataEdit::Pending {
            pending: Some(Pending::Adopt),
            disabled: Some(disabled),
        })
    }

    pub(super) fn set_pending_adopt_started(&self, disabled: bool) -> Result<(), Failure> {
        self.write_data(DataEdit::Pending {
            pending: Some(Pending::AdoptStarted),
            disabled: Some(disabled),
        })
    }

    pub(super) fn set_pending_install(&self, disabled: bool) -> Result<(), Failure> {
        self.write_data(DataEdit::Pending {
            pending: Some(Pending::Install),
            disabled: Some(disabled),
        })
    }

    pub(super) fn set_pending_return(&self) -> Result<(), Failure> {
        self.write_data(DataEdit::Pending {
            pending: Some(Pending::Return),
            disabled: None,
        })
    }

    pub(super) fn clear_pending_marker(&self) -> Result<(), Failure> {
        self.write_data(DataEdit::Pending {
            pending: None,
            disabled: None,
        })
    }

    pub(super) fn commit_adopt_owner(&self) -> Result<(), Failure> {
        self.write_data(DataEdit::OwnerAndPending {
            owner: Owner::Awgm,
            pending: None,
            disabled: None,
        })
    }

    pub(super) fn commit_return_owner(&self) -> Result<(), Failure> {
        self.write_data(DataEdit::Owner(Owner::User))
    }

    pub(super) fn write_owner(&self, owner: Owner) -> Result<(), Failure> {
        self.write_data(DataEdit::Owner(owner))
    }

    pub(super) fn detect_package(&self) -> Result<PackageInfo, Failure> {
        package::detect(&self.root, MINIMUM_VERSION)
            .map_err(|error: PackageStateError| Failure::internal(error.to_string()))
    }

    /// Пакет подтверждённо отсутствует (не ошибка чтения, не Unsupported и не
    /// отсутствие бинаря при установленном пакете — только `Absent`).
    pub(super) fn package_confirmed_absent(&self) -> bool {
        matches!(self.detect_package(), Ok(PackageInfo::Absent))
    }

    /// Проверяет готовность пакета и разрешает запуск его бинаря.
    pub(super) fn package_launch(&self) -> Result<LaunchSpec, Failure> {
        let info = self.detect_package()?;
        if !matches!(info, PackageInfo::Ready { .. }) {
            return Err(Failure::not_ready(&info));
        }
        self.launch_spec(&info)
    }

    /// Текущее состояние права `/exclusive`.
    pub(super) fn exclusive(&self) -> Result<ExclusiveState, Failure> {
        self.rt.block_on(self.core.exclusive()).map_err(Failure::from_core)
    }

    /// Взять свободное право группы (`POST /exclusive`) для adopt/enable;
    /// `true` — право взято этой операцией, `false` — уже было у FIRC.
    pub(super) fn claim_right(
        &self,
        exclusive: &ExclusiveState,
        touched: &mut bool,
    ) -> Result<bool, Failure> {
        if holder_is_firc(exclusive) {
            return Ok(false);
        }
        if let Some(failure) = right_conflict(exclusive) {
            return Err(failure);
        }
        *touched = true;
        self.take_right()?;
        Ok(true)
    }

    /// Останавливает принадлежащий процесс (бюджет операции) и подтверждает
    /// `--release`, если он работал или право FIRC занято.
    pub(super) fn stop_and_release(
        &self,
        right_held: bool,
        touched: &mut bool,
    ) -> Result<bool, Failure> {
        if self.has_process() {
            *touched = true;
        }
        let was_running = self.stop_owned_inner(self.timings.stop_operation)?;
        if was_running || right_held {
            *touched = true;
            // B40: подтверждённое отсутствие пакета — освобождать нечего,
            // `--release` пропускается. Ошибка чтения/Unsupported/нет бинаря
            // пакета отсутствием не считаются.
            if !self.package_confirmed_absent()
                && let Err(error) = self.run_release_timeout(self.timings.release)
            {
                let mut errors = vec![error.message.clone()];
                self.restore_running(was_running, &mut errors);
                return Err(with_message(error, errors.join("; ")));
            }
        }
        Ok(was_running)
    }

    pub(super) fn launch_spec(&self, info: &PackageInfo) -> Result<LaunchSpec, Failure> {
        let launch = LaunchSpec::authorize(
            package::binary_path(&self.root),
            self.root.join(CONFIG_PATH),
            info,
        )
        .map_err(|refused: LaunchRefused| match refused {
            LaunchRefused::NotReady(info) => Failure::not_ready(&info),
            LaunchRefused::VersionBelowMinimum { version, minimum } => Failure::new(
                409,
                "firc.not_ready",
                format!("версия firc {version} ниже минимальной {minimum}"),
            ),
        })?;
        let executable = launch.executable();
        match executable.try_exists() {
            Ok(true) => Ok(launch),
            Ok(false) => Err(Failure::new(
                502,
                "firc.launch_failed",
                format!(
                    "бинарь {} отсутствует — переустановите пакет FIRC",
                    executable.display()
                ),
            )),
            Err(error) => Err(Failure::internal(format!(
                "{}: {error}",
                executable.display()
            ))),
        }
    }

    pub(super) fn free_right(&self) -> Result<(), Failure> {
        self.rt
            .block_on(self.core.exclusive_free())
            .map_err(Failure::from_core)
    }

    pub(super) fn take_right(&self) -> Result<(), Failure> {
        self.rt
            .block_on(self.core.exclusive_take())
            .map_err(Failure::from_core)
    }

    pub(super) fn run_release_timeout(&self, timeout: Duration) -> Result<(), Failure> {
        self.note_budget("release", timeout);
        self.release_result(system::run_release(&self.root, &self.run_dir, timeout, &self.cancel))
    }

    fn release_result(
        &self,
        result: Result<ReleaseOutcome, ReleaseError>,
    ) -> Result<(), Failure> {
        match result {
            Ok(ReleaseOutcome::Released) => {
                self.lock_state().killed = false;
                Ok(())
            }
            Ok(outcome) => Err(release_failure(outcome)),
            Err(error) => Err(release_error_failure(error)),
        }
    }

    /// `--release` с абсолютным дедлайном (recovery/startup/hook): и ожидание, и
    /// пауза SIGTERM укладываются в остаток дедлайна.
    pub(super) fn run_release_until(&self, deadline: Option<Instant>) -> Result<(), Failure> {
        let Some(deadline) = deadline else {
            return self.run_release_timeout(self.timings.release);
        };
        let total = self
            .timings
            .release
            .min(deadline.saturating_duration_since(Instant::now()));
        self.note_budget("release", total);
        if total.is_zero() {
            return Err(release_failure(ReleaseOutcome::Timeout {
                reason: "срок --release по дедлайну истёк".to_owned(),
            }));
        }
        self.release_result(system::run_release_bounded(
            &self.root,
            &self.run_dir,
            total,
            Some(&self.cancel),
        ))
    }

    /// `--release` при остановке модуля: уже взведённая отмена cleanup не подавляет.
    pub(super) fn run_release_shutdown(&self, budget: Duration) -> Result<(), Failure> {
        self.note_budget("release", budget);
        self.release_result(system::run_release_bounded(&self.root, &self.run_dir, budget, None))
    }

    /// `S99firc stop`: при передаче и перед обязательным `--release` в recovery,
    /// если собственного перехваченного процесса уже нет (B25/B40).
    pub(super) fn stop_standalone(&self, deadline: Option<Instant>) -> Result<(), Failure> {
        let total = match deadline {
            Some(at) => self
                .timings
                .stop_standalone
                .min(at.saturating_duration_since(Instant::now())),
            None => self.timings.stop_standalone,
        };
        self.note_budget("stop_standalone", total);
        // Зависшему fircd S99firc даёт 60 с до SIGKILL: старту модуля и хуку этого
        // не дождаться, операции из панели — хватает.
        let hint = match deadline {
            Some(_) => "; повторите действие с FIRC из панели — там срок больше",
            None => "",
        };
        if deadline.is_some() && total.is_zero() {
            return Err(Failure::new(
                502,
                "firc.standalone_failed",
                format!("S99firc stop: срок восстановления истёк{hint}"),
            ));
        }
        let outcome = if deadline.is_some() {
            system::stop_standalone_bounded(&self.root, &self.run_dir, total, &self.cancel)
        } else {
            system::stop_standalone(&self.root, &self.run_dir, total, &self.cancel)
        }
        .map_err(init_failure)?;
        match outcome {
            StopOutcome::Ok => Ok(()),
            StopOutcome::Failed { exit, reason } => Err(Failure::new(
                502,
                "firc.standalone_failed",
                with_reason(&format!("S99firc stop завершился ({exit})"), &reason),
            )),
            StopOutcome::Timeout { reason } => Err(Failure::new(
                502,
                "firc.standalone_failed",
                format!("S99firc stop: {reason}{hint}"),
            )),
            StopOutcome::Cancelled => Err(Failure::unavailable(
                "S99firc stop отменён остановкой модуля",
            )),
        }
    }

    /// Восстановление отдельной службы после прерванной остановки — только
    /// `S99firc restart`: `start` увидел бы ещё держащий сокет старый `fircd`
    /// как «already running» и вышел бы с нулём, оставив FIRC выключенным (B40).
    /// Запуск отдельной службы — только при отсутствии неперехваченного managed
    /// fircd: иначе S99firc поднял бы второй экземпляр поверх умирающего.
    pub(super) fn restart_standalone_for_rollback(
        &self,
        timeout: Duration,
    ) -> Result<StartOutcome, Failure> {
        if self.has_process() {
            return Err(Failure::new(
                502,
                "firc.launch_failed",
                "отдельная служба не запущена: принадлежащий fircd ещё не перехвачен",
            ));
        }
        self.note_budget("start_standalone", timeout);
        system::restart_standalone(&self.root, &self.run_dir, timeout, &self.cancel)
            .map_err(init_failure)
    }

    pub(super) fn restore_running(&self, was_running: bool, errors: &mut Vec<String>) {
        if !was_running || self.has_process() {
            return;
        }
        match self.right_held() {
            Ok(true) => match self.detect_package().and_then(|info| self.launch_spec(&info)) {
                Ok(launch) => {
                    if let Err(error) = self.start_process(launch, self.timings.ready_operation) {
                        errors.push(format!("восстановить fircd: {}", error.message));
                    }
                }
                Err(error) => errors.push(format!("восстановить fircd: {}", error.message)),
            },
            Ok(false) => errors.push(
                "fircd не восстановлен: право группы routing не у FIRC".to_owned(),
            ),
            Err(error) => errors.push(format!("fircd не восстановлен: {}", error.message)),
        }
    }

    #[cfg(test)]
    pub(super) fn crash_if(&self, point: &'static str) {
        let mut hooks = self.inner.hooks.lock().unwrap_or_else(PoisonError::into_inner);
        if hooks.crash_after == Some(point) {
            hooks.crash_after = None;
            drop(hooks);
            panic!("смоделированная гибель модуля в точке {point}");
        }
    }

    #[cfg(not(test))]
    pub(super) fn crash_if(&self, _point: &'static str) {}

    pub(super) fn note_budget(&self, kind: &'static str, timeout: Duration) {
        #[cfg(test)]
        self.inner
            .observed_budgets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((kind, timeout));
        #[cfg(not(test))]
        let _ = (kind, timeout);
    }

    #[cfg(test)]
    pub(crate) fn observed_budgets(&self) -> Vec<(&'static str, Duration)> {
        self.inner
            .observed_budgets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn clear_observed_budgets(&self) {
        self.inner
            .observed_budgets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

pub(super) fn right_conflict(state: &ExclusiveState) -> Option<Failure> {
    if holder_is_firc(state) {
        return None;
    }
    state.holder.as_ref().map(|holder| {
        Failure::new(409, "conflict", format!("включён модуль {holder}"))
            .with_details(json!({ "holder": holder.to_string() }))
    })
}

pub(super) fn holder_is_firc(state: &ExclusiveState) -> bool {
    state
        .holder
        .as_ref()
        .is_some_and(|holder| holder_is_firc_value(holder.as_str()))
}

pub(super) fn holder_is_firc_value(name: &str) -> bool {
    name == MODULE_NAME
}
