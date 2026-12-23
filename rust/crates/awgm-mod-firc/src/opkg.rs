use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::package::compare_versions;

/// Запись пакета из вывода `opkg info`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageRecord {
    pub package: String,
    pub version: String,
    pub filename: String,
    pub sha256: Option<String>,
    pub size: Option<u64>,
}

/// Ошибка разбора метаданных `opkg info`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetadataError {
    InvalidSize { value: String },
}

impl fmt::Display for MetadataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSize { value } => write!(f, "Size {value:?} не является числом"),
        }
    }
}

impl Error for MetadataError {}

/// Выбирает самую новую запись пакета с `Filename` из вывода `opkg info`.
///
/// Семантика выбора совпадает с Go: записи установленного пакета без
/// `Filename` не участвуют; версии сравниваются правилами opkg/dpkg; при
/// равенстве остаётся первая. `Size` отсутствует как `None`; отрицательное
/// значение, которое Go трактует как отсутствие размера, тоже даёт `None`.
pub fn newest_record(info: &str, package: &str) -> Result<Option<PackageRecord>, MetadataError> {
    let normalized = info.replace("\r\n", "\n");
    let mut best: Option<HashMap<String, String>> = None;

    for block in normalized.split("\n\n") {
        let mut fields = HashMap::new();
        for line in block.split('\n') {
            if let Some((key, value)) = line.split_once(':') {
                fields.insert(key.to_owned(), value.trim().to_owned());
            }
        }
        if fields.get("Package").map(String::as_str) != Some(package)
            || fields.get("Filename").is_none_or(String::is_empty)
        {
            continue;
        }
        let newer = match &best {
            None => true,
            Some(current) => {
                let version = fields.get("Version").map(String::as_str).unwrap_or("");
                let current_version = current.get("Version").map(String::as_str).unwrap_or("");
                compare_versions(version, current_version).is_gt()
            }
        };
        if newer {
            best = Some(fields);
        }
    }

    let Some(fields) = best else {
        return Ok(None);
    };
    let package = fields
        .get("Package")
        .cloned()
        .expect("Package проверен при выборе записи");
    let version = fields.get("Version").cloned().unwrap_or_default();
    let filename = fields
        .get("Filename")
        .cloned()
        .expect("Filename проверен при выборе записи");
    let sha256 = fields
        .get("SHA256sum")
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase());
    let size = match fields.get("Size").map(String::as_str) {
        None | Some("") => None,
        Some(value) => {
            let parsed = value
                .parse::<i64>()
                .map_err(|_| MetadataError::InvalidSize {
                    value: value.to_owned(),
                })?;
            u64::try_from(parsed).ok()
        }
    };

    Ok(Some(PackageRecord {
        package,
        version,
        filename,
        sha256,
        size,
    }))
}

/// Ошибка проверки локального файла пакета.
#[derive(Debug)]
pub enum VerifyError {
    Io { path: PathBuf, source: io::Error },
    InvalidSha256,
    SizeMismatch { actual: u64, expected: u64 },
    Sha256Mismatch { actual: String, expected: String },
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::InvalidSha256 => write!(f, "SHA256 в фиде не является 64 hex-символами"),
            Self::SizeMismatch { actual, expected } => {
                write!(f, "размер {actual}, в фиде {expected}")
            }
            Self::Sha256Mismatch { actual, expected } => {
                write!(f, "SHA256 {actual}, в фиде {expected}")
            }
        }
    }
}

