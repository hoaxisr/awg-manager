//! Удаление модуля ради другого движка (B36, ADR-0025): FIRC остаётся у AWGM выключенным.

use super::*;

impl Manager {
    /// Хук удаления с `AWGM_REPLACED_BY`: освободить место, не запуская отдельную службу —
    /// она заняла бы его раньше нового движка. Владелец и метка остаются, поэтому вернувшийся
    /// модуль снова управляет FIRC. Незавершённая смена владельца доводится до конца.
    pub(crate) fn uninstall_replaced(&self, deadline: Instant) -> Result<(), RecoveryFailure> {
        let deadline = Some(deadline);
        self.settle_interrupted_install()?;
        match self.pending() {
            Some(Pending::Adopt | Pending::AdoptStarted) => {
                return self.recover_adopt_impl(deadline, false);
            }
            Some(Pending::Return) => return self.recover_return_impl(deadline, false),
            // Установка пакета не удалась, FIRC не наш.
            None if self.owner() == Owner::User => return Ok(()),
            _ => {}
        }
        self.stand_aside(deadline).map_err(RecoveryFailure::incomplete)
    }

    fn stand_aside(&self, deadline: Option<Instant>) -> Result<(), Failure> {
        let right_held = holder_is_firc(&self.exclusive()?);
        self.ensure_flag()?;
        self.quiet(deadline, right_held, &mut false)?;
        if right_held { self.free_right() } else { Ok(()) }
    }
}
