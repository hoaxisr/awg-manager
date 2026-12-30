//! Проверка сертификата панели: корневые или отпечаток, подтверждённый человеком.

use std::sync::{Arc, Mutex};

use awgm_proto::fetch::phobos::{CertReason, CertRefusal};
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, Error, RootCertStore, SignatureScheme};

use crate::fetch::Sum;

/// Подпись рукопожатия проверяется всегда, и с отпечатком: иначе чужой сертификат, он открыт всем, предъявил бы
/// и тот, у кого нет его ключа.
#[derive(Debug)]
pub(super) struct Verifier {
    web: Arc<WebPkiServerVerifier>,
    pin: Option<String>,
    refused: Mutex<Option<CertRefusal>>,
}

impl Verifier {
    pub(super) fn new(roots: RootCertStore, provider: Arc<CryptoProvider>, pin: Option<String>) -> Result<Self, String> {
        let web = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider).build().map_err(|e| e.to_string())?;
        Ok(Verifier { web, pin, refused: Mutex::new(None) })
    }

    /// Отвергнутый сертификат узла.
    pub(super) fn refused(&self) -> Option<CertRefusal> {
        self.refused.lock().unwrap().clone()
    }
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(&self, cert: &CertificateDer<'_>, chain: &[CertificateDer<'_>], name: &ServerName<'_>, ocsp: &[u8], now: UnixTime) -> Result<ServerCertVerified, Error> {
        let mut sum = Sum::default();
        sum.add(cert);
        let sha256 = sum.got().sha256;
        if self.pin.as_ref() == Some(&sha256) {
            return Ok(ServerCertVerified::assertion());
        }
        let e = match self.web.verify_server_cert(cert, chain, name, ocsp, now) {
            Ok(ok) if self.pin.is_none() => return Ok(ok),
            Err(Error::InvalidCertificate(e)) => e,
            // Годный по корневым, но не тот, что подтвердил человек, — тоже отказ.
            _ => CertificateError::ApplicationVerificationFailure,
        };
        *self.refused.lock().unwrap() = Some(CertRefusal { reason: reason(&e), sha256 });
        Err(Error::InvalidCertificate(e))
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.web.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.web.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.web.supported_verify_schemes()
    }
}

fn reason(e: &CertificateError) -> CertReason {
    match e {
        CertificateError::UnknownIssuer => CertReason::UnknownIssuer,
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => CertReason::NameMismatch,
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => CertReason::Expired,
        CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => CertReason::NotYetValid,
        // Панель выпускает себе сертификат `openssl req -x509`, а он помечен как CA. До издателя webpki не доходит,
        // и своего вида у этой ошибки в rustls нет.
        CertificateError::Other(e) if e.to_string() == "CaUsedAsEndEntity" => CertReason::UnknownIssuer,
        _ => CertReason::Other,
    }
}
