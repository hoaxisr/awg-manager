use std::borrow::Cow;
use std::error::Error;
use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, Cursor, Read};
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use tar::{Archive, Entry, EntryType};

/// Предел размера самого файла ipk; его же получает загрузчик (B31). Пакет 0.9.2 — 2,2 МиБ на всех
/// трёх архитектурах, а лежит файл в памяти роутера (tmpfs): у младших её 128 МиБ.
pub(crate) const MAX_IPK: u64 = 8 << 20;
/// Предел одного читаемого члена архива, как `io.LimitReader(tr, 1<<20)` в Go.
const MEMBER_LIMIT: u64 = 1 << 20;
/// Предел числа tar-заголовков, включая расширенные, до нужного члена.
const MAX_HEADERS: usize = 1024;
/// Предел суммарного распакованного потока внешнего `.ipk` tar.gz. Члены в нём уже сжаты, и
/// распакованный он почти не больше файла: файл в пределах [`MAX_IPK`] сюда укладывается.
const OUTER_DECOMPRESSED_LIMIT: u64 = 2 * MAX_IPK;
/// Предел суммарного распакованного потока вложенного `control.tar.gz`.
const INNER_DECOMPRESSED_LIMIT: u64 = 4 << 20;
/// Предел одного расширенного tar-заголовка (GNU longname/PAX).
const MAX_EXTENDED_HEADER: u64 = 8 << 10;
const DECOMPRESSED_LIMIT_MESSAGE: &str = "превышен предел распакованного объёма";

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
/// Оба tar.gz читаются потоково с общим пределом распакованных байт; `data.tar.gz`
/// не распаковывается. Нужные члены ограничены [`MEMBER_LIMIT`], число tar-заголовков —
/// [`MAX_HEADERS`], расширенные заголовки — [`MAX_EXTENDED_HEADER`]. Ошибки пути
/// и формата не содержат содержимого пакета.
pub fn version_from_ipk(path: &Path) -> Result<String, IpkError> {
    let file = File::open(path).map_err(|error| IpkError::io(path, error))?;
    let reader = BufReader::new(file);
    let control_tgz = tgz_member(reader, "control.tar.gz", OUTER_DECOMPRESSED_LIMIT, path)?;
    let control = tgz_member(
        Cursor::new(control_tgz),
        "control",
        INNER_DECOMPRESSED_LIMIT,
        path,
    )?;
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

fn archive_error(ipk_path: &Path, wanted: &str, error: &io::Error) -> IpkError {
    IpkError::archive(ipk_path, format!("{wanted}: {error}"))
}

fn limit_exceeded() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, DECOMPRESSED_LIMIT_MESSAGE)
}

/// Ограничивает суммарное число байт, прочитанных из распакованного tar-потока.
///
/// Ровно достигнутый предел допустим, если поток на нём заканчивается; лишний
/// байт — ошибка. Так `tar` не может бесконечно распаковывать данные до нужного
/// члена или чрезмерно расходовать ресурсы на сильно сжатом потоке.
struct BoundedReader<R> {
    inner: R,
    remaining: u64,
}

impl<R: Read> BoundedReader<R> {
    fn new(inner: R, limit: u64) -> Self {
        Self {
            inner,
            remaining: limit,
        }
    }
}

impl<R: Read> Read for BoundedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let max =
            usize::try_from(self.remaining).map_or(buf.len(), |remaining| remaining.min(buf.len()));
        if max == 0 {
            let mut probe = [0u8; 1];
            loop {
                match self.inner.read(&mut probe) {
                    Ok(0) => return Ok(0),
                    Ok(_) => return Err(limit_exceeded()),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error),
                }
            }
        }
        let read = self.inner.read(&mut buf[..max])?;
        self.remaining -= read as u64;
        Ok(read)
    }
}

