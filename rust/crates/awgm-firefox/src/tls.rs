//! Нативный чистый Rust TLS для data-plane Firefox VPN (`rustls` + `rustls-rustcrypto`).
//!
//! В production всегда используется только `webpki-roots` и безопасные версии
//! протокола по умолчанию (TLS 1.3 / TLS 1.2). Дополнительные корневые сертификаты
//! существуют строго под `#[cfg(test)]` для локальных loopback-тестов.

use std::io;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context as TaskContext, Poll};

use anyhow::{Context, Result};
use rustls::crypto::CryptoProvider;
#[cfg(test)]
use rustls::pki_types::CertificateDer;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_rustls::TlsConnector;

static CRYPTO_PROVIDER: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
static ROOT_STORE: OnceLock<Arc<RootCertStore>> = OnceLock::new();

pub const fn crypto_backend_name() -> &'static str {
    "pure-rust (RustCrypto)"
}

fn cpu_has_aes_hw() -> bool {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        std::is_x86_feature_detected!("aes") && std::is_x86_feature_detected!("pclmulqdq")
    }
    #[cfg(target_arch = "aarch64")]
    {
        std::arch::is_aarch64_feature_detected!("aes")
            && std::arch::is_aarch64_feature_detected!("pmull")
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")))]
    {
        false
    }
}

fn order_ffvpn_provider(prov: &mut CryptoProvider) {
    order_ffvpn_provider_with_pref(prov, !cpu_has_aes_hw());
}

fn order_ffvpn_provider_with_pref(prov: &mut CryptoProvider, prefer_chacha: bool) {
    use rustls::{CipherSuite, NamedGroup, SupportedCipherSuite};
    prov.cipher_suites.sort_by_key(|cs| {
        let fallback = if matches!(cs, SupportedCipherSuite::Tls13(_)) {
            3u8
        } else {
            15u8
        };
        if prefer_chacha {
            match cs.suite() {
                CipherSuite::TLS13_CHACHA20_POLY1305_SHA256 => 0,
                CipherSuite::TLS13_AES_128_GCM_SHA256 => 1,
                CipherSuite::TLS13_AES_256_GCM_SHA384 => 2,
                CipherSuite::TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256 => 4,
                CipherSuite::TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256 => 5,
                CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256 => 6,
                CipherSuite::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256 => 7,
                CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384 => 8,
                CipherSuite::TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384 => 9,
                _ => fallback,
            }
        } else {
            match cs.suite() {
                CipherSuite::TLS13_AES_128_GCM_SHA256 => 0,
                CipherSuite::TLS13_AES_256_GCM_SHA384 => 1,
                CipherSuite::TLS13_CHACHA20_POLY1305_SHA256 => 2,
                CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256 => 4,
                CipherSuite::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256 => 5,
                CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384 => 6,
                CipherSuite::TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384 => 7,
                CipherSuite::TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256 => 8,
                CipherSuite::TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256 => 9,
                _ => fallback,
            }
        }
    });
    prov.kx_groups.sort_by_key(|g| match g.name() {
        NamedGroup::X25519MLKEM768 => 0u8,
        NamedGroup::X25519 => 1,
        NamedGroup::secp256r1 => 2,
        NamedGroup::secp384r1 => 3,
        _ => 4,
    });
}

pub fn crypto_provider() -> Arc<CryptoProvider> {
    Arc::clone(CRYPTO_PROVIDER.get_or_init(|| {
        let mut prov = rustls_rustcrypto::provider();
        order_ffvpn_provider(&mut prov);
        Arc::new(prov)
    }))
}

pub fn default_root_store() -> Arc<RootCertStore> {
    Arc::clone(ROOT_STORE.get_or_init(|| {
        let mut store = RootCertStore::empty();
        store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Arc::new(store)
    }))
}

#[cfg(not(test))]
pub fn build_tls_connector(alpn: &[&[u8]]) -> Result<TlsConnector> {
    build_tls_connector_with_roots(alpn, default_root_store())
}

