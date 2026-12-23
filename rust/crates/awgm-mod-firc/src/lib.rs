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

pub use ipk::{IpkError, version_from_ipk};
pub use opkg::{MetadataError, PackageRecord, newest_record};
pub use oplock::{Action, OpGuard, OpLock, OpStatus};
pub use package::{
    MINIMUM_VERSION, PackageInfo, PackageStateError, UnsupportedReason, compare_versions, detect,
    is_supported,
};
pub use pkgops::{PackageOpError, PackageOps, Prepared};
pub use process::{
    ExitInfo, FircdProcess, LaunchRefused, LaunchSpec, ReadyError, ShutdownError, SpawnError,
    TerminateError, WaitError,
};
