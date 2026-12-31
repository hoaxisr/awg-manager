//! Заготовки тестов: CA и лист, сервер TLS по сценарию, временный путь.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rcgen::{CertificateParams, KeyPair};
use rustls::pki_types::CertificateDer;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub(crate) struct Pki {
    pub(crate) roots: rustls::RootCertStore,
    pub(crate) server: rustls::ServerConfig,
    /// Сертификат узла.
    pub(crate) cert: CertificateDer<'static>,
}

pub(crate) enum Validity {
    Ok,
    Expired,
    NotYet,
}

/// CA + leaf для "localhost".
pub(crate) fn pki(v: Validity) -> Pki {
    pki_named("localhost", v)
}

pub(crate) fn pki_named(host: &str, v: Validity) -> Pki {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let leaf_key = KeyPair::generate().unwrap();
    let mut leaf_params = CertificateParams::new(vec![host.into()]).unwrap();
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
    let cert = leaf.der().clone();
    Pki { roots, server: server(&cert, &leaf_key, rustls::ALL_VERSIONS), cert }
}

/// Самоподписанный: `ca` — с пометкой CA, как у `openssl req -x509`. Корни чужие.
pub(crate) fn self_signed(host: &str, ca: bool) -> Pki {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(vec![host.into()]).unwrap();
    // Имя по умолчанию у rcgen одно на всех: издателем сошёл бы корень теста.
    params.distinguished_name.push(rcgen::DnType::CommonName, host);
    if ca {
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    }
    let cert = params.self_signed(&key).unwrap().der().clone();
    Pki { roots: pki(Validity::Ok).roots, server: server(&cert, &key, rustls::ALL_VERSIONS), cert }
}

/// Сервер с сертификатом `cert`; ключ может быть и не от него.
pub(crate) fn server(cert: &CertificateDer<'static>, key: &KeyPair, versions: &[&'static rustls::SupportedProtocolVersion]) -> rustls::ServerConfig {
    let provider = Arc::new(rustls_rustcrypto::provider());
    let key = provider.key_provider.load_private_key(rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into())).unwrap();
    rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(rustls::sign::SingleCertAndKey::from(rustls::sign::CertifiedKey::new(vec![cert.clone()], key))))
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

pub(crate) fn redirect(location: &str) -> Act {
    Act::Respond(format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n"), vec![])
}

pub(crate) fn ok(body: impl AsRef<[u8]>) -> Act {
    let body = body.as_ref();
    Act::Respond(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()), body.to_vec())
}

/// Временный путь; удаляет файл, недокачанное рядом и каталог при выходе из теста.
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
        self.parts().for_each(|p| drop(std::fs::remove_file(p)));
    }
    /// Недокачанное рядом: `<путь>.part` и `<путь>.<сумма>.part`.
    pub(crate) fn parts(&self) -> impl Iterator<Item = PathBuf> + use<> {
        let head = format!("{}.", self.0.file_name().unwrap_or_default().to_string_lossy());
        let dir = std::fs::read_dir(self.0.parent().unwrap_or(&self.0)).into_iter().flatten().flatten();
        dir.filter(move |e| e.file_name().to_str().is_some_and(|n| n.starts_with(&head) && n.ends_with("part"))).map(|e| e.path())
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        self.clean();
    }
}
