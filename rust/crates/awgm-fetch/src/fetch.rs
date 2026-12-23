use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use http_body_util::BodyExt;
use hyper_util::rt::TokioIo;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::time::timeout;

use crate::request::{RequestError, classify_tls_error};

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("invalid url")]
    InvalidUrl,
    #[error("only https:// is allowed")]
    Scheme,
    #[error("tls: {0}")]
    Tls(String),
    /// Сертификат узла не прошёл проверку: свой код выхода, текст — как у `Tls`.
    #[error("tls: {0}")]
    Cert(String),
    #[error("http status {0}")]
    Http(u16),
    #[error("timeout")]
    Timeout,
    #[error("body larger than limit")]
    TooLarge,
    #[error("too many redirects")]
    TooManyRedirects,
    /// Сеть: соединение, рукопожатие, чтение ответа.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// Файловые операции: create, write, sync, rename, fsync каталога.
    #[error("fs: {0}")]
    Fs(std::io::Error),
    /// Отказал получатель хода (`on`), не файл и не сеть.
    #[error("sink: {0}")]
    Sink(std::io::Error),
}

/// TCP + TLS-рукопожатие + заголовки ответа.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Тишина между кусками тела.
pub(crate) const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) struct Opts {
    pub roots: rustls::RootCertStore,
    pub connect_timeout: Duration,
    pub idle_timeout: Duration,
    pub max_redirects: u8,
}

impl Opts {
    /// Корни — webpki-roots.
    pub fn web() -> Self {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Opts::new(roots)
    }

    pub fn new(roots: rustls::RootCertStore) -> Self {
        Opts {
            roots,
            connect_timeout: CONNECT_TIMEOUT,
            idle_timeout: IDLE_TIMEOUT,
            max_redirects: 5,
        }
    }
}

/// `<out>.part`: суффикс дописывается, а не заменяет расширение (иначе
/// `m.tar.zst` и `m.tar.gz` делили бы один временный файл).
pub(crate) fn part_path(out: &Path) -> PathBuf {
    let mut s = OsString::from(out.as_os_str());
    s.push(".part");
    PathBuf::from(s)
}

/// Итог загрузки: сколько байт записано и их sha256 (строчный hex).
pub(crate) struct Got {
    pub bytes: u64,
    pub sha256: String,
}

/// Счёт байт и sha256 по ходу записи.
#[derive(Default)]
pub(crate) struct Sum {
    sha: Sha256,
    pub bytes: u64,
}

impl Sum {
    pub fn add(&mut self, b: &[u8]) {
        self.sha.update(b);
        self.bytes += b.len() as u64;
    }

    pub fn got(self) -> Got {
        Got { bytes: self.bytes, sha256: self.sha.finalize().iter().map(|x| format!("{x:02x}")).collect() }
    }
}

