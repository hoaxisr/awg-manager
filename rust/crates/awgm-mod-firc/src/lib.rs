//! FIRC-модуль AWG Manager 3.0.
//!
//! Пока содержит только локальную библиотечную часть: определение
//! установленного opkg-пакета, версии, разбор метаданных и проверку файла.
//! Управление процессом, API и исполнение пакетных операций появятся отдельно.

mod ipk;
mod opkg;
mod package;

pub use ipk::{IpkError, version_from_ipk};
pub use opkg::{MetadataError, PackageRecord, VerifyError, newest_record, verify_file};
pub use package::{
    MINIMUM_VERSION, PackageInfo, PackageStateError, UnsupportedReason, compare_versions, detect,
    is_supported,
};
