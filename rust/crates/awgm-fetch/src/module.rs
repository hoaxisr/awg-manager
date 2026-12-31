//! `awgm-fetch module`: скачать архив модуля, сверить sha256 и размер, распаковать, сообщить ход строками.
//!
//! Причина отказа — одна строка в stderr: в ней имя узла, но не адрес (путь и строка запроса
//! ссылки могут нести ключ).

use std::collections::BTreeMap;
use std::fmt;
use std::io::Write;
use std::path::Path;

use awgm_proto::fetch::{FileRequest, Progress, Request, Source, exit};
use tokio::io::AsyncReadExt;

use crate::fetch::{Got, Sum};
use crate::file::{self, Job};
use crate::request::RunConfig;
use crate::unpack;

#[derive(Debug)]
pub(crate) enum Fail {
    Usage(String),
    Download(String),
    Cert(String),
    Hash(String),
    Archive(String),
    NoSpace(String),
    /// Код и причина, которые есть только у `phobos-package`.
    Phobos(u8, String),
    Other(String),
}

impl Fail {
    pub fn code(&self) -> u8 {
        match self {
            Fail::Usage(_) => exit::USAGE,
            Fail::Download(_) => exit::DOWNLOAD,
            Fail::Cert(_) => exit::TLS,
            Fail::Hash(_) => exit::HASH,
            Fail::Archive(_) => exit::ARCHIVE,
            Fail::NoSpace(_) => exit::NO_SPACE,
            Fail::Phobos(code, _) => *code,
            Fail::Other(_) => 1,
        }
    }
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Fail::Usage(m) | Fail::Download(m) | Fail::Cert(m) | Fail::Hash(m) | Fail::Archive(m) | Fail::NoSpace(m) | Fail::Phobos(_, m) | Fail::Other(m)) = self;
        f.write_str(m)
    }
}

/// Ошибка ввода-вывода: нет места на носителе отдельным кодом.
pub(crate) fn io_fail(what: &str, e: std::io::Error) -> Fail {
    if e.raw_os_error() == Some(libc::ENOSPC) { Fail::NoSpace(format!("{what}: закончилось место")) } else { Fail::Other(format!("{what}: {e}")) }
}

/// Запрос из stdin. Текст ошибки serde несёт значения полей (в них ссылка), поэтому
/// в причину идёт только место разбора.
pub(crate) fn parse_request(s: &[u8]) -> Result<Request, Fail> {
    serde_json::from_slice(s).map_err(|e| Fail::Usage(format!("запрос не разобран: строка {}, столбец {}", e.line(), e.column())))
}

/// Какие из строк хода (`download`, `unpack`) печатать: на каждые 5 % и последняя.
pub(crate) struct Pace {
    bucket: u64,
    last: Option<u64>,
}

impl Pace {
    pub fn new() -> Self {
        Pace { bucket: 0, last: None }
    }

    pub fn step(&mut self, done: u64, total: u64) -> Option<(u64, u64)> {
        if total == 0 {
            return None;
        }
        let b = (u128::from(done) * 20 / u128::from(total)).min(20) as u64;
        if b <= self.bucket {
            return None;
        }
        self.bucket = b;
        self.last = Some(done);
        Some((done, total))
    }

    fn finish(&self, bytes: u64) -> Option<(u64, u64)> {
        (self.last != Some(bytes)).then_some((bytes, bytes))
    }
}

pub(crate) fn emit_io(out: &mut dyn Write, p: &Progress) -> std::io::Result<()> {
    writeln!(out, "{p}").and_then(|()| out.flush())
}

pub(crate) fn emit(out: &mut dyn Write, p: &Progress) -> Result<(), Fail> {
    emit_io(out, p).map_err(|e| io_fail("stdout", e))
}

async fn read_file(path: &Path, max: u64) -> Result<Got, Fail> {
    let mut f = tokio::fs::File::open(path).await.map_err(|e| io_fail("чтение файла", e))?;
    let sum = sum_file(&mut f, max).await.map_err(|e| io_fail("чтение файла", e))?;
    if sum.bytes > max {
        return Err(Fail::Archive("файл больше предела размера архива".into()));
    }
    Ok(sum.got())
}

