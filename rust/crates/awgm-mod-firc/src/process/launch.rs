//! Проверенный запуск `fircd` и его итог.

use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

use crate::package::{MINIMUM_VERSION, PackageInfo, is_supported};

/// Проверенный запуск существующего `fircd`.
///
/// Поля закрыты: значение можно получить только через [`LaunchSpec::authorize`],
/// который проверяет установленный пакет и минимальную версию.
#[derive(Debug, Clone)]
pub struct LaunchSpec {
    pub(super) executable: PathBuf,
    pub(super) config: PathBuf,
}

/// Отказ допустить бинарь к production-запуску.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchRefused {
    NotReady(PackageInfo),
    VersionBelowMinimum { version: String, minimum: String },
}

impl fmt::Display for LaunchRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotReady(info) => write!(f, "пакет firc не готов к запуску: {info:?}"),
            Self::VersionBelowMinimum { version, minimum } => write!(
                f,
                "версия firc {version} ниже минимальной {minimum}"
            ),
        }
    }
}

impl Error for LaunchRefused {}

impl LaunchSpec {
    /// Разрешает запуск executable с конфигурацией для установленного пакета.
    ///
    /// Проверяется версия из метаданных установленного пакета; сам бинарь не
    /// опрашивается, путь к нему вызывающий берёт из доверенной установки.
    /// Группа процессов не меняется: дочерний процесс наследует группу модуля.
    pub fn authorize(
        executable: impl Into<PathBuf>,
        config: impl Into<PathBuf>,
        package: &PackageInfo,
    ) -> Result<Self, LaunchRefused> {
        let PackageInfo::Ready { version } = package else {
            return Err(LaunchRefused::NotReady(package.clone()));
        };
        if !is_supported(version, MINIMUM_VERSION) {
            return Err(LaunchRefused::VersionBelowMinimum {
                version: version.clone(),
                minimum: MINIMUM_VERSION.to_owned(),
            });
        }
        Ok(Self {
            executable: executable.into(),
            config: config.into(),
        })
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn config(&self) -> &Path {
        &self.config
    }
}

/// Итог завершения дочернего процесса без владения `Child`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitInfo {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

impl ExitInfo {
    pub(crate) fn from_status(status: ExitStatus) -> Self {
        use std::os::unix::process::ExitStatusExt;
        Self {
            code: status.code(),
            signal: status.signal(),
        }
    }
}

impl fmt::Display for ExitInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.code, self.signal) {
            (Some(code), _) => write!(f, "код {code}"),
            (None, Some(signal)) => write!(f, "сигнал {signal}"),
            (None, None) => write!(f, "статус неизвестен"),
        }
    }
}
