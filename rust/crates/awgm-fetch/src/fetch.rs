use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use http_body_util::BodyExt;
use sha2::{Digest, Sha256};
use hyper_util::rt::TokioIo;
use tokio::io::AsyncWriteExt;
use tokio::time::timeout;

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("invalid url")]
    InvalidUrl,
    #[error("only https:// is allowed")]
    Scheme,
    #[error("tls: {0}")]
    Tls(String),
    #[error("http status {0}")]
    Http(u16),
    #[error("timeout")]
    Timeout,
    #[error("body larger than limit")]
    TooLarge,
    #[error("too many redirects")]
    TooManyRedirects,
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

pub(crate) struct Opts {
    pub roots: rustls::RootCertStore,
    /// TCP + TLS-рукопожатие + заголовки ответа.
    pub connect_timeout: Duration,
    /// Тишина между кусками тела.
    pub idle_timeout: Duration,
    /// /tmp на роутере — это RAM.
    pub max_bytes: u64,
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
            connect_timeout: Duration::from_secs(15),
            idle_timeout: Duration::from_secs(30),
            max_bytes: 64 << 20,
            max_redirects: 5,
        }
    }
}

/// Скачивает `url` (только https, проверка по webpki-roots) в `out` атомарно.
pub async fn fetch(url: &str, out: &Path) -> Result<u64, FetchError> {
    fetch_with(url, out, &Opts::web()).await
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

pub(crate) async fn fetch_with(url: &str, out: &Path, opts: &Opts) -> Result<u64, FetchError> {
    Ok(download(url, out, opts, opts.max_bytes, &mut |_, _| {}).await?.bytes)
}

/// Как `fetch_with`: sha256 считается по ходу записи, предел тела — `max`,
/// `on(сделано, Content-Length или 0)` вызывается на каждом куске.
pub(crate) async fn download(
    url: &str,
    out: &Path,
    opts: &Opts,
    max: u64,
    on: &mut dyn FnMut(u64, u64),
) -> Result<Got, FetchError> {
    let mut uri = parse(url)?;
    let mut redirects = 0u8;
    let resp = loop {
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
        uri = parse(loc)?;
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

fn parse(url: &str) -> Result<hyper::Uri, FetchError> {
    let uri: hyper::Uri = url.parse().map_err(|_| FetchError::InvalidUrl)?;
    match uri.scheme_str() {
        Some("https") => {}
        Some(_) => return Err(FetchError::Scheme),
        None => return Err(FetchError::InvalidUrl),
    }
    match uri.host() {
        Some(h) if !h.is_empty() => Ok(uri),
        _ => Err(FetchError::InvalidUrl),
    }
}

async fn request(uri: &hyper::Uri, opts: &Opts) -> Result<hyper::Response<hyper::body::Incoming>, FetchError> {
    let host = uri.host().ok_or(FetchError::InvalidUrl)?;
    let port = uri.port_u16().unwrap_or(443);
    let path = uri.path_and_query().map_or("/", |p| p.as_str());
    // RFC 9110 §7.2: порт в Host, если он не порт схемы по умолчанию.
    let host_hdr = if port == 443 { host.to_owned() } else { format!("{host}:{port}") };

    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| FetchError::Tls(e.to_string()))?
        .with_root_certificates(opts.roots.clone())
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(|_| FetchError::InvalidUrl)?;
    let tcp = tokio::net::TcpStream::connect((host, port)).await?;
    // Ошибка рукопожатия (недоверенный/просроченный сертификат) приходит как io::Error.
    let tls = tokio_rustls::TlsConnector::from(Arc::new(cfg))
        .connect(name, tcp)
        .await
        .map_err(|e| FetchError::Tls(e.to_string()))?;

    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
        .await
        .map_err(io_err)?;
    tokio::spawn(conn);
    let req = hyper::Request::get(path)
        .header(hyper::header::HOST, host_hdr)
        .header(hyper::header::USER_AGENT, concat!("awgm-fetch/", env!("CARGO_PKG_VERSION")))
        .body(http_body_util::Empty::<hyper::body::Bytes>::new())
        .map_err(io_err)?;
    Ok(sender.send_request(req).await.map_err(io_err)?)
}

async fn save(
    mut body: hyper::body::Incoming,
    part: &Path,
    opts: &Opts,
    max: u64,
    total: u64,
    on: &mut dyn FnMut(u64, u64),
) -> Result<Got, FetchError> {
    let mut file = tokio::fs::File::create(part).await?;
    let mut n = 0u64;
    let mut sha = Sha256::new();
    // Обрыв до Content-Length hyper отдаёт ошибкой кадра — файл не доходит до rename.
    while let Some(frame) = timeout(opts.idle_timeout, body.frame()).await.map_err(|_| FetchError::Timeout)? {
        if let Ok(data) = frame.map_err(io_err)?.into_data() {
            n += data.len() as u64;
            if n > max {
                return Err(FetchError::TooLarge);
            }
            sha.update(&data);
            file.write_all(&data).await?;
            on(n, total);
        }
    }
    file.sync_all().await?;
    Ok(Got { bytes: n, sha256: hex(&sha.finalize()) })
}

/// rename + fsync каталога: на флеше переименование иначе может не пережить
/// отключение питания.
async fn rename_durable(from: &Path, to: &Path) -> Result<(), FetchError> {
    tokio::fs::rename(from, to).await?;
    let dir = to.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    tokio::fs::File::open(dir).await?.sync_all().await?;
    Ok(())
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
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
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let acc = tokio_rustls::TlsAcceptor::from(Arc::new(server));
        tokio::spawn(async move {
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
        });
        (port, rx)
    }

    pub(crate) fn ok(body: &str) -> Act {
        Act::Respond(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()), body.as_bytes().to_vec())
    }

    /// Временный путь; удаляет файл и `.part` при выходе из теста.
    pub(crate) struct Tmp(pub(crate) PathBuf);
    impl Tmp {
        pub(crate) fn new(name: &str) -> Self {
            let t = Tmp(std::env::temp_dir().join(format!("awgm-fetch-{}-{name}", std::process::id())));
            t.clean();
            t
        }
        fn clean(&self) {
            let _ = std::fs::remove_file(&self.0);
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
        let r = fetch(&format!("https://localhost:{port}/f"), &out.0).await;
        assert!(matches!(r, Err(FetchError::Tls(_))), "{r:?}");
        assert!(!out.0.exists());
    }

    #[tokio::test]
    async fn fetch_failure_keeps_existing_files() {
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, ok("hello")).await;
        let out = Tmp::new("keep");
        std::fs::write(&out.0, "old").unwrap();
        std::fs::write(part_path(&out.0), "foreign").unwrap();
        let r = fetch(&format!("https://localhost:{port}/f"), &out.0).await;
        assert!(matches!(r, Err(FetchError::Tls(_))), "{r:?}");
        assert_eq!(std::fs::read_to_string(&out.0).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(part_path(&out.0)).unwrap(), "foreign");
    }

    #[tokio::test]
    async fn fetch_rejects_expired() {
        let p = pki(Validity::Expired);
        let (port, _) = serve_once(p.server, ok("hello")).await;
        let out = Tmp::new("expired");
        let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots)).await;
        assert!(matches!(&r, Err(FetchError::Tls(m)) if m.contains("expired")), "{r:?}");
        assert!(!out.0.exists());
    }

    #[tokio::test]
    async fn fetch_rejects_not_yet_valid() {
        let p = pki(Validity::NotYet);
        let (port, _) = serve_once(p.server, ok("hello")).await;
        let out = Tmp::new("notyet");
        let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots)).await;
        assert!(matches!(&r, Err(FetchError::Tls(m)) if m.contains("not valid yet")), "{r:?}");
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
        let opts = Opts { max_bytes: 3, ..Opts::new(p.roots) };
        let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &opts).await;
        assert!(matches!(r, Err(FetchError::TooLarge)), "{r:?}");
        assert!(!out.0.exists());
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
        let r = fetch("http://example.com/", &Tmp::new("scheme").0).await;
        assert!(matches!(r, Err(FetchError::Scheme)), "{r:?}");
    }

    #[tokio::test]
    async fn fetch_rejects_invalid_url() {
        for u in ["not a url", "https://", "https:///path"] {
            let r = fetch(u, &Tmp::new("badurl").0).await;
            assert!(matches!(r, Err(FetchError::InvalidUrl)), "{u}: {r:?}");
        }
    }
}
