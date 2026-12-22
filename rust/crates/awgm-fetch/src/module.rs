//! `awgm-fetch module`: скачать архив модуля, сверить sha256 и размер, сообщить ход строками.
//!
//! Причина отказа — одна строка в stderr: в ней имя узла, но не адрес (путь и строка запроса
//! ссылки могут нести ключ).

use std::fmt;
use std::io::Write;
use std::path::Path;

use awgm_proto::fetch::{Progress, Request, Source, exit};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

use crate::fetch::{self, FetchError, Got, Opts};

#[derive(Debug)]
pub(crate) enum Fail {
    Usage(String),
    Download(String),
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
            Fail::Hash(_) => exit::HASH,
            Fail::Archive(_) => exit::ARCHIVE,
            Fail::NoSpace(_) => exit::NO_SPACE,
            Fail::Other(_) => 1,
        }
    }
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Fail::Usage(m) | Fail::Download(m) | Fail::Hash(m) | Fail::Archive(m) | Fail::NoSpace(m) | Fail::Other(m)) = self;
        f.write_str(m)
    }
}

/// Ошибка ввода-вывода: нет места на носителе отдельным кодом.
pub(crate) fn io_fail(what: &str, e: std::io::Error) -> Fail {
    let m = format!("{what}: {e}");
    if e.raw_os_error() == Some(libc::ENOSPC) { Fail::NoSpace(m) } else { Fail::Other(m) }
}

/// Запрос из stdin. Текст ошибки serde несёт значения полей (в них ссылка), поэтому
/// в причину идёт только место разбора.
pub(crate) fn parse_request(s: &str) -> Result<Request, Fail> {
    serde_json::from_str(s).map_err(|e| Fail::Usage(format!("запрос не разобран: строка {}, столбец {}", e.line(), e.column())))
}

/// Какие из строк `download` печатать: на каждые 5 % и последняя.
struct Pace {
    bucket: u64,
    last: Option<u64>,
}

impl Pace {
    fn new() -> Self {
        Pace { bucket: 0, last: None }
    }

    fn step(&mut self, done: u64, total: u64) -> Option<Progress> {
        if total == 0 {
            return None;
        }
        let b = (u128::from(done) * 20 / u128::from(total)).min(20) as u64;
        if b <= self.bucket {
            return None;
        }
        self.bucket = b;
        self.last = Some(done);
        Some(Progress::Download { done, total })
    }

    fn finish(&self, bytes: u64) -> Option<Progress> {
        (self.last != Some(bytes)).then_some(Progress::Download { done: bytes, total: bytes })
    }
}

fn emit(out: &mut dyn Write, p: &Progress) -> Result<(), Fail> {
    writeln!(out, "{p}").and_then(|()| out.flush()).map_err(|e| io_fail("stdout", e))
}

fn host_of(url: &str) -> String {
    url.parse::<hyper::Uri>().ok().and_then(|u| u.host().map(str::to_owned)).unwrap_or_else(|| "?".into())
}

/// Тексты hyper/rustls могут повторить адрес; убираем его и путь с запросом.
fn scrub(msg: &str, url: &str) -> String {
    let mut m = msg.replace(url, "…");
    if let Some(pq) = url.parse::<hyper::Uri>().ok().and_then(|u| u.path_and_query().map(|p| p.as_str().to_owned()))
        && pq.len() > 1
    {
        m = m.replace(&pq, "…");
    }
    m
}

fn download_fail(url: &str, e: FetchError, size_limited: bool) -> Fail {
    let host = host_of(url);
    match e {
        FetchError::Io(e) if e.raw_os_error() == Some(libc::ENOSPC) => io_fail("запись архива", e),
        FetchError::TooLarge if size_limited => Fail::Hash(format!("{host}: тело больше заявленного размера")),
        e => Fail::Download(format!("{host}: {}", scrub(&e.to_string(), url))),
    }
}

async fn read_file(path: &Path, max: u64) -> Result<Got, Fail> {
    let mut f = tokio::fs::File::open(path).await.map_err(|e| io_fail("чтение файла", e))?;
    let (mut sha, mut n, mut buf) = (Sha256::new(), 0u64, vec![0u8; 64 << 10]);
    loop {
        let k = f.read(&mut buf).await.map_err(|e| io_fail("чтение файла", e))?;
        if k == 0 {
            break;
        }
        n += k as u64;
        if n > max {
            return Err(Fail::Archive("файл больше предела размера архива".into()));
        }
        sha.update(&buf[..k]);
    }
    Ok(Got { bytes: n, sha256: fetch::hex(&sha.finalize()) })
}

