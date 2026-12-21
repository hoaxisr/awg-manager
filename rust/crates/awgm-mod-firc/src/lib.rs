//! FIRC-модуль AWG Manager 3.0.
//!
//! Библиотечная часть: определение установленного opkg-пакета, версии, разбор
//! метаданных, проверка файла и владение дочерним процессом `fircd`. Сокет
//! ядра, API и исполнение пакетных операций появятся отдельно.

mod ipk;
mod opkg;
mod package;
mod process;

pub use ipk::{IpkError, version_from_ipk};
pub use opkg::{MetadataError, PackageRecord, VerifyError, newest_record, verify_file};
pub use package::{
    MINIMUM_VERSION, PackageInfo, PackageStateError, UnsupportedReason, compare_versions, detect,
    is_supported,
};
pub use process::{
    ExitInfo, FircdProcess, LaunchRefused, LaunchSpec, MINIMUM_EXTERNAL_LIFECYCLE_VERSION,
    ReadyError, ShutdownError, SpawnError, TerminateError, WaitError,
};