#[cfg(test)]
pub fn build_tls_connector(
    alpn: &[&[u8]],
    extra_roots: Option<&[CertificateDer<'static>]>,
) -> Result<TlsConnector> {
    let roots = match extra_roots {
        Some(certs) if !certs.is_empty() => {
            let mut store = (*default_root_store()).clone();
            for cert in certs {
                store.add(cert.clone()).context("add custom root CA cert")?;
            }
            Arc::new(store)
        }
        _ => default_root_store(),
    };
    build_tls_connector_with_roots(alpn, roots)
}

fn build_tls_connector_with_roots(
    alpn: &[&[u8]],
    roots: Arc<RootCertStore>,
) -> Result<TlsConnector> {
    let mut cfg = ClientConfig::builder_with_provider(crypto_provider())
        .with_safe_default_protocol_versions()
        .context("configure TLS protocol versions")?
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    Ok(TlsConnector::from(Arc::new(cfg)))
}

pub fn server_name(host: &str) -> Result<ServerName<'static>> {
    ServerName::try_from(host.to_string())
        .map_err(|e| anyhow::anyhow!("invalid TLS server name '{host}': {e}"))
}

/// Опциональная фрагментация начальной записи TLS ClientHello по TCP-сегментам.
/// После отправки первой записи рукопожатия работает прозрачно без буферизации.
pub struct MaybeFragmentedStream<S> {
    inner: S,
    enabled: bool,
    done: bool,
    pending: Vec<u8>,
    pending_pos: usize,
    chunk_limit: usize,
}