fn tgz_member<R: Read>(
    reader: R,
    wanted: &str,
    decompressed_limit: u64,
    ipk_path: &Path,
) -> Result<Vec<u8>, IpkError> {
    let decoder = GzDecoder::new(reader);
    let bounded = BoundedReader::new(decoder, decompressed_limit);
    let mut archive = Archive::new(bounded);
    let entries = archive
        .entries()
        .map_err(|error| archive_error(ipk_path, wanted, &error))?;
    // Raw-режим не разбирает расширенные заголовки внутри tar: их размеры и
    // количество проверяются здесь до чтения, без неограниченных аллокаций.
    let entries = entries.raw(true);
    let mut headers = 0usize;
    let mut gnu_path: Option<Vec<u8>> = None;
    let mut pax_path: Option<Vec<u8>> = None;
    let mut pax_seen = false;
    let mut pending_extension = false;

    for entry in entries {
        headers += 1;
        if headers > MAX_HEADERS {
            return Err(IpkError::archive(
                ipk_path,
                format!("{wanted}: слишком много заголовков tar (предел {MAX_HEADERS})"),
            ));
        }
        let mut entry = entry.map_err(|error| archive_error(ipk_path, wanted, &error))?;
        let kind = entry.header().entry_type();

        if kind.is_gnu_longname() {
            if gnu_path.is_some() {
                return Err(IpkError::archive(
                    ipk_path,
                    format!("{wanted}: два GNU longname подряд"),
                ));
            }
            let data = read_extension(&mut entry, wanted, ipk_path)?;
            gnu_path = Some(trim_trailing_nuls(data));
            pending_extension = true;
            continue;
        }
        if kind.is_gnu_longlink() {
            check_extension_size(entry.size(), wanted, ipk_path)?;
            pending_extension = true;
            continue;
        }
        if kind.is_pax_local_extensions() {
            if pax_seen {
                return Err(IpkError::archive(
                    ipk_path,
                    format!("{wanted}: два PAX-заголовка подряд"),
                ));
            }
            pax_seen = true;
            let data = read_extension(&mut entry, wanted, ipk_path)?;
            pax_path = parse_pax_path(&data, wanted, ipk_path)?;
            pending_extension = true;
            continue;
        }
        if kind.is_pax_global_extensions() {
            return Err(IpkError::archive(
                ipk_path,
                format!("{wanted}: глобальный PAX-заголовок не поддерживается"),
            ));
        }
        if kind.is_gnu_sparse() {
            return Err(IpkError::archive(
                ipk_path,
                format!("{wanted}: разреженный tar-член не поддерживается"),
            ));
        }

        let matches = {
            let path: Cow<'_, [u8]> = if let Some(path) = gnu_path.as_deref() {
                Cow::Borrowed(path)
            } else if let Some(path) = pax_path.as_deref() {
                Cow::Borrowed(path)
            } else {
                entry.path_bytes()
            };
            member_matches(&path, wanted)
        };
        if matches {
            if !matches!(kind, EntryType::Regular | EntryType::Continuous) {
                return Err(IpkError::archive(
                    ipk_path,
                    format!("{wanted}: член архива не является обычным файлом"),
                ));
            }
            return read_member(&mut entry, wanted, ipk_path);
        }

        gnu_path = None;
        pax_path = None;
        pax_seen = false;
        pending_extension = false;
    }

    if pending_extension {
        return Err(IpkError::archive(
            ipk_path,
            format!("{wanted}: расширенный заголовок tar без записи"),
        ));
    }
    Err(IpkError::archive(ipk_path, format!("нет {wanted}")))
}

fn member_matches(path: &[u8], wanted: &str) -> bool {
    let path = path.strip_prefix(b"./").unwrap_or(path);
    path == wanted.as_bytes()
}

fn check_extension_size(size: u64, wanted: &str, ipk_path: &Path) -> Result<(), IpkError> {
    if size > MAX_EXTENDED_HEADER {
        return Err(IpkError::archive(
            ipk_path,
            format!("{wanted}: расширенный заголовок tar больше {MAX_EXTENDED_HEADER} байт"),
        ));
    }
    Ok(())
}

