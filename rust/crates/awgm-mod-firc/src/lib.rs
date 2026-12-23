//! FIRC-модуль AWG Manager 3.0.
//!
//! Библиотечная часть: определение установленного opkg-пакета, версии, разбор
//! метаданных, проверка файла, пакетные операции, владение дочерним процессом
//! `fircd` и прокси его API (`proxy`). Операции и прокси пока не подключены.
//! Сокет модуля и статус — в бинаре (`main.rs`).

mod ipk;
mod opkg;
mod package;
mod pkgops;
mod process;
pub mod proxy;

pub use ipk::{IpkError, version_from_ipk};
pub use opkg::{MetadataError, PackageRecord, VerifyError, newest_record, verify_file};
pub use package::{
    MINIMUM_VERSION, PackageInfo, PackageStateError, UnsupportedReason, compare_versions, detect,
    is_supported,
};
pub use pkgops::{
    Action, ArtifactError, OpStatus, PackageOpError, PackageOps, RunOutput, SystemRunner,
    verify_artifact,
};
pub use process::{
    ExitInfo, FircdProcess, LaunchRefused, LaunchSpec, ReadyError, ShutdownError, SpawnError,
    TerminateError, WaitError,
};
