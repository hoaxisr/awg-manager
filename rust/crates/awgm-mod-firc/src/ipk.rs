use std::error::Error;
use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, Cursor, Read};
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use tar::Archive;

/// Предел одного распакованного члена архива, как `io.LimitReader(tr, 1<<20)` в Go.
const MEMBER_LIMIT: u64 = 1 << 20;
/// Защита от архива с огромным числом заголовков до нужного члена.
const MAX_ENTRIES: usize = 1024;

/// Ошибка локального разбора `.ipk`.
#[derive(Debug)]
pub enum IpkError {
    Io { path: PathBuf, source: io::Error },
    InvalidArchive { path: PathBuf, message: String },
    MissingVersion { path: PathBuf },
}

impl IpkError {
    fn io(path: &Path, source: io::Error) -> Self {
        Self::Io {
            path: path.to_path_buf(),
            source,
        }
    }

    fn archive(path: &Path, message: impl Into<String>) -> Self {
        Self::InvalidArchive {
            path: path.to_path_buf(),
            message: message.into(),
        }
    }
}

impl fmt::Display for IpkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::InvalidArchive { path, message } => {
                write!(f, "{}: {message}", path.display())
            }
            Self::MissingVersion { path } => {
                write!(f, "{}: в control нет Version", path.display())
            }
        }
    }
}

impl Error for IpkError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Читает `Version` из `control.tar.gz/control` локального `.ipk`.
///
/// Архив читается потоково: `data.tar.gz` не распаковывается, а каждый
/// нужный член ограничен [`MEMBER_LIMIT`]. Ошибки пути и формата не содержат
/// содержимого пакета.
pub fn version_from_ipk(path: &Path) -> Result<String, IpkError> {
    let file = File::open(path).map_err(|error| IpkError::io(path, error))?;
    let reader = BufReader::new(file);
    let control_tgz = tgz_member(reader, "control.tar.gz", path)?;
    let control = tgz_member(Cursor::new(control_tgz), "control", path)?;
    ipk_control_version(&control, path)
}

fn ipk_control_version(control: &[u8], path: &Path) -> Result<String, IpkError> {
    for line in control.split(|byte| *byte == b'\n') {
        let Some(value) = line.strip_prefix(b"Version:") else {
            continue;
        };
        let value = value.trim_ascii();
        if value.is_empty() {
            continue;
        }
        return String::from_utf8(value.to_vec())
            .map_err(|_| IpkError::archive(path, "Version в control не является UTF-8"));
    }
    Err(IpkError::MissingVersion {
        path: path.to_path_buf(),
    })
}

