//! Запуск ядра и надзор за ним (package.md B10, B11, B15–B17, Q2). Три процесса одного бинаря:
//! `start` — его зовёт init-скрипт, живёт до ответа надзора; `supervise` — надзор в своём сеансе;
//! `serve` — ядро, его ребёнок. Кто работает, говорят замки `supervisor.lock` и `core.lock`
//! (`sys/flock`), pid-файлов нет.

pub mod crash;
pub mod notify;
pub mod rule;
pub mod start;
pub mod supervise;

use std::fs::File;
use std::path::Path;

use crate::sys::flock;

/// В `RUN_DIR`.
const CORE_LOCK: &str = "core.lock";
const SUPERVISOR_LOCK: &str = "supervisor.lock";

/// Замок ядра; держать до конца процесса.
pub fn hold_core(run: &Path) -> Result<File, String> {
    let path = run.join(CORE_LOCK);
    match flock::take(&path) {
        Ok(Some(f)) => Ok(f),
        Ok(None) => Err(format!("{}: замок занят, ядро уже работает", path.display())),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}