fn read_extension<R: Read>(
    entry: &mut Entry<'_, R>,
    wanted: &str,
    ipk_path: &Path,
) -> Result<Vec<u8>, IpkError> {
    let size = entry.size();
    check_extension_size(size, wanted, ipk_path)?;
    let expected = usize::try_from(size).map_err(|_| {
        IpkError::archive(
            ipk_path,
            format!("{wanted}: расширенный заголовок tar слишком велик"),
        )
    })?;
    let mut data = Vec::with_capacity(expected);
    entry
        .read_to_end(&mut data)
        .map_err(|error| archive_error(ipk_path, wanted, &error))?;
    if data.len() != expected {
        return Err(IpkError::archive(
            ipk_path,
            format!("{wanted}: расширенный заголовок tar обрезан"),
        ));
    }
    Ok(data)
}

fn trim_trailing_nuls(mut data: Vec<u8>) -> Vec<u8> {
    while data.last() == Some(&0) {
        data.pop();
    }
    data
}

fn parse_pax_path(data: &[u8], wanted: &str, ipk_path: &Path) -> Result<Option<Vec<u8>>, IpkError> {
    let mut rest = data;
    let mut path = None;
    while !rest.is_empty() {
        let malformed = || {
            IpkError::archive(
                ipk_path,
                format!("{wanted}: некорректный PAX-заголовок tar"),
            )
        };
        let Some(space) = rest.iter().position(|byte| *byte == b' ') else {
            return Err(malformed());
        };
        let length = std::str::from_utf8(&rest[..space])
            .ok()
            .and_then(|text| text.parse::<usize>().ok())
            .filter(|length| {
                *length > space + 2 && *length <= rest.len() && rest[*length - 1] == b'\n'
            })
            .ok_or_else(malformed)?;
        let record = &rest[space + 1..length - 1];
        let Some(equals) = record.iter().position(|byte| *byte == b'=') else {
            return Err(malformed());
        };
        let key = &record[..equals];
        let value = &record[equals + 1..];
        if key == b"size" {
            return Err(IpkError::archive(
                ipk_path,
                format!("{wanted}: PAX-переопределение размера не поддерживается"),
            ));
        }
        if key == b"path" && path.is_none() {
            path = Some(value.to_vec());
        }
        rest = &rest[length..];
    }
    Ok(path)
}

