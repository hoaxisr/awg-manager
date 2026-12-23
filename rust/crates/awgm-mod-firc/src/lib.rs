//! FIRC-модуль AWG Manager 3.0.
//!
//! Библиотечная часть: определение установленного opkg-пакета, версии, разбор
//! метаданных, проверка файла, владение дочерним процессом `fircd` и прокси его
//! API (`proxy`, пока не подключён). Сокет модуля и статус — в бинаре
//! (`main.rs`); исполнение пакетных операций появится отдельно.

mod ipk;
mod opkg;
mod package;
mod process;
pub mod proxy;

pub use ipk::{IpkError, version_from_ipk};
pub use opkg::{MetadataError, PackageRecord, VerifyError, newest_record, verify_file};
pub use package::{
    MINIMUM_VERSION, PackageInfo, PackageStateError, UnsupportedReason, compare_versions, detect,
    is_supported,
};
pub use process::{
    ExitInfo, FircdProcess, LaunchRefused, LaunchSpec, ReadyError, ShutdownError, SpawnError,
    TerminateError, WaitError,
};
