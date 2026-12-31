use std::error::Error;
use std::fmt;

use awgm_proto::opkg::{Blocks, Fields, compare_versions};

/// Запись пакета из вывода `opkg info`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageRecord {
    pub package: String,
    pub version: String,
    pub filename: String,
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
    fn version(f: &Fields) -> &str {
        f.get("Version").unwrap_or_default()
    }
    let mut best: Option<Fields> = None;
    // Чтение из памяти не отказывает.
    for fields in Blocks::new(info.as_bytes()).map_while(Result::ok) {
        if fields.get("Package") != Some(package) || fields.get("Filename").is_none_or(str::is_empty) {
            continue;
        }
        if best.as_ref().is_none_or(|b| compare_versions(version(&fields), version(b)).is_gt()) {
            best = Some(fields);
        }
    }

    let Some(fields) = best else {
        return Ok(None);
    };
    let size = match fields.get("Size") {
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
        package: package.to_owned(),
        version: version(&fields).to_owned(),
        filename: fields.get("Filename").unwrap_or_default().to_owned(),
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
                    Size: 3\n\n\
                    Package: firc\nVersion: 0.8.5\n\
                    Filename: firc_0.8.5_mipsel-3.4.ipk\n";
        assert_eq!(
            newest_record(info, "firc").expect("метаданные читаются"),
            Some(PackageRecord {
                package: "firc".to_owned(),
                version: "0.8.7-1".to_owned(),
                filename: "firc_0.8.7-1_mipsel-3.4.ipk".to_owned(),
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