fn read_member<R: Read>(
    entry: &mut Entry<'_, R>,
    wanted: &str,
    ipk_path: &Path,
) -> Result<Vec<u8>, IpkError> {
    let declared = entry.size();
    let expected = declared.min(MEMBER_LIMIT);
    // Не резервируем мегабайт по одному лишь заголовку: обычный control — сотни байт.
    let reserve = usize::try_from(declared.min(MEMBER_LIMIT).min(8 * 1024)).unwrap_or(0);
    let mut body = Vec::with_capacity(reserve);
    let mut limited = entry.by_ref().take(MEMBER_LIMIT);
    limited
        .read_to_end(&mut body)
        .map_err(|error| archive_error(ipk_path, wanted, &error))?;
    if body.len() as u64 != expected {
        return Err(IpkError::archive(
            ipk_path,
            format!(
                "{wanted}: запись обрезана ({} из {expected} байт)",
                body.len()
            ),
        ));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::fs;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use std::time::{SystemTime, UNIX_EPOCH};
    use tar::{Builder, Header};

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

    fn header(size: u64, kind: EntryType) -> Header {
        let mut header = Header::new_gnu();
        header.set_size(size);
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_entry_type(kind);
        header.set_cksum();
        header
    }

    fn tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let encoder = GzEncoder::new(Vec::new(), Compression::default());
        let mut builder = Builder::new(encoder);
        for (name, body) in entries {
            let mut header = header(body.len() as u64, EntryType::Regular);
            builder
                .append_data(&mut header, name, *body)
                .expect("член tar добавляется");
        }
        let encoder = builder.into_inner().expect("tar закрывается");
        encoder.finish().expect("gzip закрывается")
    }

    fn tar_gz_with_builder(build: impl FnOnce(&mut Builder<GzEncoder<Vec<u8>>>)) -> Vec<u8> {
        let mut builder = Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
        build(&mut builder);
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

    // B34: реальная раскладка Entware: data.tar.gz идёт до control.tar.gz.
    #[test]
    fn b34_reads_version_when_data_precedes_control() {
        let data_tgz = tar_gz(&[("./opt/bin/firc", &[b'x'; 64 * 1024])]);
        let control_tgz = tar_gz(&[
            ("conffiles", b"/etc/firc/firc.conf\n"),
            ("control", b"Package: firc\nVersion: 0.9.2-1\n"),
            ("postinst", b"#!/bin/sh\n"),
        ]);
        let package = tar_gz(&[
            ("./debian-binary", b"2.0\n"),
            ("./data.tar.gz", &data_tgz),
            ("./control.tar.gz", &control_tgz),
        ]);
        let file = TempFile::with_bytes("entware.ipk", &package);
        assert_eq!(
            version_from_ipk(&file.path).expect("версия читается"),
            "0.9.2-1"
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

    // B34: control ровно на пределе 1 MiB читается целиком, включая Version в конце.
    #[test]
    fn b34_accepts_control_exactly_at_member_limit() {
        let tail = b"Version: 3.0-1\n";
        let mut control = vec![b'\n'; MEMBER_LIMIT as usize - tail.len()];
        control.extend_from_slice(tail);
        assert_eq!(control.len() as u64, MEMBER_LIMIT);
        let file = TempFile::with_bytes("exact-control.ipk", &ipk("control", &control));
        assert_eq!(
            version_from_ipk(&file.path).expect("предельный control читается"),
            "3.0-1"
        );
    }

    // B34: точный предел распаковки допустим, лишний байт — ошибка.
    #[test]
    fn b34_bounded_reader_enforces_exact_limit() {
        let mut exact = BoundedReader::new(Cursor::new(vec![b'x'; 16]), 16);
        let mut data = Vec::new();
        exact
            .read_to_end(&mut data)
            .expect("точный предел читается");
        assert_eq!(data.len(), 16);
        assert_eq!(0, exact.read(&mut [0u8; 1]).expect("поток закончился"));

        let mut over = BoundedReader::new(Cursor::new(vec![b'x'; 17]), 16);
        let mut data = Vec::new();
        let error = over.read_to_end(&mut data).expect_err("лишний байт");
        assert!(error.to_string().contains("предел"), "{error}");
        assert_eq!(data.len(), 16);
    }

    // B34: чрезмерное расширение внешнего архива до control.tar.gz ограничено пределом.
    #[test]
    fn b34_rejects_outer_oversized_expansion_before_control() {
        let control_tgz = tar_gz(&[("control", b"Version: 9.9.9\n")]);
        let package = tar_gz_with_builder(|builder| {
            let huge = OUTER_DECOMPRESSED_LIMIT + 1024;
            let mut data_header = header(huge, EntryType::Regular);
            builder
                .append_data(&mut data_header, "./data.tar.gz", io::repeat(0).take(huge))
                .expect("большой член tar пишется потоково");
            let mut control_header = header(control_tgz.len() as u64, EntryType::Regular);
            builder
                .append_data(
                    &mut control_header,
                    "./control.tar.gz",
                    control_tgz.as_slice(),
                )
                .expect("control.tar.gz добавляется");
        });
        let file = TempFile::with_bytes("outer-large.ipk", &package);
        let error = version_from_ipk(&file.path).expect_err("нужен отказ лимита");
        assert!(
            matches!(error, IpkError::InvalidArchive { ref message, .. }
                if message.contains("control.tar.gz") && message.contains("предел")),
            "{error}"
        );
    }

    // B34, B31: файл в пределах загрузки не упирается в предел распакованного, даже если
    // распаковывается в больший объём.
    #[test]
    fn b34_accepts_any_package_the_download_limit_allows() {
        let control_tgz = tar_gz(&[("control", b"Version: 9.9.9\n")]);
        // Несжимаемое почти на весь файл и мегабайт сжимаемого.
        let mut x = 1u64;
        let mut data: Vec<u8> = std::iter::repeat_with(|| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x.to_le_bytes()
        })
        .take(MAX_IPK as usize / 8 - 16 * 1024)
        .flatten()
        .collect();
        data.resize(data.len() + (1 << 20), 0);
        let package = tar_gz(&[("./data.tar.gz", &data), ("./control.tar.gz", &control_tgz)]);
        let len = package.len() as u64;
        assert!(len <= MAX_IPK && len > MAX_IPK - (256 << 10) && data.len() as u64 > MAX_IPK, "{len}");
        let file = TempFile::with_bytes("limit.ipk", &package);
        assert_eq!(version_from_ipk(&file.path).unwrap(), "9.9.9");
    }

    // B34: чрезмерное расширение вложенного control.tar.gz ограничено пределом.
    #[test]
    fn b34_rejects_inner_oversized_expansion_before_control() {
        let control_tgz = tar_gz_with_builder(|builder| {
            let huge = INNER_DECOMPRESSED_LIMIT + 1024;
            let mut data_header = header(huge, EntryType::Regular);
            builder
                .append_data(&mut data_header, "junk", io::repeat(0).take(huge))
                .expect("большой член control пишется потоково");
            let control_body = b"Version: 9.9.9\n";
            let mut control_header = header(control_body.len() as u64, EntryType::Regular);
            builder
                .append_data(&mut control_header, "control", &control_body[..])
                .expect("control добавляется");
        });
        let package = tar_gz(&[("./control.tar.gz", &control_tgz)]);
        let file = TempFile::with_bytes("inner-large.ipk", &package);
        let error = version_from_ipk(&file.path).expect_err("нужен отказ лимита");
        assert!(
            matches!(error, IpkError::InvalidArchive { ref message, .. }
                if message.contains("control") && message.contains("предел")),
            "{error}"
        );
    }

    // B34: предельное число tar-заголовков: ровно предел допустим, следующий — ошибка.
    #[test]
    fn b34_limits_tar_header_count() {
        let make_control_tgz = |fillers: usize| {
            tar_gz_with_builder(|builder| {
                for index in 0..fillers {
                    let mut filler = header(0, EntryType::Regular);
                    builder
                        .append_data(&mut filler, format!("f{index}"), &[][..])
                        .expect("пустой член tar добавляется");
                }
                let body = b"Version: 1.0-1\n";
                let mut control = header(body.len() as u64, EntryType::Regular);
                builder
                    .append_data(&mut control, "control", &body[..])
                    .expect("control добавляется");
            })
        };

        let at_limit = make_control_tgz(MAX_HEADERS - 1);
        let package = tar_gz(&[("./control.tar.gz", &at_limit)]);
        let file = TempFile::with_bytes("at-header-limit.ipk", &package);
        assert_eq!(
            version_from_ipk(&file.path).expect("предел заголовков достижим"),
            "1.0-1"
        );

        let over_limit = make_control_tgz(MAX_HEADERS);
        let package = tar_gz(&[("./control.tar.gz", &over_limit)]);
        let file = TempFile::with_bytes("over-header-limit.ipk", &package);
        let error = version_from_ipk(&file.path).expect_err("нужен отказ по заголовкам");
        assert!(
            matches!(error, IpkError::InvalidArchive { ref message, .. }
                if message.contains("заголовков tar") && message.contains("control")),
            "{error}"
        );
    }

    // B34: расширенные заголовки ограничены; PAX path поддерживается, size — нет.
    #[test]
    fn b34_limits_extended_headers_and_supports_pax_path() {
        let pax_control = tar_gz_with_builder(|builder| {
            builder
                .append_pax_extensions([("path", b"./control".as_slice())])
                .expect("PAX path пишется");
            let body = b"Version: 2.0-1\n";
            let mut member = header(body.len() as u64, EntryType::Regular);
            builder
                .append_data(&mut member, "placeholder", &body[..])
                .expect("член с PAX path добавляется");
        });
        let package = tar_gz(&[("./control.tar.gz", &pax_control)]);
        let file = TempFile::with_bytes("pax-path.ipk", &package);
        assert_eq!(
            version_from_ipk(&file.path).expect("PAX path применяется"),
            "2.0-1"
        );

        let long_path = format!("./{}", "x".repeat(MAX_EXTENDED_HEADER as usize));
        let long_name = tar_gz_with_builder(|builder| {
            let mut skipped = header(0, EntryType::Regular);
            builder
                .append_data(&mut skipped, &long_path, &[][..])
                .expect("GNU longname пишется");
            let body = b"Version: 2.1-1\n";
            let mut control = header(body.len() as u64, EntryType::Regular);
            builder
                .append_data(&mut control, "control", &body[..])
                .expect("control после длинного имени");
        });
        let package = tar_gz(&[("./control.tar.gz", &long_name)]);
        let file = TempFile::with_bytes("gnu-longname.ipk", &package);
        let error = version_from_ipk(&file.path).expect_err("длинный longname ограничен");
        assert!(
            matches!(error, IpkError::InvalidArchive { ref message, .. }
                if message.contains("расширенный заголовок tar") && message.contains("control")),
            "{error}"
        );

        let pax_size = tar_gz_with_builder(|builder| {
            builder
                .append_pax_extensions([("size", b"20".as_slice())])
                .expect("PAX size пишется");
            let body = b"Version: 2.2-1\n";
            let mut control = header(body.len() as u64, EntryType::Regular);
            builder
                .append_data(&mut control, "control", &body[..])
                .expect("член с PAX size добавляется");
        });
        let package = tar_gz(&[("./control.tar.gz", &pax_size)]);
        let file = TempFile::with_bytes("pax-size.ipk", &package);
        let error = version_from_ipk(&file.path).expect_err("PAX size отклоняется");
        assert!(
            matches!(error, IpkError::InvalidArchive { ref message, .. }
                if message.contains("PAX") && message.contains("control")),
            "{error}"
        );
    }

    // B34: обрезанный член tar и повреждённая контрольная сумма заголовка отклоняются.
    #[test]
    fn b34_rejects_truncated_member_and_bad_tar_header() {
        let mut truncated = header(100, EntryType::Regular);
        truncated.set_path("control").expect("короткое имя");
        truncated.set_cksum();
        let mut raw_tar = truncated.as_bytes().to_vec();
        raw_tar.extend_from_slice(&[b'x'; 10]);
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&raw_tar).expect("gzip пишется");
        let truncated_tgz = encoder.finish().expect("gzip закрывается");
        let package = tar_gz(&[("./control.tar.gz", &truncated_tgz)]);
        let file = TempFile::with_bytes("truncated.ipk", &package);
        let error = version_from_ipk(&file.path).expect_err("нужен отказ обрезки");
        assert!(
            matches!(error, IpkError::InvalidArchive { ref message, .. }
                if message.contains("control") && message.contains("обрезана")),
            "{error}"
        );

        let mut bad_header = header(15, EntryType::Regular);
        bad_header.set_path("control").expect("короткое имя");
        bad_header.set_cksum();
        let mut bytes = bad_header.as_bytes().to_vec();
        bytes[0] = b'X';
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&bytes).expect("gzip пишется");
        let bad_tgz = encoder.finish().expect("gzip закрывается");
        let package = tar_gz(&[("./control.tar.gz", &bad_tgz)]);
        let file = TempFile::with_bytes("bad-header.ipk", &package);
        let error = version_from_ipk(&file.path).expect_err("нужен отказ контрольной суммы");
        assert!(
            matches!(error, IpkError::InvalidArchive { ref message, .. }
                if message.contains("control")),
            "{error}"
        );
    }

    // B34: цель должна быть обычным файлом, а не каталогом/ссылкой с тем же именем.
    #[test]
    fn b34_rejects_non_regular_target_member() {
        let package = tar_gz_with_builder(|builder| {
            let mut directory = header(0, EntryType::Directory);
            builder
                .append_data(&mut directory, "control.tar.gz", &[][..])
                .expect("каталог с именем цели добавляется");
        });
        let file = TempFile::with_bytes("dir-target.ipk", &package);
        let error = version_from_ipk(&file.path).expect_err("каталог не член");
        assert!(
            matches!(error, IpkError::InvalidArchive { ref message, .. }
                if message.contains("control.tar.gz") && message.contains("обычным файлом")),
            "{error}"
        );
    }
}
