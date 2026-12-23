use std::collections::HashMap;
use std::error::Error;
use std::fmt;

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