pub(crate) async fn run(req: Request, opts: &Opts, out: &mut dyn Write) -> Result<(), Fail> {
    let max = req.size.map_or(req.max_archive, |s| s.min(req.max_archive));
    let mut pace = Pace::new();
    let (got, downloaded) = match &req.source {
        Source::Url(url) => {
            let mut werr = None;
            let r = fetch::download(url, &req.archive, opts, max, &mut |done, total| {
                if let Some(p) = pace.step(done, total)
                    && werr.is_none()
                    && let Err(e) = emit(out, &p)
                {
                    werr = Some(e);
                }
            })
            .await;
            if let Some(e) = werr {
                let _ = tokio::fs::remove_file(&req.archive).await;
                return Err(e);
            }
            let size_limited = req.size.is_some_and(|s| s <= req.max_archive);
            (r.map_err(|e| download_fail(url, e, size_limited))?, true)
        }
        Source::File(path) => (read_file(path, req.max_archive).await?, false),
    };
    let r = verify(&req, &got, &pace, out);
    if r.is_err() && downloaded {
        let _ = tokio::fs::remove_file(&req.archive).await;
    }
    r
}

fn verify(req: &Request, got: &Got, pace: &Pace, out: &mut dyn Write) -> Result<(), Fail> {
    if let Some(p) = pace.finish(got.bytes) {
        emit(out, &p)?;
    }
    emit(out, &Progress::Verify)?;
    if let Some(size) = req.size
        && size != got.bytes
    {
        return Err(Fail::Hash(format!("размер архива {} вместо {size}", got.bytes)));
    }
    if let Some(want) = &req.sha256
        && *want != got.sha256
    {
        return Err(Fail::Hash(format!("sha256 архива {} вместо {want}", got.sha256)));
    }
    // Распаковки пока нет: итог без распакованного.
    emit(out, &Progress::Done { sha256: got.sha256.clone(), archive: got.bytes, unpacked: 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::part_path;
    use crate::fetch::tests::{Act, Tmp, Validity, ok, pki, serve_once};
    use awgm_proto::fetch::{Progress, Source};
    use sha2::{Digest, Sha256};
    use std::path::PathBuf;

    const HELLO_SHA: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

    fn hex(b: &[u8]) -> String {
        Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
    }

    fn resp(body: &[u8]) -> Act {
        Act::Respond(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()), body.to_vec())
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
    async fn module_download_verified() {
        let b = body(300);
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, resp(&b)).await;
        let a = Tmp::new("m-ok");
        let mut out = Vec::new();
        let r = req(url(port), &a, Some(hex(&b)), Some(300));
        run(r, &Opts::new(p.roots), &mut out).await.unwrap();
        assert_eq!(std::fs::read(&a.0).unwrap(), b);
        let l = lines(&out);
        let n = l.len();
        assert_eq!(l[n - 3], Progress::Download { done: 300, total: 300 });
        assert_eq!(l[n - 2], Progress::Verify);
        assert_eq!(l[n - 1], Progress::Done { sha256: hex(&b), archive: 300, unpacked: 0 });
    }

    #[tokio::test]
    async fn module_hash_mismatch_code_11() {
        let b = body(300);
        let good = hex(&b);
        let mut bad = good.clone();
        bad.replace_range(0..1, if good.starts_with('0') { "1" } else { "0" });
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, resp(&b)).await;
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
            let (port, _) = serve_once(p.server, resp(&b)).await;
            let a = Tmp::new("m-size");
            let mut out = Vec::new();
            let e = run(req(url(port), &a, Some(hex(&b)), Some(size)), &Opts::new(p.roots), &mut out).await.unwrap_err();
            assert!(matches!(e, Fail::Hash(_)), "{n}/{size}: {e:?}");
            assert_eq!(e.code(), 11);
            assert!(!a.0.exists() && !part_path(&a.0).exists(), "{n}/{size}");
            // Лишний байт обрывает загрузку, а не доходит до сверки.
            assert_eq!(n > size as usize, e.to_string().contains("больше заявленного"), "{n}/{size}: {e}");
        }
    }

    #[tokio::test]
    async fn module_unknown_hash_is_reported() {
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, ok("hello")).await;
        let a = Tmp::new("m-unk");
        let mut out = Vec::new();
        run(req(url(port), &a, None, None), &Opts::new(p.roots), &mut out).await.unwrap();
        let l = lines(&out);
        assert_eq!(l.last(), Some(&Progress::Done { sha256: HELLO_SHA.into(), archive: 5, unpacked: 0 }));
    }

    #[tokio::test]
    async fn module_http_and_tls_errors_code_10() {
        let p = pki(Validity::Ok);
        let nf = Act::Respond("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".into(), vec![]);
        let cut = Act::Respond("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".into(), vec![b'x'; 500]);
        for (name, act, selfsigned) in [("404", nf, false), ("tls", ok("hello"), true), ("cut", cut, false)] {
            let (port, _) = serve_once(p.server.clone(), act).await;
            let a = Tmp::new("m-10");
            let roots = if selfsigned { rustls::RootCertStore::empty() } else { p.roots.clone() };
            let mut out = Vec::new();
            let e = run(req(url(port), &a, None, None), &Opts::new(roots), &mut out).await.unwrap_err();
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

    #[test]
    fn module_bad_request_is_usage_without_values() {
        let e = parse_request(r#"{"source":"https://h/p/SECRET"}"#).unwrap_err();
        assert!(matches!(e, Fail::Usage(_)), "{e:?}");
        assert_eq!(e.code(), 2);
        assert!(!e.to_string().contains("SECRET"), "{e}");
        let ok = r#"{"source":{"file":"/x"},"archive":"/a","dir":"/d","maxArchive":1,"maxUnpacked":2}"#;
        assert!(parse_request(ok).is_ok());
    }

    #[test]
    fn exit_code_for_enospc() {
        let e = io_fail("x", std::io::Error::from_raw_os_error(libc::ENOSPC));
        assert!(matches!(e, Fail::NoSpace(_)), "{e:?}");
        assert_eq!(e.code(), 13);
        let e = io_fail("x", std::io::Error::from_raw_os_error(libc::EACCES));
        assert_eq!(e.code(), 1);
        assert_eq!(Fail::Archive(String::new()).code(), 12);
    }

    #[tokio::test]
    async fn module_progress_is_sparse() {
        let b = body(1 << 20);
        let p = pki(Validity::Ok);
        // Кусками по 1 КиБ: на проводе это сотни кусков.
        let (port, _) = serve_once(p.server, resp(&b)).await;
        let a = Tmp::new("m-sparse");
        let mut out = Vec::new();
        run(req(url(port), &a, Some(hex(&b)), None), &Opts::new(p.roots), &mut out).await.unwrap();
        let d: Vec<_> = lines(&out).into_iter().filter(|l| matches!(l, Progress::Download { .. })).collect();
        assert!(d.len() <= 21 && d.len() >= 2, "{}", d.len());
        assert_eq!(d.last(), Some(&Progress::Download { done: 1 << 20, total: 1 << 20 }));
        // Тот же ход при кусках по 1 КиБ напрямую.
        let mut pace = Pace::new();
        let n = (0..1024u64).filter_map(|i| pace.step((i + 1) * 1024, 1 << 20)).count();
        assert!(n <= 20, "{n}");
    }

    #[tokio::test]
    async fn module_file_source() {
        let b = body(300);
        let src = Tmp::new("m-file-src");
        std::fs::write(&src.0, &b).unwrap();
        let a = Tmp::new("m-file-arc");
        let mut out = Vec::new();
        let r = req(Source::File(src.0.clone()), &a, Some(hex(&b)), Some(300));
        run(r, &Opts::new(rustls::RootCertStore::empty()), &mut out).await.unwrap();
        let l = lines(&out);
        assert_eq!(
            l,
            vec![
                Progress::Download { done: 300, total: 300 },
                Progress::Verify,
                Progress::Done { sha256: hex(&b), archive: 300, unpacked: 0 }
            ]
        );
        assert_eq!(std::fs::read(&src.0).unwrap(), b);
        assert!(!a.0.exists());
        // Несовпадение: исходный файл остаётся.
        let r = req(Source::File(src.0.clone()), &a, Some(HELLO_SHA.into()), None);
        let e = run(r, &Opts::new(rustls::RootCertStore::empty()), &mut Vec::new()).await.unwrap_err();
        assert_eq!(e.code(), 11);
        assert_eq!(std::fs::read(&src.0).unwrap(), b);
    }
}
