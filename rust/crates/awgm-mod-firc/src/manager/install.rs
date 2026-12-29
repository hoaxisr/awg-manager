//! Установка и обновление пакета FIRC из панели вместе с владением и процессом `fircd` (B31, B32).

use super::*;
use crate::oplock::{Action, OwnedOpGuard};
use crate::pkgops::{PackageOpError, PackageOps};

/// Каталог ipk: `/tmp` роутера — tmpfs. Не `AWGM_RUN_DIR`: его ядро стирает после выхода модуля, а
/// `opkg`, переживший модуль, свой ipk ещё читает (B31).
const PACKAGE_DIR: &str = "tmp/awgm-firc";
const OPKG: &str = "opt/bin/opkg";
/// Обновлять нечего: ответ, а не сбой операции.
pub const UP_TO_DATE: &str = "firc.up_to_date";

impl Manager {
    /// Пакетные операции под тем же корнем; останавливается модуль — кончаются и они. `fetch` —
    /// `Env::fetch`.
    pub fn package_ops(&self, fetch: Option<PathBuf>) -> PackageOps {
        PackageOps::new(&self.root, self.root.join(PACKAGE_DIR), self.root.join(OPKG), fetch, self.cancel.clone())
    }

    /// Поставить пакет FIRC и включить его под управлением AWGM. Право на группу — как у
    /// [`Manager::enable`]: занято другим движком — отказ до загрузки. `op` — занятый замок: он у
    /// вызывающего до запуска или восстановления `fircd`.
    pub fn install_package(&self, ops: &PackageOps, op: &OwnedOpGuard) -> Result<(), Failure> {
        self.run_operation("install", |touched| self.install_inner(ops, op, touched))
    }

    fn install_inner(&self, ops: &PackageOps, op: &OwnedOpGuard, touched: &mut bool) -> Result<(), Failure> {
        if let Some(failure) = right_conflict(&self.exclusive()?) {
            return Err(failure);
        }
        let prepared = ops.prepare_install(op)?;
        // Маркер — до первого побочного эффекта: гибель после него разбирает `settle_install`.
        self.set_pending_install(self.disabled_flag())?;
        *touched = true;
        self.crash_if("install:pending");
        // Без метки `postinst` запустил бы `fircd` отдельной службой.
        let installed = self.ensure_flag().map(|()| {
            self.crash_if("install:flag");
            prepared.install()
        });
        self.crash_if("install:opkg");
        let installed = match installed {
            // `opkg` ещё может работать: владельца и метку разбирает следующий запуск модуля.
            Ok(Err(e @ PackageOpError::Interrupted)) => return Err(e.into()),
            Ok(done) => done.map_err(Failure::from),
            Err(failure) => Err(failure),
        };
        let settled = self.settle_install();
        if let Err(failure) = installed {
            return Err(match settled {
                Ok(()) => failure,
                Err(e) => joined(failure, &e),
            });
        }
        settled?;
        self.enable_inner(touched)
            .map_err(|e| prefixed(e, "пакет FIRC установлен, но не включён"))
    }

    /// Разобрать установку, кончившуюся как угодно: пакет есть — им управляет AWGM, пакета нет —
    /// владелец и метка прежние. Звать, когда `opkg` уже не работает.
    pub(super) fn settle_install(&self) -> Result<(), Failure> {
        if !matches!(self.detect_package()?, PackageInfo::Absent) {
            self.ensure_flag()?;
            return self.commit_adopt_owner();
        }
        if !self.pending_disabled() {
            system::remove_disabled(&self.root)
                .map_err(|e| Failure::internal(format!("снять метку {}: {e}", self.disabled_path())))?;
        }
        self.clear_pending_marker()
    }

    /// Обновить пакет FIRC, которым управляет AWGM. `fircd` работает, пока новый пакет не скачан и
    /// не проверен; после отказа `opkg` запущен снова.
    pub fn upgrade_package(&self, ops: &PackageOps, op: &OwnedOpGuard) -> Result<(), Failure> {
        self.run_operation("upgrade", |touched| self.upgrade_inner(ops, op, touched))
    }

    fn upgrade_inner(&self, ops: &PackageOps, op: &OwnedOpGuard, touched: &mut bool) -> Result<(), Failure> {
        let info = self.detect_package()?;
        if info == PackageInfo::Absent {
            return Err(Failure::not_ready(&info));
        }
        if self.owner() != Owner::Awgm {
            return Err(Failure::owner_user("обновление"));
        }
        // Право другого движка обновлению не мешает: FIRC останется выключенным.
        let enabled = holder_is_firc(&self.exclusive()?);
        let prepared = ops.prepare_upgrade(op)?;
        *touched = true;
        self.ensure_flag()?;
        let was_running = self.stop_owned_inner(self.timings.stop_operation)?;
        self.crash_if("upgrade:stop");
        let installed = prepared.install();
        self.crash_if("upgrade:opkg");
        match installed {
            Ok(()) if enabled => self
                .package_launch()
                .and_then(|launch| self.start_process(launch, self.timings.ready_operation))
                .map_err(|e| prefixed(e, "пакет FIRC обновлён, но fircd не запущен")),
            Ok(()) => Ok(()),
            // `opkg` ещё может работать: `fircd` запустит следующий запуск модуля.
            Err(e @ PackageOpError::Interrupted) => Err(e.into()),
            Err(e) => {
                let mut errors = vec![e.to_string()];
                self.restore_running(was_running, &mut errors);
                Err(with_message(e.into(), errors.join("; ")))
            }
        }
    }

    /// Отказ, пока `opkg`, переживший прежний процесс модуля, ставит пакет: ни `fircd`, ни отдельную
    /// службу на полураспакованном не запускать (B31). Дождаться его на старте могло и не выйти.
    pub(crate) fn opkg_idle(&self) -> Result<(), Failure> {
        match self.package_ops(None).installing() {
            Ok(false) => Ok(()),
            Ok(true) => Err(Failure::new(409, "firc.busy", "opkg ещё ставит пакет FIRC, повторите, когда он закончит")),
            Err(error) => Err(Failure::internal(error)),
        }
    }

    /// Чем был занят прежний процесс модуля, оставивший идущий `opkg`: установка пишет маркер.
    pub fn interrupted_action(&self) -> Action {
        if self.pending() == Some(Pending::Install) { Action::Install } else { Action::Upgrade }
    }
}

impl From<PackageOpError> for Failure {
    fn from(error: PackageOpError) -> Self {
        let message = error.to_string();
        match error {
            PackageOpError::Interrupted => Failure::unavailable(message),
            PackageOpError::UpToDate(_) => Failure::new(409, UP_TO_DATE, message),
            PackageOpError::Refused(_) => Failure::new(409, "firc.package_failed", message),
            _ => Failure::new(502, "firc.package_failed", message),
        }
    }
}

fn joined(failure: Failure, next: &Failure) -> Failure {
    let message = format!("{}; {}", failure.message, next.message);
    with_message(failure, message)
}

fn prefixed(failure: Failure, what: &str) -> Failure {
    let message = format!("{what}: {}", failure.message);
    with_message(failure, message)
}
