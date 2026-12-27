use std::cmp::Ordering;
use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Минимальная поддерживаемая версия пакета firc — одна на статус и запуск (B4, B35).
///
/// Модулю нужны изменения PR firc #89 (`disabled`), #90 (readiness-FD) и коммита
/// `55a6ad7a` (`fircd --release`). Все три вошли в стабильный релиз `0.10.0`;
/// сборочные `0.10.0~git…` отклоняются: их наличия они не доказывают.
pub const MINIMUM_VERSION: &str = "0.10.0";

const OPKG_INFO_DIR: &str = "opt/lib/opkg/info";
const PACKAGE_CONTROL: &str = "opt/lib/opkg/info/firc.control";
const SBIN_FIRCD: &str = "opt/sbin/fircd";
const BIN_FIRCD: &str = "opt/bin/fircd";

/// Состояние установленного пакета firc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageInfo {
    /// Нет ни пакета, ни бинаря fircd.
    Absent,
    /// Пакет установлен, версия не ниже минимальной.
    Ready { version: String },
    /// Пакет или бинарь есть, но работать с ними нельзя.
    Unsupported(UnsupportedReason),
}

/// Причина состояния [`PackageInfo::Unsupported`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsupportedReason {
    /// Версия пакета отсутствует или ниже минимальной.
    VersionBelowMinimum { version: String, minimum: String },
    /// Бинарь fircd есть, а пакета firc нет.
    BinaryWithoutPackage { path: PathBuf },
}

impl fmt::Display for UnsupportedReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::VersionBelowMinimum { version, minimum } if version.is_empty() => {
                write!(f, "у пакета firc нет версии, нужна не ниже {minimum}")
            }
            Self::VersionBelowMinimum { version, minimum } => {
                write!(f, "версия firc {version} ниже минимальной {minimum}")
            }
            Self::BinaryWithoutPackage { path } => {
                write!(f, "{} есть, а пакета firc нет", path.display())
            }
        }
    }
}

/// Ошибка чтения состояния установки.
#[derive(Debug)]
pub struct PackageStateError {
    path: PathBuf,
    source: io::Error,
}

impl PackageStateError {
    fn new(path: impl Into<PathBuf>, source: io::Error) -> Self {
        Self {
            path: path.into(),
            source,
        }
    }

    /// Путь, при чтении которого возникла ошибка.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Исходная ошибка ввода-вывода.
    pub fn io_error(&self) -> &io::Error {
        &self.source
    }
}

impl fmt::Display for PackageStateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "не удалось определить состояние пакета firc ({}): {}",
            self.path.display(),
            self.source
        )
    }
}

impl Error for PackageStateError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

