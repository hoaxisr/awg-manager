//! FIRC-модуль AWG Manager 3.0.
//!
//! Пока содержит только определение установленного opkg-пакета и сравнение
//! версий. Управление процессом, API и пакетные операции появятся отдельно.

mod package;

pub use package::{
    MINIMUM_VERSION, PackageInfo, PackageStateError, UnsupportedReason, compare_versions, detect,
    is_supported,
};
