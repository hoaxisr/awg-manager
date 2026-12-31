//! FIRC-модуль AWG Manager 3.0.
//!
//! Библиотечная часть: определение установленного opkg-пакета, версии, разбор
//! метаданных, пакетные операции, владение дочерним процессом `fircd`,
//! жизненный цикл владельца FIRC (B32/B36/B37) и прокси его API (`proxy`).
//! Сокет модуля и API — в бинаре (`main.rs`).

mod command;
mod data;
mod ipk;
mod manager;
mod opkg;
mod oplock;
mod package;
mod pkgops;
mod process;
pub mod proxy;
mod scope;
mod system;
#[cfg(test)]
mod test_ipk;
#[cfg(test)]
mod test_opkg;
#[cfg(test)]
mod test_script;
#[cfg(test)]
mod testutil;
mod uninstall;
mod watch;

pub use awgm_proto::spawn::SpawnError;
pub use data::{Data, FIRC_SCHEMA, Owner, Pending};
pub use ipk::{IpkError, version_from_ipk};
pub use manager::{Failure, Manager, Phase, RESOURCE_STATUS, Snapshot, UP_TO_DATE};
pub use opkg::{MetadataError, PackageRecord, newest_record};
pub use oplock::{Action, OpLock, OpStatus, OwnedOpGuard};
pub use package::{
    MINIMUM_VERSION, PackageInfo, PackageStateError, UnsupportedReason, binary_path,
    compare_versions, detect, is_supported,
};
pub use pkgops::{PackageOpError, PackageOps, Prepared};
pub use process::{
    ExitInfo, ExitWatcher, FircdProcess, LaunchRefused, LaunchSpec, ProcessControl, ReadyCancel,
    ReadyError, TerminateError, TrackedReadyError, WaitError,
};
pub use system::{
    InitError, MIN_START_STANDALONE_TIMEOUT, MIN_STOP_STANDALONE_TIMEOUT, ReleaseError,
    ReleaseOutcome, StartOutcome, StopOutcome, disabled_present, remove_disabled, restart_standalone,
    run_release, set_disabled, start_standalone, stop_standalone,
};
pub use scope::scope;
pub use uninstall::{uninstall, uninstall_at};
pub use watch::Watch;