/// Сумма файла до конца; за пределом `max` дальше не читает.
pub(crate) async fn sum_file(f: &mut tokio::fs::File, max: u64) -> std::io::Result<Sum> {
    let (mut sum, mut buf) = (Sum::default(), vec![0u8; 64 << 10]);
    while sum.bytes <= max {
        let k = f.read(&mut buf).await?;
        if k == 0 {
            break;
        }
        sum.add(&buf[..k]);
    }
    Ok(sum)
}

/// Архив по ссылке — тем же путём, что `file`: с `sha256` обрыв оставляет недокачанное.
async fn download(req: &Request, url: &str, cfg: &RunConfig, out: &mut dyn Write) -> Result<Got, Fail> {
    let job = Job::new(FileRequest {
        // Фрагмент серверу не шлют; ссылку на сторонний архив с ним принимает ядро.
        url: url.split('#').next().unwrap_or_default().to_owned(),
        out: req.archive.clone(),
        max: req.max_archive,
        sha256: req.sha256.clone(),
        size: req.size,
        headers: BTreeMap::new(),
        interface: req.interface.clone(),
        dns: req.dns.clone(),
    });
    // Негодная ссылка — отказ загрузки, а не ошибка ядра.
    let mut job = job.map_err(|e| match e {
        Fail::Usage(m) => Fail::Download(m),
        e => e,
    })?;
    job.over = Fail::Archive;
    file::obtain(&job, cfg, out, std::future::pending()).await
}

pub(crate) async fn run(req: Request, cfg: &RunConfig, out: &mut dyn Write) -> Result<(), Fail> {
    if let Some(size) = req.size
        && size > req.max_archive
    {
        if matches!(req.source, Source::Url(_)) {
            let _ = tokio::fs::remove_file(&req.archive).await;
        }
        return Err(Fail::Archive(format!("заявленный размер {size} больше предела {}", req.max_archive)));
    }
    let (got, downloaded) = match &req.source {
        Source::Url(url) => match download(&req, url, cfg, out).await {
            Ok(got) => (got, true),
            Err(e) => {
                // Прежний целый архив, если он был, больше не нужен.
                let _ = tokio::fs::remove_file(&req.archive).await;
                return Err(e);
            }
        },
        Source::File(path) => {
            let got = read_file(path, req.max_archive).await?;
            verify(req.sha256.as_deref(), req.size, &got, &Pace::new(), out)?;
            (got, false)
        }
    };
    let r = (|| {
        let src = match &req.source {
            Source::File(p) => p,
            Source::Url(_) => &req.archive,
        };
        let mut up = Pace::new();
        // `total` строки `unpack` — предел распакованного, не размер: промежуточные строки
        // печатаем только при заданном `size`, иначе — одна итоговая.
        let progress = req.size.is_some();
        let unpacked = unpack::unpack(src, &req.dir, req.max_unpacked, &mut |done, total| {
            if !progress {
                return Ok(());
            }
            up.step(done, total).map_or(Ok(()), |(done, total)| emit_io(out, &Progress::Unpack { done, total }))
        })?;
        // `dir` создан этим запуском (иначе `unpack` отказал бы раньше): оборванный вывод его убирает.
        let tail = (|| {
            if let Some((done, total)) = up.finish(unpacked) {
                emit(out, &Progress::Unpack { done, total })?;
            }
            if downloaded {
                let _ = std::fs::remove_file(&req.archive);
            }
            emit(out, &Progress::Done { sha256: got.sha256.clone(), archive: got.bytes, unpacked })
        })();
        if tail.is_err() {
            let _ = std::fs::remove_dir_all(&req.dir);
        }
        tail
    })();
    if r.is_err() && downloaded {
        let _ = tokio::fs::remove_file(&req.archive).await;
    }
    r
}

pub(crate) fn verify(sha256: Option<&str>, size: Option<u64>, got: &Got, pace: &Pace, out: &mut dyn Write) -> Result<(), Fail> {
    if let Some((done, total)) = pace.finish(got.bytes) {
        emit(out, &Progress::Download { done, total })?;
    }
    emit(out, &Progress::Verify)?;
    if let Some(size) = size
        && size != got.bytes
    {
        return Err(Fail::Hash(format!("размер {} вместо {size}", got.bytes)));
    }
    if let Some(want) = sha256
        && want != got.sha256
    {
        return Err(Fail::Hash(format!("sha256 {} вместо {want}", got.sha256)));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