impl<S> MaybeFragmentedStream<S> {
    pub fn new(inner: S, enabled: bool) -> Self {
        Self {
            inner,
            enabled,
            done: !enabled,
            pending: Vec::new(),
            pending_pos: 0,
            chunk_limit: 5,
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for MaybeFragmentedStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.pending_pos < this.pending.len() {
            match Pin::new(&mut *this).poll_flush(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => {}
            }
        }
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for MaybeFragmentedStream<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if this.done || !this.enabled {
            return Pin::new(&mut this.inner).poll_write(cx, buf);
        }

        while this.pending_pos < this.pending.len() {
            let remaining = this.pending.len() - this.pending_pos;
            let end = this.pending_pos + remaining.min(this.chunk_limit);
            match Pin::new(&mut this.inner).poll_write(cx, &this.pending[this.pending_pos..end]) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "failed to write fragmented ClientHello",
                    )));
                }
                Poll::Ready(Ok(n)) => {
                    this.pending_pos += n;
                    this.chunk_limit = 40;
                }
            }
        }
        if !this.pending.is_empty() {
            this.pending.clear();
            this.pending_pos = 0;
            this.done = true;
            return Pin::new(&mut this.inner).poll_write(cx, buf);
        }

        if buf.len() > 48 && buf[0] == 0x16 && buf[1] == 0x03 {
            match Pin::new(&mut this.inner).poll_write(cx, &buf[..5]) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
                Poll::Ready(Ok(0)) => Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "failed to write TLS record header",
                ))),
                Poll::Ready(Ok(n)) => {
                    this.pending.extend_from_slice(&buf[n..]);
                    this.pending_pos = 0;
                    this.chunk_limit = 40;
                    Poll::Ready(Ok(buf.len()))
                }
            }
        } else {
            this.done = true;
            Pin::new(&mut this.inner).poll_write(cx, buf)
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        while this.pending_pos < this.pending.len() {
            let remaining = this.pending.len() - this.pending_pos;
            let end = this.pending_pos + remaining.min(this.chunk_limit);
            match Pin::new(&mut this.inner).poll_write(cx, &this.pending[this.pending_pos..end]) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "failed to flush fragmented ClientHello",
                    )));
                }
                Poll::Ready(Ok(n)) => {
                    this.pending_pos += n;
                }
            }
        }
        if !this.pending.is_empty() {
            this.pending.clear();
            this.pending_pos = 0;
            this.done = true;
        }
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        match self.as_mut().poll_flush(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
            Poll::Ready(Ok(())) => {}
        }
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
pub(crate) fn generate_test_localhost_cert() -> (
    CertificateDer<'static>,
    rustls::pki_types::PrivateKeyDer<'static>,
) {
    use p256::ecdsa::{DerSignature, SigningKey, signature::Signer};
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn der_len(len: usize, out: &mut Vec<u8>) {
        if len < 0x80 {
            out.push(len as u8);
        } else if len <= 0xff {
            out.push(0x81);
            out.push(len as u8);
        } else {
            out.push(0x82);
            out.push((len >> 8) as u8);
            out.push((len & 0xff) as u8);
        }
    }

    fn der_wrap(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(body.len() + 4);
        out.push(tag);
        der_len(body.len(), &mut out);
        out.extend_from_slice(body);
        out
    }

    fn der_seq(items: &[&[u8]]) -> Vec<u8> {
        let total: usize = items.iter().map(|s| s.len()).sum();
        let mut body = Vec::with_capacity(total);
        for item in items {
            body.extend_from_slice(item);
        }
        der_wrap(0x30, &body)
    }

    fn der_bit_string(bytes: &[u8], unused_bits: u8) -> Vec<u8> {
        let mut body = Vec::with_capacity(bytes.len() + 1);
        body.push(unused_bits);
        body.extend_from_slice(bytes);
        der_wrap(0x03, &body)
    }

    fn der_asn1_time(unix_secs: u64) -> Vec<u8> {
        let days = (unix_secs / 86_400) as i64;
        let sod = unix_secs % 86_400;
        let hour = sod / 3600;
        let min = (sod % 3600) / 60;
        let sec = sod % 60;
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097) as u64;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = (yoe as i64) + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = y + i64::from(m <= 2);
        if (1950..=2049).contains(&year) {
            let s = format!(
                "{:02}{:02}{:02}{:02}{:02}{:02}Z",
                year % 100,
                m,
                d,
                hour,
                min,
                sec
            );
            der_wrap(0x17, s.as_bytes())
        } else {
            let s = format!("{year:04}{m:02}{d:02}{hour:02}{min:02}{sec:02}Z");
            der_wrap(0x18, s.as_bytes())
        }
    }

    const OID_ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
    const OID_ID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
    const OID_PRIME256V1: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
    const OID_CN: &[u8] = &[0x55, 0x04, 0x03];
    const OID_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x0f];
    const OID_SAN: &[u8] = &[0x55, 0x1d, 0x11];
    const OID_EKU: &[u8] = &[0x55, 0x1d, 0x25];
    const OID_SERVER_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];

    let signing_key = loop {
        let mut scalar = [0u8; 32];
        getrandom::fill(&mut scalar).expect("getrandom for test P-256 key");
        if let Ok(k) = SigningKey::from_slice(&scalar) {
            break k;
        }
    };
    let pub_point = signing_key.verifying_key().to_sec1_point(false);

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let not_before = der_asn1_time(now_secs.saturating_sub(300));
    let not_after = der_asn1_time(now_secs.saturating_add(86_400));

    let version = der_wrap(0xa0, &der_wrap(0x02, &[0x02]));
    let mut serial_bytes = [0u8; 8];
    getrandom::fill(&mut serial_bytes).expect("getrandom for test serial");
    serial_bytes[0] = (serial_bytes[0] & 0x7f) | 0x01;
    let serial = der_wrap(0x02, &serial_bytes);

    let sig_alg = der_seq(&[&der_wrap(0x06, OID_ECDSA_SHA256)]);
    let cn_atv = der_seq(&[&der_wrap(0x06, OID_CN), &der_wrap(0x0c, b"localhost")]);
    let rdn = der_wrap(0x31, &cn_atv);
    let name = der_seq(&[&rdn]);
    let validity = der_seq(&[&not_before, &not_after]);

    let ec_alg = der_seq(&[
        &der_wrap(0x06, OID_ID_EC_PUBLIC_KEY),
        &der_wrap(0x06, OID_PRIME256V1),
    ]);
    let spki = der_seq(&[&ec_alg, &der_bit_string(pub_point.as_bytes(), 0)]);

    let bool_true = der_wrap(0x01, &[0xff]);
    let ku_ext = der_seq(&[
        &der_wrap(0x06, OID_KEY_USAGE),
        &bool_true,
        &der_wrap(0x04, &der_bit_string(&[0x80], 7)),
    ]);
    let san_ext = der_seq(&[
        &der_wrap(0x06, OID_SAN),
        &der_wrap(0x04, &der_seq(&[&der_wrap(0x82, b"localhost")])),
    ]);
    let eku_ext = der_seq(&[
        &der_wrap(0x06, OID_EKU),
        &der_wrap(0x04, &der_seq(&[&der_wrap(0x06, OID_SERVER_AUTH)])),
    ]);
    let extensions = der_wrap(0xa3, &der_seq(&[&ku_ext, &san_ext, &eku_ext]));

    let tbs = der_seq(&[
        &version,
        &serial,
        &sig_alg,
        &name,
        &validity,
        &name,
        &spki,
        &extensions,
    ]);
    let sig: DerSignature = signing_key.sign(&tbs);
    let cert_der = der_seq(&[&tbs, &sig_alg, &der_bit_string(sig.as_bytes(), 0)]);

    let raw_key = signing_key.to_bytes();
    let ec_priv = der_seq(&[
        &der_wrap(0x02, &[0x01]),
        &der_wrap(0x04, raw_key.as_slice()),
        &der_wrap(0xa1, &der_bit_string(pub_point.as_bytes(), 0)),
    ]);
    let pkcs8 = der_seq(&[&der_wrap(0x02, &[0x00]), &ec_alg, &der_wrap(0x04, &ec_priv)]);

    (
        CertificateDer::from(cert_der),
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pkcs8)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    struct RecordingWriter {
        writes: Vec<Vec<u8>>,
    }

    impl AsyncWrite for RecordingWriter {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _cx: &mut TaskContext<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.writes.push(buf.to_vec());
            Poll::Ready(Ok(buf.len()))
        }
        fn poll_flush(self: Pin<&mut Self>, _cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn fragmented_stream_splits_client_hello_losslessly() {
        let mut payload = vec![0x16, 0x03, 0x01, 0x00, 0x60];
        payload.extend((0u8..96).collect::<Vec<u8>>());

        let rec = RecordingWriter { writes: Vec::new() };
        let mut s = MaybeFragmentedStream::new(rec, true);
        s.write_all(&payload).await.unwrap();
        s.flush().await.unwrap();

        assert!(s.inner.writes.len() >= 3);
        assert_eq!(s.inner.writes[0].len(), 5);
        let reassembled: Vec<u8> = s.inner.writes.into_iter().flatten().collect();
        assert_eq!(reassembled, payload);
    }

    #[test]
    fn order_ffvpn_provider_ranks_suites_and_kx_groups_for_both_hw_modes() {
        use rustls::{CipherSuite, NamedGroup, SupportedCipherSuite};

        let mut chacha_prov = rustls_rustcrypto::provider();
        order_ffvpn_provider_with_pref(&mut chacha_prov, true);
        assert_eq!(
            chacha_prov.cipher_suites[0].suite(),
            CipherSuite::TLS13_CHACHA20_POLY1305_SHA256
        );
        let first_tls12 = chacha_prov
            .cipher_suites
            .iter()
            .position(|cs| matches!(cs, SupportedCipherSuite::Tls12(_)));
        let last_tls13 = chacha_prov
            .cipher_suites
            .iter()
            .rposition(|cs| matches!(cs, SupportedCipherSuite::Tls13(_)));
        if let (Some(l13), Some(f12)) = (last_tls13, first_tls12) {
            assert!(l13 < f12, "all TLS 1.3 suites must precede TLS 1.2 suites");
        }

        let mut aes_prov = rustls_rustcrypto::provider();
        order_ffvpn_provider_with_pref(&mut aes_prov, false);
        assert_eq!(
            aes_prov.cipher_suites[0].suite(),
            CipherSuite::TLS13_AES_128_GCM_SHA256
        );

        let pos_x = aes_prov
            .kx_groups
            .iter()
            .position(|g| g.name() == NamedGroup::X25519)
            .expect("X25519 must be present");
        if let Some(pos_p384) = aes_prov
            .kx_groups
            .iter()
            .position(|g| g.name() == NamedGroup::secp384r1)
        {
            assert!(pos_x < pos_p384, "X25519 must precede secp384r1");
        }
    }
}