/// Скачивает `url` (только https) в `out` атомарно: sha256 считается по ходу записи, предел тела —
/// `max`, `on(сделано, Content-Length или 0)` вызывается на каждом куске; ошибка `on` прекращает
/// загрузку. В `host` — узел, с которым говорили последним (после перенаправлений).
pub(crate) async fn download_from(
    url: &str,
    out: &Path,
    opts: &Opts,
    max: u64,
    on: &mut dyn FnMut(u64, u64) -> std::io::Result<()>,
    host: &mut String,
) -> Result<Got, FetchError> {
    let mut uri = parse(url)?;
    let mut redirects = 0u8;
    let resp = loop {
        host.clear();
        host.push_str(uri.host().unwrap_or_default());
        let resp = timeout(opts.connect_timeout, request(&uri, opts))
            .await
            .map_err(|_| FetchError::Timeout)??;
        if !resp.status().is_redirection() {
            break resp;
        }
        if redirects == opts.max_redirects {
            return Err(FetchError::TooManyRedirects);
        }
        redirects += 1;
        let loc = resp
            .headers()
            .get(hyper::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or(FetchError::Http(resp.status().as_u16()))?;
        uri = resolve(&uri, loc)?;
    };
    if !resp.status().is_success() {
        return Err(FetchError::Http(resp.status().as_u16()));
    }
    // Файл создаём только когда есть что писать: чужой `.part` при ранней
    // ошибке не трогаем.
    let part = part_path(out);
    let total = resp
        .headers()
        .get(hyper::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    // До создания файла: заведомо большое тело на диск не идёт.
    if total > max {
        return Err(FetchError::TooLarge);
    }
    let r = save(resp.into_body(), &part, opts, max, total, on).await;
    let r = match r {
        Ok(got) => rename_durable(&part, out).await.map(|()| got),
        Err(e) => Err(e),
    };
    if r.is_err() {
        let _ = tokio::fs::remove_file(&part).await;
    }
    r
}

/// `Location` относительно текущего адреса по RFC 3986 §5: абсолютный, `//узел/…`, `/путь`,
/// `?запрос`, `#фрагмент`, путь от каталога текущего (с `.` и `..`). Схема только https:
/// любая другая — `Scheme`; фрагмент отбрасывается.
pub(crate) fn resolve(base: &hyper::Uri, loc: &str) -> Result<hyper::Uri, FetchError> {
    let Some(auth) = base.authority() else { return Err(FetchError::InvalidUrl) };
    if loc.is_empty() {
        return Err(FetchError::InvalidUrl);
    }
    let loc = loc.split('#').next().unwrap_or_default();
    // Схема — до первого `/`, `?`, `#`: в `y?u=https://z/` двоеточие уже в запросе.
    if let Some(c) = loc[..loc.find(['/', '?']).unwrap_or(loc.len())].find(':') {
        return if loc[..c].eq_ignore_ascii_case("https") { parse(loc) } else { Err(FetchError::Scheme) };
    }
    if loc.starts_with("//") {
        return parse(&format!("https:{loc}"));
    }
    let (path, query) = match loc.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (loc, None),
    };
    let merged = if path.is_empty() {
        // `?k` — тот же путь с новым запросом; `#f` — тот же адрес целиком.
        let q = if loc.is_empty() { base.query() } else { query };
        return parse(&format!("https://{auth}{}{}", base.path(), q.map_or(String::new(), |q| format!("?{q}"))));
    } else if path.starts_with('/') {
        path.to_owned()
    } else {
        let bp = base.path();
        format!("{}{path}", &bp[..bp.rfind('/').map_or(0, |i| i + 1)])
    };
    parse(&format!("https://{auth}{}{}", remove_dot_segments(&merged), query.map_or(String::new(), |q| format!("?{q}"))))
}

/// RFC 3986 §5.2.4 для пути, начинающегося с `/` (или пустого).
fn remove_dot_segments(path: &str) -> String {
    let segs: Vec<&str> = path.split('/').collect();
    let mut out: Vec<&str> = Vec::new();
    for (i, s) in segs.iter().enumerate().skip(1) {
        let last = i == segs.len() - 1;
        match *s {
            "." => {
                if last {
                    out.push("");
                }
            }
            ".." => {
                out.pop();
                if last {
                    out.push("");
                }
            }
            s => out.push(s),
        }
    }
    format!("/{}", out.join("/"))
}

fn parse(url: &str) -> Result<hyper::Uri, FetchError> {
    let uri: hyper::Uri = url.parse().map_err(|_| FetchError::InvalidUrl)?;
    match uri.scheme_str() {
        Some("https") => {}
        Some(_) => return Err(FetchError::Scheme),
        None => return Err(FetchError::InvalidUrl),
    }
    match uri.authority() {
        Some(a) if !a.host().is_empty() && port_ok(a) => Ok(uri),
        _ => Err(FetchError::InvalidUrl),
    }
}

/// Порт, если указан, — от 0 до 65535: на негодном `port_u16` молча даёт `None`. Учётные данные
/// в адресе тоже отказ.
pub(crate) fn port_ok(a: &hyper::http::uri::Authority) -> bool {
    a.as_str() == a.host() || (a.port_u16().is_some() && !a.as_str().contains('@'))
}

pub(crate) fn build_tls_config(roots: &rustls::RootCertStore) -> Result<rustls::ClientConfig, FetchError> {
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| FetchError::Tls(e.to_string()))
        .map(|b| b.with_root_certificates(roots.clone()).with_no_client_auth())
}

