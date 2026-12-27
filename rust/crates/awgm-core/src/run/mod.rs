//! Запуск ядра и надзор за ним (package.md B10, B11, B15–B17, Q2). Три процесса одного бинаря:
//! `start` — его зовёт init-скрипт, живёт до ответа надзора; `supervise` — надзор в своём сеансе;
//! `serve` — ядро, его ребёнок. Кто работает, говорят замки `supervisor.lock` и `core.lock`
//! (`sys/flock`), pid-файлов нет. `stop` и `status` (B12, B13) читают те же замки.

pub mod crash;
pub mod leftovers;
pub mod notify;
pub mod rule;
pub mod start;
pub mod status;
pub mod stop;
pub mod supervise;
#[cfg(test)]
mod stub;

use std::fs::File;
use std::io::ErrorKind;
use std::path::Path;

use crate::sys::flock;

/// В `RUN_DIR`.
const CORE_LOCK: &str = "core.lock";
const SUPERVISOR_LOCK: &str = "supervisor.lock";
/// Занят, пока ядро стартует: его освобождения ждёт `status`.
const STARTING_LOCK: &str = "starting.lock";
/// Адреса, на которых ядро слушает (`listen.md` B6): пишет ядро, читает `status`.
pub const LISTEN_FILE: &str = "listen.json";

/// Замки ядра: первый держать до конца процесса, второй — до «ядро готово».
pub fn hold_core(run: &Path) -> Result<(File, File), String> {
    let starting = run.join(STARTING_LOCK);
    // Всегда новый файл: `status` мог ещё ждать на прежнем, а получив его замок, не дал бы взять свой.
    match std::fs::remove_file(&starting) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(format!("{}: {e}", starting.display())),
        _ => {}
    }
    // Раньше `core.lock`: у кого ядро занято, у того уже занят и старт.
    let starting = hold(&starting)?;
    Ok((hold(&run.join(CORE_LOCK))?, starting))
}

fn hold(path: &Path) -> Result<File, String> {
    match flock::take(path) {
        Ok(Some(f)) => Ok(f),
        Ok(None) => Err(format!("{}: замок занят, ядро уже работает", path.display())),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}
