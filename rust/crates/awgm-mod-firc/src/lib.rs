//! FIRC-модуль AWG Manager 3.0.
//!
//! Библиотечная часть: определение установленного opkg-пакета, версии, разбор
//! метаданных, проверка файла, владение дочерним процессом `fircd` и
//! независимый слой пакетных операций. Сокет ядра и API модуля — отдельно.

mod ipk;
mod opkg;
mod package;
mod pkgops;
mod process;

pub use ipk::{IpkError, version_from_ipk};
pub use opkg::{MetadataError, PackageRecord, VerifyError, newest_record, verify_file};
pub use package::{
    MINIMUM_VERSION, PackageInfo, PackageStateError, UnsupportedReason, compare_versions, detect,
    is_supported,
};
pub use pkgops::{
    Action, Artifact, ArtifactError, CommandRunner, OpStatus, PackageOpError, PackageOps,
    RunOutput, SystemRunner, verify_artifact,
};
pub use process::{
    ExitInfo, FircdProcess, LaunchRefused, LaunchSpec, MINIMUM_EXTERNAL_LIFECYCLE_VERSION,
    ReadyError, ShutdownError, SpawnError, TerminateError, WaitError,
};