async fn request(uri: &hyper::Uri, opts: &Opts) -> Result<hyper::Response<hyper::body::Incoming>, FetchError> {
    let host = uri.host().ok_or(FetchError::InvalidUrl)?;
    let port = uri.port_u16().unwrap_or(443);
    let path = uri.path_and_query().map_or("/", |p| p.as_str());
    // RFC 9110 §7.2: порт в Host, если он не порт схемы по умолчанию.
    let host_hdr = if port == 443 { host.to_owned() } else { format!("{host}:{port}") };

    let cfg = build_tls_config(&opts.roots)?;
    let name = rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(|_| FetchError::InvalidUrl)?;
    let tcp = tokio::net::TcpStream::connect((host, port)).await?;
    let tls = tokio_rustls::TlsConnector::from(Arc::new(cfg))
        .connect(name, tcp)
        .await
        .map_err(|e| match (e.to_string(), classify_tls_error(e)) {
            (m, RequestError::Cert(_)) => FetchError::Cert(m),
            (m, _) => FetchError::Tls(m),
        })?;

    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
        .await
        .map_err(io_err)?;
    tokio::spawn(conn);
    let req = hyper::Request::get(path)
        .header(hyper::header::HOST, host_hdr)
        .header(hyper::header::USER_AGENT, "awgm-fetch")
        .body(http_body_util::Empty::<hyper::body::Bytes>::new())
        .map_err(io_err)?;
    Ok(sender.send_request(req).await.map_err(io_err)?)
}

async fn save(
    body: hyper::body::Incoming,
    part: &Path,
    opts: &Opts,
    max: u64,
    total: u64,
    on: &mut dyn FnMut(u64, u64) -> std::io::Result<()>,
) -> Result<Got, FetchError> {
    let mut file = tokio::fs::File::create(part).await.map_err(FetchError::Fs)?;
    write_body(body, &mut file, opts.idle_timeout, max, total, Sum::default(), on).await
}

/// Тело в открытый файл; `sum` — уже лежащее в нём, `max` — предел вместе с ним. Обрыв до
/// Content-Length hyper отдаёт ошибкой кадра — файл не доходит до rename. `flush` обязателен:
/// `write_all` у tokio возвращается, пока запись ещё в фоне, а её ошибка (нет места) иначе всплывает
/// не на этом файле, и обрезанный архив проходит сверку.
pub(crate) async fn write_body<B>(
    mut body: B,
    file: &mut tokio::fs::File,
    idle: Duration,
    max: u64,
    total: u64,
    mut sum: Sum,
    on: &mut dyn FnMut(u64, u64) -> std::io::Result<()>,
) -> Result<Got, FetchError>
where
    B: hyper::body::Body<Data = hyper::body::Bytes> + Unpin,
    B::Error: std::error::Error + Send + Sync + 'static,
{
    while let Some(frame) = timeout(idle, body.frame()).await.map_err(|_| FetchError::Timeout)? {
        if let Ok(data) = frame.map_err(io_err)?.into_data() {
            if data.len() as u64 > max.saturating_sub(sum.bytes) {
                return Err(FetchError::TooLarge);
            }
            sum.add(&data);
            file.write_all(&data).await.map_err(FetchError::Fs)?;
            on(sum.bytes, total).map_err(FetchError::Sink)?;
        }
    }
    file.flush().await.map_err(FetchError::Fs)?;
    file.sync_all().await.map_err(FetchError::Fs)?;
    Ok(sum.got())
}

