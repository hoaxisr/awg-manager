//! Системные примитивы жизненного цикла FIRC (B6, B14, B25, B32, B36, Q9).
//!
//! Все пути параметризованы корнем `root` для герметичных тестов.
//! - Пустая метка `/opt/etc/firc/disabled` создаётся через `create(true)` и
//!   `fsync` каталога; читается с семантикой `stat` из
//!   `firc/src/backend-c/src/util/disabled_flag.c`.
//! - `fircd --release` и `S99firc stop` идут в группе процесса модуля (без `setsid`)
//!   через общий [`crate::command::run_with`]; причины ошибок сохраняются с
//!   ограниченным и очищенным от URL хвостом stdout/stderr.
//! - `S99firc start` идёт в новой сессии `setsid()`, чтобы standalone `fircd`
//!   пережил групповой `SIGKILL` супервизора. Сессия никогда не получает
//!   сигналов ни по ненулевому коду, ни по сроку, ни по отмене; при истечении
//!   срока или отмене ожидание прекращается, а сам `S99firc` перехватывается
//!   фоновым потоком `firc-reap` без зомби.

mod disabled;
mod release;
mod standalone;
#[cfg(test)]
mod tests;

use std::time::Duration;

pub use disabled::{disabled_present, remove_disabled, set_disabled};
pub(crate) use release::run_release_bounded;
pub use release::{ReleaseError, ReleaseOutcome, run_release};
pub(crate) use standalone::stop_standalone_bounded;
pub use standalone::{
    InitError, MIN_START_STANDALONE_TIMEOUT, MIN_STOP_STANDALONE_TIMEOUT, StartOutcome, StopOutcome,
    restart_standalone, start_standalone, stop_standalone,
};

/// Пауза между `SIGTERM` и `SIGKILL` при таймауте или отмене `fircd --release` и `S99firc stop`.
const STOP_GRACE: Duration = Duration::from_secs(2);