impl Error for VerifyError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Потоково проверяет локальный файл по SHA-256 и необязательному размеру.
///
/// SHA-256 задаётся 64 hex-символами в любом регистре. Размер — только
/// `Some(bytes)` или `None`; отдельного значения `-1` нет. Файл читается
/// блоками, поэтому его размер не влияет на занимаемую память.
pub fn verify_file(
    path: &Path,
    expected_sha256: &str,
    expected_size: Option<u64>,
) -> Result<(), VerifyError> {
    let expected_sha256 = normalize_sha256(expected_sha256)?;
    let mut file = File::open(path).map_err(|source| VerifyError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut actual_size = 0u64;
    loop {
        let read = file.read(&mut buffer).map_err(|source| VerifyError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if read == 0 {
            break;
        }
        actual_size = actual_size
            .checked_add(read as u64)
            .expect("размер файла не переполняет u64");
        hasher.update(&buffer[..read]);
    }

    if let Some(expected) = expected_size
        && actual_size != expected
    {
        return Err(VerifyError::SizeMismatch {
            actual: actual_size,
            expected,
        });
    }

    let actual = hex_lower(&hasher.finalize());
    if actual != expected_sha256 {
        return Err(VerifyError::Sha256Mismatch {
            actual,
            expected: expected_sha256,
        });
    }
    Ok(())
}

/// SHA-256 задаётся ровно 64 hex-символами в любом регистре.
pub(crate) fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn normalize_sha256(value: &str) -> Result<String, VerifyError> {
    if !valid_sha256(value) {
        return Err(VerifyError::InvalidSha256);
    }
    Ok(value.to_ascii_lowercase())
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use std::time::{SystemTime, UNIX_EPOCH};

    const IPK_SHA256: &str = "e1a46534019edc5f6ba61481f95765aa5ef5a4b17a7629a11b4961326d253acd";

    struct TempFile {
        path: PathBuf,
    }

    impl TempFile {
        fn with_bytes(bytes: &[u8]) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let nonce = NEXT.fetch_add(1, AtomicOrdering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("время не должно идти назад")
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "awgm-mod-firc-verify-{}-{nanos}-{nonce}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("временный каталог создаётся");
            let path = dir.join("artifact.ipk");
            fs::write(&path, bytes).expect("временный файл записывается");
            Self { path }
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            if let Some(dir) = self.path.parent() {
                let _ = fs::remove_dir_all(dir);
            }
        }
    }

    // B34: TestOpkgAvailable — установленная запись без Filename не участвует.
    #[test]
    fn b34_newest_record_skips_installed_without_filename() {
        let info = "Package: firc\nVersion: 0.8.6\nStatus: install user installed\n\n\
                    Package: firc\nVersion: 0.8.7-1\n\
                    Filename: firc_0.8.7-1_mipsel-3.4.ipk\n\
                    SHA256sum: ABCDEF\nSize: 3\n\n\
                    Package: firc\nVersion: 0.8.5\n\
                    Filename: firc_0.8.5_mipsel-3.4.ipk\n";
        assert_eq!(
            newest_record(info, "firc").expect("метаданные читаются"),
            Some(PackageRecord {
                package: "firc".to_owned(),
                version: "0.8.7-1".to_owned(),
                filename: "firc_0.8.7-1_mipsel-3.4.ipk".to_owned(),
                sha256: Some("abcdef".to_owned()),
                size: Some(3),
            })
        );
    }

    // B34: CRLF, повторы полей и отсутствие подходящей записи.
    #[test]
    fn b34_newest_record_handles_crlf_duplicates_and_absence() {
        let info = "Package: firc\r\nVersion: 0.9.0\r\nVersion: 0.9.1-1\r\n\
                    Filename: firc_0.9.1-1_all.ipk\r\n\r\nPackage: other\r\nVersion: 9\r\n\
                    Filename: other.ipk\r\n";
        let record = newest_record(info, "firc")
            .expect("метаданные читаются")
            .expect("запись есть");
        assert_eq!(record.version, "0.9.1-1");
        assert_eq!(record.filename, "firc_0.9.1-1_all.ipk");
        assert_eq!(
            newest_record(info, "missing").expect("метаданные читаются"),
            None
        );
    }

    // B34: отсутствие Size — None; -1 из Go тоже None; нечисловой Size — ошибка.
    #[test]
    fn b34_newest_record_size_is_unambiguous() {
        let with =
            |size: &str| format!("Package: firc\nVersion: 1\nFilename: firc_1_all.ipk\n{size}");
        assert_eq!(
            newest_record(&with(""), "firc")
                .expect("ok")
                .expect("record")
                .size,
            None
        );
        assert_eq!(
            newest_record(&with("Size: -1\n"), "firc")
                .expect("ok")
                .expect("record")
                .size,
            None
        );
        assert_eq!(
            newest_record(&with("Size: 3\n"), "firc")
                .expect("ok")
                .expect("record")
                .size,
            Some(3)
        );
        assert!(matches!(
            newest_record(&with("Size: 3x\n"), "firc"),
            Err(MetadataError::InvalidSize { .. })
        ));
    }

    // B34: TestOpkgDownload_FallbackChecksSum — проверка локального файла.
    #[test]
    fn b34_verify_file_checks_size_and_sha256() {
        let file = TempFile::with_bytes(b"ipk");
        verify_file(&file.path, IPK_SHA256, Some(3)).expect("верный файл принимается");
        verify_file(&file.path, &IPK_SHA256.to_ascii_uppercase(), None)
            .expect("регистр SHA и отсутствие размера допустимы");

        let error = verify_file(&file.path, IPK_SHA256, Some(4)).expect_err("размер не совпал");
        assert!(matches!(
            error,
            VerifyError::SizeMismatch {
                actual: 3,
                expected: 4
            }
        ));

        let wrong = "0".repeat(64);
        let error = verify_file(&file.path, &wrong, Some(3)).expect_err("хеш не совпал");
        assert!(matches!(error, VerifyError::Sha256Mismatch { .. }));
    }

    // B34: некорректный формат SHA-256 отклоняется до чтения файла.
    #[test]
    fn b34_verify_file_rejects_malformed_sha256() {
        let path = Path::new("/definitely/missing/artifact.ipk");
        for malformed in ["", "abc", &"z".repeat(64), &"0".repeat(63)] {
            assert!(matches!(
                verify_file(path, malformed, None).expect_err("нужен отказ формата"),
                VerifyError::InvalidSha256
            ));
        }
    }

    // B34: файл читается потоково и учитываются все фактически прочитанные байты.
    #[test]
    fn b34_verify_file_counts_large_file_and_reports_io() {
        let bytes = vec![0x5a; 256 * 1024 + 17];
        let file = TempFile::with_bytes(&bytes);
        let digest = hex_lower(&Sha256::digest(&bytes));
        verify_file(&file.path, &digest, Some(bytes.len() as u64)).expect("большой файл проверен");
        assert!(matches!(
            verify_file(Path::new("/definitely/missing/artifact.ipk"), &digest, None)
                .expect_err("нужна ошибка I/O"),
            VerifyError::Io { .. }
        ));
    }
}
