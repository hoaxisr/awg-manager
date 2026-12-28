//! Процесс `fircd`: допуск к запуску, готовность, остановка и перехват.

mod control;
mod fircd;
mod launch;
mod ready;
#[cfg(test)]
mod tests;

pub(crate) use control::wait_unreaped;
pub use control::{ExitWatcher, ProcessControl, TerminateError, WaitError};
pub use fircd::FircdProcess;
pub use launch::{ExitInfo, LaunchRefused, LaunchSpec};
pub(crate) use ready::{PollEvent, poll_done_or_cancel};
pub use ready::{ReadyCancel, ReadyError, TrackedReadyError};