/// rename + fsync каталога: на флеше переименование иначе может не пережить
/// отключение питания.
pub(crate) async fn rename_durable(from: &Path, to: &Path) -> Result<(), FetchError> {
    tokio::fs::rename(from, to).await.map_err(FetchError::Fs)?;
    sync_dir(to).await.map_err(FetchError::Fs)
}

/// fsync каталога, где лежит `file`.
pub(crate) async fn sync_dir(file: &Path) -> std::io::Result<()> {
    tokio::fs::File::open(dir_of(file)).await?.sync_all().await
}

pub(crate) fn dir_of(file: &Path) -> &Path {
    file.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

fn io_err(e: impl std::error::Error + Send + Sync + 'static) -> std::io::Error {
    std::io::Error::other(e)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use rcgen::{CertificateParams, KeyPair};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    pub(crate) struct Pki {
        pub(crate) roots: rustls::RootCertStore,
        pub(crate) server: rustls::ServerConfig,
    }

    pub(crate) enum Validity {
        Ok,
        Expired,
        NotYet,
    }

    /// CA + leaf для "localhost".
    pub(crate) fn pki(v: Validity) -> Pki {
        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let leaf_key = KeyPair::generate().unwrap();
        let mut leaf_params = CertificateParams::new(vec!["localhost".into()]).unwrap();
        let now = time::OffsetDateTime::now_utc();
        match v {
            Validity::Ok => {}
            Validity::Expired => {
                leaf_params.not_before = now - time::Duration::days(30);
                leaf_params.not_after = now - time::Duration::days(1);
            }
            // Так выглядят часы роутера до NTP (1970): сертификат «ещё не действует».
            Validity::NotYet => {
                leaf_params.not_before = now + time::Duration::days(1);
                leaf_params.not_after = now + time::Duration::days(30);
            }
        }
        let leaf = leaf_params.signed_by(&leaf_key, &ca, &ca_key).unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(ca.der().clone()).unwrap();
        let server = rustls::ServerConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf.der().clone()],
                rustls::pki_types::PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into()),
            )
            .unwrap();
        Pki { roots, server }
    }

    pub(crate) enum Act {
        /// Ответить `head` + `body` и закрыть.
        Respond(String, Vec<u8>),
        /// Принять TCP и молчать (без TLS).
        Silent,
        /// Ответить `head` + часть тела и держать соединение открытым.
        Stall(String, Vec<u8>),
    }

    /// Один запрос; возвращает порт и текст полученного запроса.
    pub(crate) async fn serve_once(server: rustls::ServerConfig, act: Act) -> (u16, tokio::sync::oneshot::Receiver<String>) {
        let (port, mut rx) = serve_seq(server, vec![act]).await;
        (port, rx.remove(0))
    }

    /// По соединению на каждое действие, по порядку.
    pub(crate) async fn serve_seq(
        server: rustls::ServerConfig,
        acts: Vec<Act>,
    ) -> (u16, Vec<tokio::sync::oneshot::Receiver<String>>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (txs, rxs): (Vec<_>, Vec<_>) = acts.iter().map(|_| tokio::sync::oneshot::channel()).unzip();
        let acc = tokio_rustls::TlsAcceptor::from(Arc::new(server));
        tokio::spawn(async move {
            for (act, tx) in acts.into_iter().zip(txs) {
                let (s, _) = l.accept().await.unwrap();
                if let Act::Silent = act {
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                    drop(s);
                    return;
                }
                let Ok(mut tls) = acc.accept(s).await else { return };
                let mut buf = [0u8; 4096];
                let n = tls.read(&mut buf).await.unwrap_or(0);
                let _ = tx.send(String::from_utf8_lossy(&buf[..n]).into_owned());
                match act {
                    Act::Respond(head, body) => {
                        let _ = tls.write_all(head.as_bytes()).await;
                        let _ = tls.write_all(&body).await;
                        let _ = tls.shutdown().await;
                    }
                    Act::Stall(head, body) => {
                        let _ = tls.write_all(head.as_bytes()).await;
                        let _ = tls.write_all(&body).await;
                        let _ = tls.flush().await;
                        tokio::time::sleep(Duration::from_secs(3600)).await;
                    }
                    Act::Silent => unreachable!(),
                }
            }
        });
        (port, rxs)
    }

    pub(crate) fn ok(body: impl AsRef<[u8]>) -> Act {
        let body = body.as_ref();
        Act::Respond(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()), body.to_vec())
    }

    /// Временный путь; удаляет файл, `.part` и каталог при выходе из теста.
    pub(crate) struct Tmp(pub(crate) PathBuf);
    impl Tmp {
        pub(crate) fn new(name: &str) -> Self {
            let t = Tmp(std::env::temp_dir().join(format!("awgm-fetch-{}-{name}", std::process::id())));
            t.clean();
            t
        }
        fn clean(&self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_dir_all(&self.0);
            let _ = std::fs::remove_file(part_path(&self.0));
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            self.clean();
        }
    }

    pub(crate) fn fast(roots: rustls::RootCertStore) -> Opts {
        Opts { connect_timeout: Duration::from_millis(300), idle_timeout: Duration::from_millis(300), ..Opts::new(roots) }
    }

    /// Загрузка с пределом `max`, без хода; итог — сколько байт.
    async fn fetch_max(url: &str, out: &Path, opts: &Opts, max: u64) -> Result<u64, FetchError> {
        Ok(download_from(url, out, opts, max, &mut |_, _| Ok(()), &mut String::new()).await?.bytes)
    }

    async fn fetch_with(url: &str, out: &Path, opts: &Opts) -> Result<u64, FetchError> {
        fetch_max(url, out, opts, 1 << 20).await
    }

    #[tokio::test]
    async fn fetch_user_agent_has_no_version() {
        let p = pki(Validity::Ok);
        let (port, rx) = serve_once(p.server, ok("x")).await;
        let out = Tmp::new("ua");
        fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots)).await.unwrap();
        let req = rx.await.unwrap().to_ascii_lowercase();
        assert!(req.contains("user-agent: awgm-fetch\r\n"), "{req}");
    }

    #[test]
    fn resolve_location_forms() {
        let base: hyper::Uri = "https://h:8443/a/b/c?q=1".parse().unwrap();
        let r = |l: &str| resolve(&base, l).map(|u| u.to_string());
        for (loc, want) in [
            ("https://x/y", "https://x/y"),
            ("https://x/y#f", "https://x/y"),
            ("//x:1/y", "https://x:1/y"),
            ("//x:1/y#f", "https://x:1/y"),
            ("/y?k=1", "https://h:8443/y?k=1"),
            ("y", "https://h:8443/a/b/y"),
            ("y/z", "https://h:8443/a/b/y/z"),
            ("y#f", "https://h:8443/a/b/y"),
            ("?k=2", "https://h:8443/a/b/c?k=2"),
            ("#f", "https://h:8443/a/b/c?q=1"),
            ("../x", "https://h:8443/a/x"),
            ("./x", "https://h:8443/a/b/x"),
            ("../../../x", "https://h:8443/x"),
            ("/a/./b/../c", "https://h:8443/a/c"),
            ("..", "https://h:8443/a/"),
            ("y?u=https://z/", "https://h:8443/a/b/y?u=https://z/"),
            ("?u=https://z/", "https://h:8443/a/b/c?u=https://z/"),
        ] {
            assert_eq!(r(loc).unwrap(), want, "{loc}");
        }
        let root: hyper::Uri = "https://h".parse().unwrap();
        assert_eq!(resolve(&root, "y").unwrap().to_string(), "https://h/y");
        assert_eq!(resolve(&root, "?k").unwrap().to_string(), "https://h/?k");
        assert!(matches!(r(""), Err(FetchError::InvalidUrl)));
        for loc in ["http://x/y", "ftp://x/y", "mailto:x", "javascript:alert(1)"] {
            assert!(matches!(r(loc), Err(FetchError::Scheme)), "{loc}: {:?}", r(loc));
        }
    }

    #[tokio::test]
    async fn fetch_follows_relative_redirects() {
        let p = pki(Validity::Ok);
        let redir = |l: &str| Act::Respond(format!("HTTP/1.1 302 Found\r\nLocation: {l}\r\nContent-Length: 0\r\n\r\n"), vec![]);
        // `/путь` — на тот же узел: второе соединение к тому же серверу.
        let (a, rx) = serve_seq(p.server.clone(), vec![redir("/g/h"), ok("same")]).await;
        let out = Tmp::new("rel-path");
        let n = fetch_with(&format!("https://localhost:{a}/f"), &out.0, &Opts::new(p.roots.clone())).await.unwrap();
        assert_eq!((n, std::fs::read(&out.0).unwrap()), (4, b"same".to_vec()));
        let second = rx.into_iter().nth(1).unwrap().await.unwrap();
        assert!(second.starts_with("GET /g/h HTTP/1.1"), "{second}");
        // `//узел` — на другой узел, схема https.
        let (b, _) = serve_once(p.server.clone(), ok("other")).await;
        let (a, _) = serve_once(p.server.clone(), redir(&format!("//localhost:{b}/g"))).await;
        let out = Tmp::new("rel-host");
        fetch_with(&format!("https://localhost:{a}/f"), &out.0, &Opts::new(p.roots.clone())).await.unwrap();
        assert_eq!(std::fs::read(&out.0).unwrap(), b"other");
        // http по-прежнему запрещён, и в абсолютной, и в относительной форме не обойти.
        let (a, _) = serve_once(p.server, redir("http://localhost:1/g")).await;
        let r = fetch_with(&format!("https://localhost:{a}/f"), &out.0, &Opts::new(p.roots)).await;
        assert!(matches!(r, Err(FetchError::Scheme)), "{r:?}");
    }

    #[tokio::test]
    async fn fetch_rejects_declared_size_before_creating_file() {
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, ok("hello")).await;
        // Каталога нет: создание файла дало бы Fs, а не TooLarge.
        let out = std::env::temp_dir().join(format!("awgm-fetch-nodir-{}/a", std::process::id()));
        let r = fetch_max(&format!("https://localhost:{port}/f"), &out, &Opts::new(p.roots), 3).await;
        assert!(matches!(r, Err(FetchError::TooLarge)), "{r:?}");
    }

    #[tokio::test]
    async fn write_body_reports_enospc_of_last_write() {
        // /dev/full: каждая запись — ENOSPC, но write_all у tokio этого не видит, пока не flush.
        let mut f = tokio::fs::OpenOptions::new().write(true).open("/dev/full").await.unwrap();
        let body = http_body_util::Full::new(hyper::body::Bytes::from(vec![7u8; 5000]));
        let r = write_body(body, &mut f, Duration::from_secs(5), 1 << 20, 5000, Sum::default(), &mut |_, _| Ok(())).await;
        assert!(matches!(&r, Err(FetchError::Fs(e)) if e.raw_os_error() == Some(libc::ENOSPC)), "{:?}", r.err());
    }

    #[test]
    fn part_name_appends_suffix() {
        assert_eq!(part_path(Path::new("/a/m.tar.zst")), Path::new("/a/m.tar.zst.part"));
        assert_eq!(part_path(Path::new("/a/m.tar.gz")), Path::new("/a/m.tar.gz.part"));
        assert_eq!(part_path(Path::new("/a/x.part")), Path::new("/a/x.part.part"));
    }

    #[tokio::test]
    async fn fetch_ok_with_trusted_root() {
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, ok("hello")).await;
        let out = Tmp::new("ok.tar.zst");
        let n = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots)).await.unwrap();
        assert_eq!(n, 5);
        assert_eq!(std::fs::read(&out.0).unwrap(), b"hello");
        assert!(!part_path(&out.0).exists());
    }

    #[tokio::test]
    async fn fetch_sends_host_with_port() {
        let p = pki(Validity::Ok);
        let (port, rx) = serve_once(p.server, ok("x")).await;
        let out = Tmp::new("host");
        fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots)).await.unwrap();
        let req = rx.await.unwrap().to_ascii_lowercase();
        assert!(req.contains(&format!("host: localhost:{port}\r\n")), "{req}");
    }

    #[tokio::test]
    async fn fetch_rejects_self_signed() {
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, ok("hello")).await;
        let out = Tmp::new("selfsigned");
        let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::web()).await;
        assert!(matches!(r, Err(FetchError::Cert(_))), "{r:?}");
        assert!(!out.0.exists());
    }

    #[tokio::test]
    async fn fetch_failure_keeps_existing_files() {
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, ok("hello")).await;
        let out = Tmp::new("keep");
        std::fs::write(&out.0, "old").unwrap();
        std::fs::write(part_path(&out.0), "foreign").unwrap();
        let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::web()).await;
        assert!(matches!(r, Err(FetchError::Cert(_))), "{r:?}");
        assert_eq!(std::fs::read_to_string(&out.0).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(part_path(&out.0)).unwrap(), "foreign");
    }

    #[tokio::test]
    async fn fetch_rejects_expired() {
        let p = pki(Validity::Expired);
        let (port, _) = serve_once(p.server, ok("hello")).await;
        let out = Tmp::new("expired");
        let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots)).await;
        assert!(matches!(&r, Err(FetchError::Cert(m)) if m.contains("expired")), "{r:?}");
        assert!(!out.0.exists());
    }

    #[tokio::test]
    async fn fetch_rejects_not_yet_valid() {
        let p = pki(Validity::NotYet);
        let (port, _) = serve_once(p.server, ok("hello")).await;
        let out = Tmp::new("notyet");
        let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots)).await;
        assert!(matches!(&r, Err(FetchError::Cert(m)) if m.contains("not valid yet")), "{r:?}");
        assert!(!out.0.exists());
    }

    #[tokio::test]
    async fn fetch_no_partial_file() {
        let p = pki(Validity::Ok);
        let act = Act::Respond("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".into(), vec![b'x'; 500]);
        let (port, _) = serve_once(p.server, act).await;
        let out = Tmp::new("partial");
        let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots)).await;
        assert!(r.is_err());
        assert!(!out.0.exists());
        assert!(!part_path(&out.0).exists());
    }

    #[tokio::test]
    async fn fetch_times_out_on_silent_server() {
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, Act::Silent).await;
        let out = Tmp::new("silent");
        let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &fast(p.roots)).await;
        assert!(matches!(r, Err(FetchError::Timeout)), "{r:?}");
        assert!(!out.0.exists());
    }

    #[tokio::test]
    async fn fetch_times_out_mid_body() {
        let p = pki(Validity::Ok);
        let act = Act::Stall("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".into(), vec![b'x'; 10]);
        let (port, _) = serve_once(p.server, act).await;
        let out = Tmp::new("stall");
        let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &fast(p.roots)).await;
        assert!(matches!(r, Err(FetchError::Timeout)), "{r:?}");
        assert!(!out.0.exists());
        assert!(!part_path(&out.0).exists());
    }

    #[tokio::test]
    async fn fetch_rejects_too_large() {
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, ok("hello")).await;
        let out = Tmp::new("large");
        let r = fetch_max(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots), 3).await;
        assert!(matches!(r, Err(FetchError::TooLarge)), "{r:?}");
        assert!(!out.0.exists());
    }

    #[tokio::test]
    async fn fetch_rejects_too_large_without_length() {
        let p = pki(Validity::Ok);
        // Без Content-Length: предел держит проверка на потоке.
        let act = Act::Respond("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".into(), b"hello".to_vec());
        let (port, _) = serve_once(p.server, act).await;
        let out = Tmp::new("large-nolen");
        let r = fetch_max(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots), 3).await;
        assert!(matches!(r, Err(FetchError::TooLarge)), "{r:?}");
        assert!(!out.0.exists() && !part_path(&out.0).exists());
    }

    #[tokio::test]
    async fn fetch_follows_https_redirect() {
        let p = pki(Validity::Ok);
        let (b, _) = serve_once(p.server.clone(), ok("final")).await;
        let to_b = format!("HTTP/1.1 302 Found\r\nLocation: https://localhost:{b}/g\r\nContent-Length: 0\r\n\r\n");
        let (a, _) = serve_once(p.server, Act::Respond(to_b, vec![])).await;
        let out = Tmp::new("redirect");
        let n = fetch_with(&format!("https://localhost:{a}/f"), &out.0, &Opts::new(p.roots)).await.unwrap();
        assert_eq!(n, 5);
        assert_eq!(std::fs::read(&out.0).unwrap(), b"final");
    }

    #[tokio::test]
    async fn fetch_refuses_redirect_to_http() {
        let p = pki(Validity::Ok);
        let to_http = "HTTP/1.1 302 Found\r\nLocation: http://localhost:1/g\r\nContent-Length: 0\r\n\r\n".to_string();
        let (a, _) = serve_once(p.server, Act::Respond(to_http, vec![])).await;
        let out = Tmp::new("redir-http");
        let r = fetch_with(&format!("https://localhost:{a}/f"), &out.0, &Opts::new(p.roots)).await;
        assert!(matches!(r, Err(FetchError::Scheme)), "{r:?}");
    }

    #[tokio::test]
    async fn fetch_limits_redirects() {
        let p = pki(Validity::Ok);
        let to_self = "HTTP/1.1 302 Found\r\nLocation: https://localhost:1/g\r\nContent-Length: 0\r\n\r\n".to_string();
        let (a, _) = serve_once(p.server, Act::Respond(to_self, vec![])).await;
        let out = Tmp::new("redir-limit");
        let opts = Opts { max_redirects: 0, ..Opts::new(p.roots) };
        let r = fetch_with(&format!("https://localhost:{a}/f"), &out.0, &opts).await;
        assert!(matches!(r, Err(FetchError::TooManyRedirects)), "{r:?}");
    }

    #[tokio::test]
    async fn fetch_rejects_http_status() {
        let p = pki(Validity::Ok);
        let act = Act::Respond("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".into(), vec![]);
        let (port, _) = serve_once(p.server, act).await;
        let out = Tmp::new("404");
        let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots)).await;
        assert!(matches!(r, Err(FetchError::Http(404))), "{r:?}");
        assert!(!out.0.exists());
    }

    #[tokio::test]
    async fn fetch_rejects_http_scheme() {
        let r = fetch_with("http://example.com/", &Tmp::new("scheme").0, &Opts::web()).await;
        assert!(matches!(r, Err(FetchError::Scheme)), "{r:?}");
    }

    #[tokio::test]
    async fn fetch_rejects_invalid_url() {
        for u in ["not a url", "https://", "https:///path", "https://localhost:99999/f", "https://u:p@localhost:1/f"] {
            let r = fetch_with(u, &Tmp::new("badurl").0, &Opts::web()).await;
            assert!(matches!(r, Err(FetchError::InvalidUrl)), "{u}: {r:?}");
        }
    }
}
