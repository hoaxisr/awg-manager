use std::path::Path;
use std::sync::Arc;

use http_body_util::BodyExt;
use hyper_util::rt::TokioIo;
use tokio::io::AsyncWriteExt;

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("only https:// is allowed")]
    Scheme,
    #[error("tls: {0}")]
    Tls(String),
    #[error("http status {0}")]
    Http(u16),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// Скачивает `url` (только https, проверка по webpki-roots) в `out` атомарно.
pub async fn fetch(url: &str, out: &Path) -> Result<u64, FetchError> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    fetch_with_roots(url, out, roots).await
}

pub(crate) async fn fetch_with_roots(
    url: &str,
    out: &Path,
    roots: rustls::RootCertStore,
) -> Result<u64, FetchError> {
    let part = out.with_extension("part");
    let r = download(url, &part, roots).await;
    match r {
        Ok(n) => {
            tokio::fs::rename(&part, out).await?;
            Ok(n)
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(&part).await;
            Err(e)
        }
    }
}

async fn download(url: &str, part: &Path, roots: rustls::RootCertStore) -> Result<u64, FetchError> {
    let uri: hyper::Uri = url.parse().map_err(|_| FetchError::Scheme)?;
    if uri.scheme_str() != Some("https") {
        return Err(FetchError::Scheme);
    }
    let host = uri.host().ok_or(FetchError::Scheme)?.to_owned();
    let port = uri.port_u16().unwrap_or(443);
    let path = uri.path_and_query().map_or("/", |p| p.as_str()).to_owned();

    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| FetchError::Tls(e.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from(host.clone()).map_err(|_| FetchError::Scheme)?;
    let tcp = tokio::net::TcpStream::connect((host.as_str(), port)).await?;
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
        .header(hyper::header::HOST, host)
        .header(hyper::header::USER_AGENT, concat!("awgm-core/", env!("CARGO_PKG_VERSION")))
        .body(http_body_util::Empty::<hyper::body::Bytes>::new())
        .map_err(io_err)?;
    let resp = sender.send_request(req).await.map_err(io_err)?;
    if !resp.status().is_success() {
        return Err(FetchError::Http(resp.status().as_u16()));
    }

    let mut file = tokio::fs::File::create(part).await?;
    let mut body = resp.into_body();
    let mut n = 0u64;
    // Обрыв до Content-Length hyper отдаёт ошибкой кадра — файл не доходит до rename.
    while let Some(frame) = body.frame().await {
        if let Ok(data) = frame.map_err(io_err)?.into_data() {
            file.write_all(&data).await?;
            n += data.len() as u64;
        }
    }
    file.sync_all().await?;
    Ok(n)
}

fn io_err(e: impl std::error::Error + Send + Sync + 'static) -> std::io::Error {
    std::io::Error::other(e)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{CertificateParams, KeyPair};
    use std::sync::Arc;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    struct Pki {
        roots: rustls::RootCertStore,
        server: rustls::ServerConfig,
    }

    /// CA + leaf для "localhost"; `expired` — у leaf срок истёк.
    fn pki(expired: bool) -> Pki {
        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let leaf_key = KeyPair::generate().unwrap();
        let mut leaf_params = CertificateParams::new(vec!["localhost".into()]).unwrap();
        if expired {
            leaf_params.not_before = time::OffsetDateTime::now_utc() - time::Duration::days(30);
            leaf_params.not_after = time::OffsetDateTime::now_utc() - time::Duration::days(1);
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

    /// Один запрос: отдаёт `head` + `body` и закрывает соединение.
    async fn serve_once(server: rustls::ServerConfig, head: &'static str, body: Vec<u8>) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let acc = tokio_rustls::TlsAcceptor::from(Arc::new(server));
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let Ok(mut tls) = acc.accept(s).await else { return };
            let mut buf = [0u8; 4096];
            let _ = tokio::io::AsyncReadExt::read(&mut tls, &mut buf).await;
            let _ = tls.write_all(head.as_bytes()).await;
            let _ = tls.write_all(&body).await;
            let _ = tls.shutdown().await;
        });
        port
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("awgm-fetch-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&d);
        d
    }

    #[tokio::test]
    async fn fetch_ok_with_trusted_root() {
        let p = pki(false);
        let port = serve_once(p.server, "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n", b"hello".to_vec()).await;
        let out = tmp("ok");
        let n = fetch_with_roots(&format!("https://localhost:{port}/f"), &out, p.roots).await.unwrap();
        assert_eq!(n, 5);
        assert_eq!(std::fs::read(&out).unwrap(), b"hello");
    }

    #[tokio::test]
    async fn fetch_rejects_self_signed() {
        let p = pki(false);
        let port = serve_once(p.server, "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n", b"hello".to_vec()).await;
        let out = tmp("selfsigned");
        let r = fetch(&format!("https://localhost:{port}/f"), &out).await;
        assert!(matches!(r, Err(FetchError::Tls(_))), "{r:?}");
        assert!(!out.exists());
    }

    #[tokio::test]
    async fn fetch_rejects_expired() {
        let p = pki(true);
        let port = serve_once(p.server, "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n", b"hello".to_vec()).await;
        let out = tmp("expired");
        let r = fetch_with_roots(&format!("https://localhost:{port}/f"), &out, p.roots).await;
        assert!(matches!(r, Err(FetchError::Tls(_))), "{r:?}");
        assert!(!out.exists());
    }

    #[tokio::test]
    async fn fetch_no_partial_file() {
        let p = pki(false);
        let port = serve_once(p.server, "HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n", vec![b'x'; 500]).await;
        let out = tmp("partial");
        let r = fetch_with_roots(&format!("https://localhost:{port}/f"), &out, p.roots).await;
        assert!(r.is_err());
        assert!(!out.exists());
        assert!(!out.with_extension("part").exists());
    }

    #[tokio::test]
    async fn fetch_rejects_http_status() {
        let p = pki(false);
        let port = serve_once(p.server, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n", vec![]).await;
        let out = tmp("404");
        let r = fetch_with_roots(&format!("https://localhost:{port}/f"), &out, p.roots).await;
        assert!(matches!(r, Err(FetchError::Http(404))), "{r:?}");
        assert!(!out.exists());
    }

    #[tokio::test]
    async fn fetch_rejects_http_scheme() {
        let r = fetch("http://example.com/", &tmp("scheme")).await;
        assert!(matches!(r, Err(FetchError::Scheme)), "{r:?}");
    }
}
