//! Привязка к концу процесса модуля.

use super::*;

impl Modules {
    /// Держать `guard`, пока жив процесс `pid` модуля: роняет его владелец, подобрав процесс (`sup::run::reap`).
    /// Привязка одна: новая вытесняет прежнюю. Процесс уже не тот — `guard` возвращается.
    pub fn until_exit(&self, name: &ModuleName, pid: i32, guard: Box<dyn Send>) -> Result<(), Box<dyn Send>> {
        let Some(slot) = self.x.reg.slot(name.as_str()) else { return Err(guard) };
        let mut sh = lock(&slot.sh);
        if sh.pid != Some(pid) {
            return Err(guard);
        }
        let old = sh.bound.replace(guard);
        // `Drop` чужой: не под замком.
        drop(sh);
        drop(old);
        Ok(())
    }
}
