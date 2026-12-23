//! `awgm-fetch module`: скачать архив модуля, сверить sha256 и размер, распаковать, сообщить ход строками.
//!
//! Причина отказа — одна строка в stderr: в ней имя узла, но не адрес (путь и строка запроса
//! ссылки могут нести ключ).

use std::fmt;
use std::io::Write;
use std::path::Path;

use awgm_proto::fetch::{Progress, Request, Source, exit};
use tokio::io::AsyncReadExt;

use crate::fetch::{self, FetchError, Got, Opts, Sum};
use crate::unpack;

#[derive(Debug)]
pub(crate) enum Fail {
    Usage(String),
    Download(String),
    Cert(String),
    Hash(String),
    Archive(String),
    NoSpace(String),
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
            Fail::Other(_) => 1,
        }
    }
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Fail::Usage(m) | Fail::Download(m) | Fail::Cert(m) | Fail::Hash(m) | Fail::Archive(m) | Fail::NoSpace(m) | Fail::Other(m)) = self;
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

fn host_of(url: &str) -> String {
    url.parse::<hyper::Uri>().ok().and_then(|u| u.host().map(str::to_owned)).unwrap_or_else(|| "?".into())
}

/// `host` — узел, давший отказ (после перенаправлений); пуст, если до соединения не дошло.
fn download_fail(url: &str, host: &str, e: FetchError, size_limited: bool) -> Fail {
    let host = if host.is_empty() { host_of(url) } else { host.to_owned() };
    match e {
        FetchError::Fs(e) => io_fail("файл архива", e),
        FetchError::Sink(e) => io_fail("stdout", e),
        FetchError::TooLarge if size_limited => Fail::Hash(format!("{host}: тело больше заявленного размера")),
        FetchError::TooLarge => Fail::Archive(format!("{host}: тело больше предела размера архива")),
        FetchError::Cert(_) => Fail::Cert(format!("{host}: {e}")),
        e => Fail::Download(format!("{host}: {e}")),
    }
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

pub(crate) async fn run(req: Request, opts: &Opts, out: &mut dyn Write) -> Result<(), Fail> {
    if let Some(size) = req.size
        && size > req.max_archive
    {
        if matches!(req.source, Source::Url(_)) {
            let _ = tokio::fs::remove_file(&req.archive).await;
        }
        return Err(Fail::Archive(format!("заявленный размер {size} больше предела {}", req.max_archive)));
    }
    let max = req.size.unwrap_or(req.max_archive);
    let mut pace = Pace::new();
    let (got, downloaded) = match &req.source {
        Source::Url(url) => {
            let mut host = String::new();
            let r = fetch::download_from(
                url,
                &req.archive,
                opts,
                max,
                &mut |done, total| {
                    // Без Content-Length долю считаем от заявленного размера.
                    let total = if total == 0 { req.size.unwrap_or(0) } else { total };
                    pace.step(done, total).map_or(Ok(()), |(done, total)| emit_io(out, &Progress::Download { done, total }))
                },
                &mut host,
            )
            .await;
            match r {
                Ok(got) => (got, true),
                Err(e) => {
                    let _ = tokio::fs::remove_file(&req.archive).await;
                    return Err(download_fail(url, &host, e, req.size.is_some()));
                }
            }
        }
        Source::File(path) => (read_file(path, req.max_archive).await?, false),
    };
    let r = verify(req.sha256.as_deref(), req.size, &got, &pace, out).and_then(|()| {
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
    });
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
mod tests {
    use super::*;
    use crate::fetch::part_path;
    use crate::fetch::tests::{Act, Tmp, Validity, ok, pki, serve_once};
    use crate::unpack::tests::{archive, file, rnd};
    use awgm_proto::fetch::{Progress, Source};
    use sha2::{Digest, Sha256};
    use std::cell::Cell;
    use std::path::PathBuf;
    use std::rc::Rc;

    const HELLO_SHA: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

    /// Архив с одним файлом, из `n` несжимаемых байт.
    fn pack(tag: &str, n: usize) -> Vec<u8> {
        archive(tag, &[file("manifest.json", &rnd(n, 5))])
    }

    fn with_dir(mut r: Request, d: &Tmp) -> Request {
        r.dir = d.0.clone();
        r
    }

    fn hex(b: &[u8]) -> String {
        Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
    }

    fn body(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 % 251) as u8).collect()
    }

    fn req(source: Source, archive: &Tmp, sha: Option<String>, size: Option<u64>) -> Request {
        Request {
            source,
            archive: archive.0.clone(),
            dir: PathBuf::from("/nonexistent/dir"),
            sha256: sha,
            size,
            max_archive: 1 << 20 << 2,
            max_unpacked: 1 << 30,
        }
    }

    fn url(port: u16) -> Source {
        Source::Url(format!("https://localhost:{port}/p/a.tar.zst?key=SECRET"))
    }

    fn lines(out: &[u8]) -> Vec<Progress> {
        String::from_utf8(out.to_vec()).unwrap().lines().map(|l| l.parse().unwrap()).collect()
    }

    #[tokio::test]
    async fn module_end_to_end_unpacks_and_removes_archive() {
        let b = pack("e2e", 300);
        let len = b.len() as u64;
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, ok(&b)).await;
        let a = Tmp::new("m-ok");
        let d = Tmp::new("m-ok-dir");
        let mut out = Vec::new();
        let r = with_dir(req(url(port), &a, Some(hex(&b)), Some(len)), &d);
        run(r, &Opts::new(p.roots), &mut out).await.unwrap();
        assert!(!a.0.exists() && !part_path(&a.0).exists(), "архив остался");
        assert_eq!(std::fs::read(d.0.join("manifest.json")).unwrap(), rnd(300, 5));
        let l = lines(&out);
        let n = l.len();
        assert_eq!(l[n - 4], Progress::Download { done: len, total: len });
        assert_eq!(l[n - 3], Progress::Verify);
        assert_eq!(l[n - 2], Progress::Unpack { done: 300, total: 300 });
        assert_eq!(l[n - 1], Progress::Done { sha256: hex(&b), archive: len, unpacked: 300 });
    }

    #[tokio::test]
    async fn module_unpack_failure_removes_archive_and_dir() {
        // Хэш верен, но это не архив: отказ распаковки, как и сверки, убирает скачанное.
        let b = body(300);
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, ok(&b)).await;
        let a = Tmp::new("m-badtar");
        let d = Tmp::new("m-badtar-dir");
        let e = run(with_dir(req(url(port), &a, Some(hex(&b)), None), &d), &Opts::new(p.roots), &mut Vec::new()).await.unwrap_err();
        assert_eq!(e.code(), 12, "{e:?}");
        assert!(!a.0.exists() && !d.0.exists());
    }

    #[tokio::test]
    async fn module_hash_mismatch_code_11() {
        let b = body(300);
        let good = hex(&b);
        let mut bad = good.clone();
        bad.replace_range(0..1, if good.starts_with('0') { "1" } else { "0" });
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, ok(&b)).await;
        let a = Tmp::new("m-hash");
        let mut out = Vec::new();
        let e = run(req(url(port), &a, Some(bad.clone()), None), &Opts::new(p.roots), &mut out).await.unwrap_err();
        assert!(matches!(e, Fail::Hash(_)), "{e:?}");
        assert_eq!(e.code(), 11);
        let t = e.to_string();
        assert!(t.contains(&good) && t.contains(&bad), "{t}");
        assert!(!a.0.exists() && !part_path(&a.0).exists());
    }

    #[tokio::test]
    async fn module_size_mismatch_code_11() {
        // (тело, заявленный размер): меньше, больше, и лишний байт сверх заявленного.
        for (n, size) in [(300usize, 299u64), (300, 301), (301, 300)] {
            let b = body(n);
            let p = pki(Validity::Ok);
            let (port, _) = serve_once(p.server, ok(&b)).await;
            let a = Tmp::new("m-size");
            let mut out = Vec::new();
            let e = run(req(url(port), &a, Some(hex(&b)), Some(size)), &Opts::new(p.roots), &mut out).await.unwrap_err();
            assert!(matches!(e, Fail::Hash(_)), "{n}/{size}: {e:?}");
            assert_eq!(e.code(), 11);
            assert!(!a.0.exists() && !part_path(&a.0).exists(), "{n}/{size}");
            // Здесь длина известна: отказ по Content-Length до файла; поток без длины — в `module_stream_limit_without_length`.
            assert_eq!(n > size as usize, e.to_string().contains("больше заявленного"), "{n}/{size}: {e}");
        }
    }

    #[tokio::test]
    async fn module_unknown_hash_is_reported() {
        let b = pack("unk", 10);
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, ok(&b)).await;
        let a = Tmp::new("m-unk");
        let d = Tmp::new("m-unk-dir");
        let mut out = Vec::new();
        run(with_dir(req(url(port), &a, None, None), &d), &Opts::new(p.roots), &mut out).await.unwrap();
        let l = lines(&out);
        assert_eq!(l.last(), Some(&Progress::Done { sha256: hex(&b), archive: b.len() as u64, unpacked: 10 }));
    }

    #[tokio::test]
    async fn module_http_errors_code_10() {
        let p = pki(Validity::Ok);
        let nf = Act::Respond("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".into(), vec![]);
        let cut = Act::Respond("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".into(), vec![b'x'; 500]);
        for (name, act) in [("404", nf), ("cut", cut)] {
            let (port, _) = serve_once(p.server.clone(), act).await;
            let a = Tmp::new("m-10");
            let mut out = Vec::new();
            let e = run(req(url(port), &a, None, None), &Opts::new(p.roots.clone()), &mut out).await.unwrap_err();
            assert!(matches!(e, Fail::Download(_)), "{name}: {e:?}");
            assert_eq!(e.code(), 10, "{name}");
            assert!(!a.0.exists() && !part_path(&a.0).exists(), "{name}");
        }
    }

    #[tokio::test]
    async fn module_reason_has_no_url() {
        let p = pki(Validity::Ok);
        let nf = || Act::Respond("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".into(), vec![]);
        let redir = |loc: &str| Act::Respond(format!("HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\n\r\n"), vec![]);
        let cases = [
            ("404", nf(), false),
            ("tls", ok("x"), true),
            ("redir-http", redir("http://localhost:1/p/SECRET?key=SECRET"), false),
            ("redir-bad", redir("ht!tp://x/p/SECRET"), false),
            ("redir-refused", redir("https://localhost:1/p/SECRET?key=SECRET"), false),
        ];
        for (name, act, selfsigned) in cases {
            let (port, _) = serve_once(p.server.clone(), act).await;
            let a = Tmp::new("m-url");
            let roots = if selfsigned { rustls::RootCertStore::empty() } else { p.roots.clone() };
            let e = run(req(url(port), &a, None, None), &Opts::new(roots), &mut Vec::new()).await.unwrap_err();
            let t = e.to_string();
            assert!(!t.contains("SECRET") && !t.contains("/p/"), "{name}: {t}");
            assert!(t.contains("localhost"), "{name}: {t}");
        }
        // Недоступный узел и негодная ссылка.
        let a = Tmp::new("m-url2");
        let r = req(Source::Url("https://localhost:1/p/SECRET?key=SECRET".into()), &a, None, None);
        let t = run(r, &Opts::new(rustls::RootCertStore::empty()), &mut Vec::new()).await.unwrap_err().to_string();
        assert!(!t.contains("SECRET") && !t.contains("/p/"), "{t}");
        let r = req(Source::Url("not a url /p/SECRET".into()), &a, None, None);
        let t = run(r, &Opts::new(rustls::RootCertStore::empty()), &mut Vec::new()).await.unwrap_err().to_string();
        assert!(!t.contains("SECRET") && !t.contains("/p/"), "{t}");
    }

    // B6. Мутации: `Cert` — как отказ сети; любой сбой рукопожатия — как `Cert` → красный.
    #[tokio::test]
    async fn module_cert_failure_code_14() {
        let (ny, ex, un) = (pki(Validity::NotYet), pki(Validity::Expired), pki(Validity::Ok));
        for (server, roots, text) in [(ny.server, ny.roots, "not valid yet"), (ex.server, ex.roots, "expired"), (un.server, rustls::RootCertStore::empty(), "UnknownIssuer")] {
            let (port, _) = serve_once(server, ok(b"x")).await;
            let a = Tmp::new("m-cert");
            let e = run(req(url(port), &a, None, None), &Opts::new(roots), &mut Vec::new()).await.unwrap_err();
            let t = e.to_string();
            assert!(e.code() == 14 && t.starts_with("localhost: tls: ") && t.contains(text), "{} {t}", e.code());
            assert!(!a.0.exists() && !part_path(&a.0).exists());
        }
        // Узел говорит не TLS: сертификат ни при чём.
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut hello = [0; 4096];
            let _ = s.read(&mut hello).await;
            let _ = tokio::io::AsyncWriteExt::write_all(&mut s, b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
        });
        let e = run(req(url(port), &Tmp::new("m-plain"), None, None), &Opts::new(pki(Validity::Ok).roots), &mut Vec::new()).await.unwrap_err();
        assert!(e.code() == 10 && e.to_string().starts_with("localhost: tls: "), "{e:?}");
    }

    #[test]
    fn module_bad_request_is_usage_without_values() {
        let e = parse_request(br#"{"source":"https://h/p/SECRET"}"#).unwrap_err();
        assert!(matches!(e, Fail::Usage(_)), "{e:?}");
        assert_eq!(e.code(), 2);
        assert!(!e.to_string().contains("SECRET"), "{e}");
        let good = r#"{"source":{"file":"/x"},"archive":"/a","dir":"/d","maxArchive":1,"maxUnpacked":2}"#;
        assert!(parse_request(good.as_bytes()).is_ok());
        // Не UTF-8, даже внутри строки: молча подменять нельзя.
        let bad = b"{\"source\":{\"file\":\"/x\xff\"},\"archive\":\"/a\",\"dir\":\"/d\",\"maxArchive\":1,\"maxUnpacked\":2}";
        let e = parse_request(bad).unwrap_err();
        assert_eq!(e.code(), 2, "{e:?}");
        assert_eq!(parse_request(b"\xff\xfe").unwrap_err().code(), 2);
    }

    #[test]
    fn exit_code_for_enospc() {
        let e = io_fail("x", std::io::Error::from_raw_os_error(libc::ENOSPC));
        assert!(matches!(e, Fail::NoSpace(_)), "{e:?}");
        assert_eq!((e.code(), e.to_string().as_str()), (13, "x: закончилось место"));
        let os = || std::io::Error::from_raw_os_error(libc::EACCES);
        let e = io_fail("x", os());
        assert_eq!((e.code(), e.to_string()), (1, format!("x: {}", os())));
        // Запись при скачивании — тот же путь. Мутация: `Fs` — как отказ сети → код 10, красный.
        let e = download_fail("https://h/a", "h", FetchError::Fs(std::io::Error::from_raw_os_error(libc::ENOSPC)), true);
        assert_eq!((e.code(), e.to_string().as_str()), (13, "файл архива: закончилось место"));
        assert_eq!(Fail::Archive(String::new()).code(), 12);
    }

    #[tokio::test]
    async fn module_progress_is_sparse() {
        let b = pack("sparse", 2 << 20);
        let len = b.len() as u64;
        let p = pki(Validity::Ok);
        // Кусками по 1 КиБ: на проводе это сотни кусков.
        let (port, _) = serve_once(p.server, ok(&b)).await;
        let a = Tmp::new("m-sparse");
        let dir = Tmp::new("m-sparse-dir");
        let mut out = Vec::new();
        run(with_dir(req(url(port), &a, Some(hex(&b)), Some(len)), &dir), &Opts::new(p.roots), &mut out).await.unwrap();
        let d: Vec<_> = lines(&out).into_iter().filter(|l| matches!(l, Progress::Download { .. })).collect();
        assert!(d.len() <= 21 && d.len() >= 2, "{}", d.len());
        assert_eq!(d.last(), Some(&Progress::Download { done: len, total: len }));
        // Распаковка по кускам в 64 КиБ — тоже не строка на кусок; последняя — итог.
        let u: Vec<_> = lines(&out).into_iter().filter(|l| matches!(l, Progress::Unpack { .. })).collect();
        assert!(!u.is_empty() && u.len() <= 21, "{}", u.len());
        assert_eq!(u.last(), Some(&Progress::Unpack { done: 2 << 20, total: 2 << 20 }));
        // Тот же ход при кусках по 1 КиБ напрямую.
        let mut pace = Pace::new();
        let n = (0..1024u64).filter_map(|i| pace.step((i + 1) * 1024, 1 << 20)).count();
        assert!(n <= 20, "{n}");
    }

    #[tokio::test]
    async fn module_file_source() {
        let b = pack("file", 300);
        let len = b.len() as u64;
        let src = Tmp::new("m-file-src");
        std::fs::write(&src.0, &b).unwrap();
        let a = Tmp::new("m-file-arc");
        let d = Tmp::new("m-file-dir");
        let mut out = Vec::new();
        let r = with_dir(req(Source::File(src.0.clone()), &a, Some(hex(&b)), Some(len)), &d);
        run(r, &Opts::new(rustls::RootCertStore::empty()), &mut out).await.unwrap();
        let l = lines(&out);
        assert_eq!(
            l,
            vec![
                Progress::Download { done: len, total: len },
                Progress::Verify,
                Progress::Unpack { done: 300, total: 300 },
                Progress::Done { sha256: hex(&b), archive: len, unpacked: 300 }
            ]
        );
        assert_eq!(std::fs::read(d.0.join("manifest.json")).unwrap(), rnd(300, 5));
        assert_eq!(std::fs::read(&src.0).unwrap(), b);
        assert!(!a.0.exists());
        // Несовпадение: исходный файл остаётся.
        let r = req(Source::File(src.0.clone()), &a, Some(HELLO_SHA.into()), None);
        let e = run(r, &Opts::new(rustls::RootCertStore::empty()), &mut Vec::new()).await.unwrap_err();
        assert_eq!(e.code(), 11);
        assert_eq!(std::fs::read(&src.0).unwrap(), b);
    }

    #[tokio::test]
    async fn module_missing_archive_dir_is_code_1() {
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, ok("hello")).await;
        let mut a = Tmp::new("m-nodir");
        a.0 = std::env::temp_dir().join(format!("awgm-fetch-nodir-{}/a", std::process::id()));
        let e = run(req(url(port), &a, None, None), &Opts::new(p.roots), &mut Vec::new()).await.unwrap_err();
        assert!(matches!(e, Fail::Other(_)), "{e:?}");
        assert_eq!(e.code(), 1);
    }

    /// Писатель, отказывающий сразу; считает обращения.
    struct Broken(Rc<Cell<u32>>);
    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            self.0.set(self.0.get() + 1);
            Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn module_stdout_failure_stops_download() {
        let b = body(1 << 20);
        let p = pki(Validity::Ok);
        // Тишина ограничена 10 с (не короче: под нагрузкой кусок может прийти не сразу).
        // Сервер отдал больше 5 % и замолчал: при докачке упёрлись бы в тишину (код 10),
        // при остановке по ошибке stdout — код 1.
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", b.len());
        let (port, _) = serve_once(p.server, Act::Stall(head, b[..100 << 10].to_vec())).await;
        let a = Tmp::new("m-stdout");
        let calls = Rc::new(Cell::new(0));
        let e = run(req(url(port), &a, None, None), &Opts { idle_timeout: std::time::Duration::from_secs(10), ..Opts::new(p.roots) }, &mut Broken(calls.clone())).await.unwrap_err();
        assert_eq!(e.code(), 1, "{e:?}");
        assert!(e.to_string().starts_with("stdout:"), "{e}");
        assert_eq!(calls.get(), 1);
        assert!(!a.0.exists() && !part_path(&a.0).exists());
    }

    #[tokio::test]
    async fn module_stream_limit_without_length() {
        let b = body(301);
        let p = pki(Validity::Ok);
        let no_len = || Act::Respond("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".into(), b.clone());
        // Заявленный размер 300: лишний байт на потоке — Hash, не доходя до сверки.
        let (port, _) = serve_once(p.server.clone(), no_len()).await;
        let a = Tmp::new("m-stream");
        let e = run(req(url(port), &a, Some(hex(&b)), Some(300)), &Opts::new(p.roots.clone()), &mut Vec::new()).await.unwrap_err();
        assert!(matches!(e, Fail::Hash(_)), "{e:?}");
        assert!(e.to_string().contains("больше заявленного"), "{e}");
        assert!(!a.0.exists() && !part_path(&a.0).exists());
        // Размера нет, предел 100: Archive (12), и с длиной, и без.
        for act in [no_len(), ok(&b)] {
            let (port, _) = serve_once(p.server.clone(), act).await;
            let mut r = req(url(port), &a, None, None);
            r.max_archive = 100;
            let e = run(r, &Opts::new(p.roots.clone()), &mut Vec::new()).await.unwrap_err();
            assert!(matches!(e, Fail::Archive(_)), "{e:?}");
            assert_eq!(e.code(), 12);
            assert!(!a.0.exists() && !part_path(&a.0).exists());
        }
    }

    #[tokio::test]
    async fn module_declared_size_over_limit_is_code_12() {
        // Сервера нет: отказ до сети.
        let a = Tmp::new("m-limit");
        std::fs::write(&a.0, "old").unwrap();
        let mut r = req(Source::Url("https://localhost:1/x".into()), &a, None, Some(101));
        r.max_archive = 100;
        let e = run(r, &Opts::new(rustls::RootCertStore::empty()), &mut Vec::new()).await.unwrap_err();
        assert!(matches!(e, Fail::Archive(_)), "{e:?}");
        assert_eq!(e.code(), 12);
        assert!(e.to_string().contains("101") && e.to_string().contains("100"), "{e}");
        assert!(!a.0.exists(), "старый архив убран");
    }

    #[tokio::test]
    async fn module_reason_names_redirect_target() {
        let p = pki(Validity::Ok);
        let to = "HTTP/1.1 302 Found\r\nLocation: https://127.0.0.1:1/x\r\nContent-Length: 0\r\n\r\n".to_string();
        let (port, _) = serve_once(p.server, Act::Respond(to, vec![])).await;
        let a = Tmp::new("m-target");
        let e = run(req(url(port), &a, None, None), &Opts::new(p.roots), &mut Vec::new()).await.unwrap_err();
        let t = e.to_string();
        assert!(t.contains("127.0.0.1") && !t.contains("localhost"), "{t}");
    }

    #[tokio::test]
    async fn module_failed_download_removes_stale_archive() {
        let p = pki(Validity::Ok);
        let nf = Act::Respond("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".into(), vec![]);
        let (port, _) = serve_once(p.server, nf).await;
        let a = Tmp::new("m-stale");
        std::fs::write(&a.0, "old").unwrap();
        run(req(url(port), &a, None, None), &Opts::new(p.roots), &mut Vec::new()).await.unwrap_err();
        assert!(!a.0.exists());
    }

    #[tokio::test]
    async fn module_total_falls_back_to_declared_size() {
        let b = pack("nolen", 1 << 20);
        let p = pki(Validity::Ok);
        // Без Content-Length: тело до закрытия соединения.
        let (port, _) = serve_once(p.server, Act::Respond("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".into(), b.clone())).await;
        let a = Tmp::new("m-nolen");
        let dir = Tmp::new("m-nolen-dir");
        let mut out = Vec::new();
        run(with_dir(req(url(port), &a, Some(hex(&b)), Some(b.len() as u64)), &dir), &Opts::new(p.roots), &mut out).await.unwrap();
        let d: Vec<_> = lines(&out).into_iter().filter(|l| matches!(l, Progress::Download { .. })).collect();
        assert!(d.len() > 2 && d.len() <= 21, "{}", d.len());
    }

    /// Писатель, отказывающий на куске, где есть `needle`.
    struct FailOn(&'static str);
    impl Write for FailOn {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            if String::from_utf8_lossy(b).contains(self.0) { Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe)) } else { Ok(b.len()) }
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn module_stdout_failure_after_unpack_removes_dir() {
        // Обрыв на итоговой `unpack` и на `done`: распаковка закончена, но `dir` убирается.
        for needle in ["unpack", "done"] {
            let b = pack(needle, 300);
            let src = Tmp::new(&format!("m-tail-src-{needle}"));
            std::fs::write(&src.0, &b).unwrap();
            let a = Tmp::new("m-tail-arc");
            let d = Tmp::new(&format!("m-tail-dir-{needle}"));
            let r = with_dir(req(Source::File(src.0.clone()), &a, None, None), &d);
            let e = run(r, &Opts::new(rustls::RootCertStore::empty()), &mut FailOn(needle)).await.unwrap_err();
            assert_eq!(e.code(), 1, "{needle}: {e:?}");
            assert!(e.to_string().starts_with("stdout:"), "{e}");
            assert!(!d.0.exists(), "{needle}: dir остался");
            assert_eq!(std::fs::read(&src.0).unwrap(), b);
        }
        // Чужой существовавший `dir` не трогается: отказ раньше, чем что-то создано.
        let b = pack("tail-keep", 10);
        let src = Tmp::new("m-keep-src");
        std::fs::write(&src.0, &b).unwrap();
        let a = Tmp::new("m-keep-arc");
        let d = Tmp::new("m-keep-dir");
        std::fs::create_dir(&d.0).unwrap();
        std::fs::write(d.0.join("keep"), "mine").unwrap();
        run(with_dir(req(Source::File(src.0.clone()), &a, None, None), &d), &Opts::new(rustls::RootCertStore::empty()), &mut Vec::new()).await.unwrap_err();
        assert_eq!(std::fs::read(d.0.join("keep")).unwrap(), b"mine");
    }

    #[tokio::test]
    async fn module_unpack_lines_need_declared_size() {
        // `total` у `unpack` — предел, а не размер: без `size` строка одна, итоговая.
        let n = 2 << 20;
        let b = pack("tot", n);
        let src = Tmp::new("m-tot-src");
        std::fs::write(&src.0, &b).unwrap();
        for (size, want_many) in [(None, false), (Some(b.len() as u64), true)] {
            let a = Tmp::new("m-tot-arc");
            let d = Tmp::new("m-tot-dir");
            let mut r = with_dir(req(Source::File(src.0.clone()), &a, None, size), &d);
            r.max_unpacked = n as u64;
            let mut out = Vec::new();
            run(r, &Opts::new(rustls::RootCertStore::empty()), &mut out).await.unwrap();
            let u: Vec<_> = lines(&out).into_iter().filter(|l| matches!(l, Progress::Unpack { .. })).collect();
            assert_eq!(u.last(), Some(&Progress::Unpack { done: n as u64, total: n as u64 }));
            assert_eq!(u.len() > 1, want_many, "{size:?}: {}", u.len());
        }
    }
}