fn tgz_member<R: Read>(reader: R, wanted: &str, ipk_path: &Path) -> Result<Vec<u8>, IpkError> {
    let decoder = GzDecoder::new(reader);
    let mut archive = Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|error| IpkError::archive(ipk_path, format!("нет {wanted}: {error}")))?;

    for (index, entry) in entries.enumerate() {
        if index >= MAX_ENTRIES {
            return Err(IpkError::archive(
                ipk_path,
                format!("слишком много записей архива до {wanted}"),
            ));
        }
        let mut entry =
            entry.map_err(|error| IpkError::archive(ipk_path, format!("нет {wanted}: {error}")))?;
        let name = entry
            .path()
            .map_err(|error| IpkError::archive(ipk_path, format!("нет {wanted}: {error}")))?;
        let name = name.to_string_lossy();
        let name = name.strip_prefix("./").unwrap_or(&name);
        if name != wanted {
            continue;
        }
        let reserve = usize::try_from(entry.size().min(MEMBER_LIMIT)).unwrap_or(0);
        let mut body = Vec::with_capacity(reserve);
        entry
            .by_ref()
            .take(MEMBER_LIMIT)
            .read_to_end(&mut body)
            .map_err(|error| IpkError::archive(ipk_path, format!("{wanted}: {error}")))?;
        return Ok(body);
    }

    Err(IpkError::archive(ipk_path, format!("нет {wanted}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use std::time::{SystemTime, UNIX_EPOCH};
    use tar::Header;

    struct TempFile {
        path: PathBuf,
    }

    impl TempFile {
        fn with_bytes(name: &str, bytes: &[u8]) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let nonce = NEXT.fetch_add(1, AtomicOrdering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("время не должно идти назад")
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "awgm-mod-firc-ipk-{}-{nanos}-{nonce}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("временный каталог создаётся");
            let path = dir.join(name);
            fs::write(&path, bytes).expect("временный ipk записывается");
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

    fn tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let encoder = GzEncoder::new(Vec::new(), Compression::default());
        let mut builder = tar::Builder::new(encoder);
        for (name, body) in entries {
            let mut header = Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o644);
            header.set_mtime(0);
            header.set_cksum();
            builder
                .append_data(&mut header, name, *body)
                .expect("член tar добавляется");
        }
        let encoder = builder.into_inner().expect("tar закрывается");
        encoder.finish().expect("gzip закрывается")
    }

    fn ipk(control_name: &str, control: &[u8]) -> Vec<u8> {
        let control_tgz = tar_gz(&[(control_name, control)]);
        tar_gz(&[
            ("debian-binary", b"2.0\n"),
            ("control.tar.gz", &control_tgz),
        ])
    }

    // B34: TestOpkgDownload_Primary — версия читается из control.
    #[test]
    fn b34_reads_version_from_control() {
        let file = TempFile::with_bytes(
            "firc.ipk",
            &ipk("control", b"Package: firc\nVersion: 0.9.0-1\n"),
        );
        assert_eq!(
            version_from_ipk(&file.path).expect("версия читается"),
            "0.9.0-1"
        );
    }

    // B34: имя control может иметь префикс ./; CRLF и пробелы вокруг версии.
    #[test]
    fn b34_accepts_dot_slash_name_and_crlf() {
        let file = TempFile::with_bytes(
            "firc.ipk",
            &ipk("./control", b"Package: firc\r\nVersion:  0.9.1-2  \r\n"),
        );
        assert_eq!(
            version_from_ipk(&file.path).expect("версия читается"),
            "0.9.1-2"
        );
    }

    // B34: TestOpkgDownload_PrimaryNoVersion — без Version ошибка, файл не меняется.
    #[test]
    fn b34_rejects_control_without_version() {
        let file = TempFile::with_bytes("firc.ipk", &ipk("control", b"Package: firc\n"));
        let before = fs::read(&file.path).expect("ipk читается");
        let error = version_from_ipk(&file.path).expect_err("нужна ошибка");
        assert!(matches!(error, IpkError::MissingVersion { .. }), "{error}");
        assert_eq!(fs::read(&file.path).expect("ipk читается"), before);
    }

    // B34: пустая Version не принимается; ищется следующая непустая строка.
    #[test]
    fn b34_skips_empty_version_and_uses_next() {
        let file = TempFile::with_bytes(
            "firc.ipk",
            &ipk("control", b"Version:\nVersion:   \nVersion: 1.0-1\n"),
        );
        assert_eq!(
            version_from_ipk(&file.path).expect("версия читается"),
            "1.0-1"
        );
    }

    // B34: повреждённый IPK и отсутствие нужных членов — InvalidArchive.
    #[test]
    fn b34_reports_missing_members_and_broken_archives() {
        let missing_control_tgz =
            TempFile::with_bytes("no-member.ipk", &tar_gz(&[("debian-binary", b"2.0\n")]));
        let error = version_from_ipk(&missing_control_tgz.path).expect_err("нужна ошибка");
        assert!(
            matches!(error, IpkError::InvalidArchive { ref message, .. } if message.contains("control.tar.gz")),
            "{error}"
        );

        let no_control = tar_gz(&[]);
        let missing_control = TempFile::with_bytes(
            "no-control.ipk",
            &tar_gz(&[("control.tar.gz", &no_control)]),
        );
        let error = version_from_ipk(&missing_control.path).expect_err("нужна ошибка");
        assert!(
            matches!(error, IpkError::InvalidArchive { ref message, .. } if message.contains("control")),
            "{error}"
        );

        let broken = TempFile::with_bytes("broken.ipk", b"not a gzip archive");
        assert!(matches!(
            version_from_ipk(&broken.path).expect_err("нужна ошибка"),
            IpkError::InvalidArchive { .. }
        ));
    }

    // B34: ошибка открытия файла отделена от ошибки формата.
    #[test]
    fn b34_reports_io_error_for_missing_file() {
        let path =
            std::env::temp_dir().join(format!("awgm-mod-firc-missing-{}.ipk", std::process::id()));
        assert!(matches!(
            version_from_ipk(&path).expect_err("нужна ошибка"),
            IpkError::Io { .. }
        ));
    }

    // B34: control больше 1 MiB читается только в пределах лимита; Version в начале доступна.
    #[test]
    fn b34_caps_control_reading_at_one_mebibyte() {
        let mut control = b"Version: 0.9.2-1\n".to_vec();
        control.resize(MEMBER_LIMIT as usize + 64 * 1024, b'x');
        let file = TempFile::with_bytes("big-control.ipk", &ipk("control", &control));
        assert_eq!(
            version_from_ipk(&file.path).expect("версия читается"),
            "0.9.2-1"
        );
    }

    // B34: Version после первого мегабайта не читается — предел сохраняется.
    #[test]
    fn b34_does_not_scan_control_past_limit() {
        let mut control = vec![b'x'; MEMBER_LIMIT as usize + 1];
        control.extend_from_slice(b"\nVersion: 0.9.2-1\n");
        let file = TempFile::with_bytes("late-version.ipk", &ipk("control", &control));
        assert!(matches!(
            version_from_ipk(&file.path).expect_err("нужна ошибка"),
            IpkError::MissingVersion { .. }
        ));
    }
}
