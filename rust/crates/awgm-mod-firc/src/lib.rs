//! FIRC-модуль AWG Manager 3.0.
//!
//! Библиотечная часть: определение установленного opkg-пакета, версии, разбор
//! метаданных, пакетные операции, владение дочерним процессом
//! `fircd` и прокси его API (`proxy`). Операции и прокси пока не подключены.
//! Сокет модуля и статус — в бинаре (`main.rs`).

mod command;
mod ipk;
mod opkg;
mod oplock;
mod package;
mod pkgops;
mod process;
pub mod proxy;
mod system;
#[cfg(test)]
mod test_script;

pub use ipk::{IpkError, version_from_ipk};
pub use opkg::{MetadataError, PackageRecord, newest_record};
pub use oplock::{Action, OpGuard, OpLock, OpStatus, OwnedOpGuard};
pub use package::{
    MINIMUM_VERSION, PackageInfo, PackageStateError, UnsupportedReason, binary_path,
    compare_versions, detect, is_supported,
};
pub use pkgops::{PackageOpError, PackageOps, Prepared};
pub use process::{
    ExitInfo, ExitWatcher, FircdProcess, LaunchRefused, LaunchSpec, ProcessControl, ReadyCancel,
    ReadyError, SpawnError, TerminateError, TrackedReadyError, WaitError,
};
pub use system::{
    InitError, MIN_STOP_STANDALONE_TIMEOUT, ReleaseError, ReleaseOutcome, StartOutcome,
    StopOutcome, disabled_present, remove_disabled, run_release, set_disabled, start_standalone,
    stop_standalone,
};