/// Определяет состояние пакета firc под указанным корнем.
///
/// Все пути читаются относительно `root`; сам корень не изменяется и не
/// проверяется отдельно. `minimum_version` передаётся явно, чтобы вызывающий
/// код не зависел от изменяемого глобального состояния.
pub fn detect(root: &Path, minimum_version: &str) -> Result<PackageInfo, PackageStateError> {
    let info_dir = rooted(root, OPKG_INFO_DIR);
    let entries = match fs::read_dir(&info_dir) {
        Ok(entries) => Some(entries),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(source) => return Err(PackageStateError::new(info_dir, source)),
    };

    let mut has_control = false;
    if let Some(entries) = entries {
        for entry in entries {
            let entry = entry.map_err(|source| PackageStateError::new(&info_dir, source))?;
            if entry.file_name() == "firc.control" {
                has_control = true;
            }
        }
    }

    if has_control {
        let control_path = rooted(root, PACKAGE_CONTROL);
        let control = match fs::read_to_string(&control_path) {
            Ok(control) => control,
            // Файл могли удалить между чтением каталога и чтением control.
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            Err(source) => return Err(PackageStateError::new(control_path, source)),
        };
        let version = control_version(&control);
        if is_supported(&version, minimum_version) {
            return Ok(PackageInfo::Ready { version });
        }
        return Ok(PackageInfo::Unsupported(
            UnsupportedReason::VersionBelowMinimum {
                version,
                minimum: minimum_version.to_owned(),
            },
        ));
    }

    for relative in [SBIN_FIRCD, BIN_FIRCD] {
        let path = rooted(root, relative);
        // Lstat, как в Go: даже сломанная ссылка означает присутствие бинаря.
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                return Ok(PackageInfo::Unsupported(
                    UnsupportedReason::BinaryWithoutPackage { path },
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(source) => return Err(PackageStateError::new(path, source)),
        }
    }

    Ok(PackageInfo::Absent)
}

/// Проверяет, не ниже ли версия пакета минимальной.
///
/// Пустая версия не поддерживается.
pub fn is_supported(version: &str, minimum_version: &str) -> bool {
    !version.is_empty() && compare_versions(version, minimum_version) != Ordering::Less
}

/// Сравнивает версии по правилам opkg/dpkg.
///
/// Учитываются ревизия после последнего `-`, `~` младше конца строки, буквы
/// младше прочих нецифровых символов и числовые группы без переполнения.
pub fn compare_versions(left: &str, right: &str) -> Ordering {
    let (left_upstream, left_revision) = split_revision(left);
    let (right_upstream, right_revision) = split_revision(right);

    verrevcmp(left_upstream, right_upstream).then_with(|| verrevcmp(left_revision, right_revision))
}

/// Путь к бинарю `fircd` пакета под указанным корнем (`/opt/bin/fircd`).
pub fn binary_path(root: &Path) -> PathBuf {
    rooted(root, BIN_FIRCD)
}

/// Путь роутера под корнем `root`: начальный `/` не выводит за корень.
pub(crate) fn rooted(root: &Path, path: &str) -> PathBuf {
    root.join(path.strip_prefix('/').unwrap_or(path))
}

fn control_version(control: &str) -> String {
    for line in control.split('\n') {
        if let Some(version) = line.strip_prefix("Version:") {
            return version.trim().to_owned();
        }
    }
    String::new()
}

fn split_revision(version: &str) -> (&str, &str) {
    match version.rsplit_once('-') {
        Some((upstream, revision)) => (upstream, revision),
        None => (version, ""),
    }
}

fn is_digit(byte: u8) -> bool {
    byte.is_ascii_digit()
}

fn is_letter(byte: u8) -> bool {
    byte.is_ascii_alphabetic()
}

fn order(byte: u8) -> i32 {
    match byte {
        0 => 0,
        b if is_digit(b) => 0,
        b if is_letter(b) => i32::from(b),
        b'~' => -1,
        b => i32::from(b) + 256,
    }
}

fn at(bytes: &[u8], index: usize) -> u8 {
    bytes.get(index).copied().unwrap_or(0)
}

fn verrevcmp(left: &str, right: &str) -> Ordering {
    let left = left.as_bytes();
    let right = right.as_bytes();
    let mut i = 0;
    let mut j = 0;

    while i < left.len() || j < right.len() {
        while (i < left.len() && !is_digit(left[i])) || (j < right.len() && !is_digit(right[j])) {
            match order(at(left, i)).cmp(&order(at(right, j))) {
                Ordering::Equal => {}
                other => return other,
            }
            i += 1;
            j += 1;
        }

        while i < left.len() && left[i] == b'0' {
            i += 1;
        }
        while j < right.len() && right[j] == b'0' {
            j += 1;
        }

        let mut first_difference = 0i32;
        while i < left.len() && j < right.len() && is_digit(left[i]) && is_digit(right[j]) {
            if first_difference == 0 {
                first_difference = i32::from(left[i]) - i32::from(right[j]);
            }
            i += 1;
            j += 1;
        }

        if i < left.len() && is_digit(left[i]) {
            return Ordering::Greater;
        }
        if j < right.len() && is_digit(right[j]) {
            return Ordering::Less;
        }
        if first_difference != 0 {
            return first_difference.cmp(&0);
        }
    }

    Ordering::Equal
}

#[cfg(test)]
mod tests;
