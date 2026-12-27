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
mod tests;
