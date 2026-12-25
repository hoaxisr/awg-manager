//! Клиент FxA OAuth/PKCE для безопасного обмена `session_token` и обновления `refresh_token`.
//!
//! Парольная авторизация FxA намеренно отсутствует: исполнитель работает только с
//! явно переданными OAuth-токенами или верифицированным `session_token`.

use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD as B64_URL};
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use portable_atomic::{AtomicI64, Ordering};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

use crate::http_client::{HttpClient, HttpResponse, ParsedUrl};

const PROTOCOL_NS: &str = "identity.mozilla.com/picl/v1/";
pub const FIREFOX_CLIENT_ID: &str = "5882386c6d801776";
pub const VPN_OAUTH_SCOPE: &str = "profile https://identity.mozilla.com/apps/vpn";

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Error)]
pub enum FxaError {
    #[error("session not yet verified (errno {errno})")]
    SessionUnverified { errno: u32 },
    #[error("Fastly challenge / HTTP 406 refused request")]
    ChallengeRequired,
    #[error("FxA API error (HTTP {status}, errno {errno})")]
    Api { status: u16, errno: u32 },
    #[error(transparent)]
    Transport(#[from] anyhow::Error),
}

#[derive(Clone, Serialize, Deserialize)]
pub struct OAuthTokens {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub expires_in: i64,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub token_type: String,
}

impl Drop for OAuthTokens {
    fn drop(&mut self) {
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

#[derive(Debug, Deserialize)]
struct FxaApiErrBody {
    #[serde(default)]
    errno: u32,
    #[serde(default, rename = "serverTime")]
    server_time: Option<i64>,
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub(crate) fn hex_decode(input: &str) -> Result<Vec<u8>> {
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        bail!("hex string must have even length");
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = from_hex_nibble(pair[0])?;
        let lo = from_hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn from_hex_nibble(b: u8) -> Result<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => bail!("invalid hex digit"),
    }
}

/// Выводит учётные данные Hawk `(hawk_id_hex, hawk_key_32b)` из hex-токена и контекста.
pub fn derive_hawk_credentials(
    token_hex: &str,
    context: &str,
) -> Result<(String, Zeroizing<[u8; 32]>)> {
    let token_bytes =
        Zeroizing::new(hex_decode(token_hex.trim()).context("decode FxA token hex")?);
    let hk = Hkdf::<Sha256>::new(None, token_bytes.as_ref());
    let mut out = Zeroizing::new([0u8; 96]);
    let info = format!("{PROTOCOL_NS}{context}");
    hk.expand(info.as_bytes(), out.as_mut())
        .map_err(|_| anyhow::anyhow!("HKDF expand failed for {context}"))?;

    let id_hex = hex_encode(&out[..32]);
    let mut key = Zeroizing::new([0u8; 32]);
    key.copy_from_slice(&out[32..64]);
    Ok((id_hex, key))
}

pub struct HawkParams<'a> {
    pub method: &'a str,
    pub raw_url: &'a str,
    pub hawk_id: &'a str,
    pub hawk_key: &'a [u8; 32],
    pub payload: Option<&'a str>,
    pub content_type: &'a str,
    pub timestamp_secs: i64,
    pub nonce_override: Option<&'a str>,
}

/// Собирает заголовок Hawk 1.0 `Authorization` (Base64 MAC и хэш тела).
pub fn build_hawk_header(p: &HawkParams<'_>) -> Result<String> {
    let u = ParsedUrl::parse(p.raw_url)?;
    let nonce_owned;
    let nonce = match p.nonce_override {
        Some(n) => n,
        None => {
            let mut rnd = [0u8; 6];
            getrandom::fill(&mut rnd).map_err(|e| anyhow::anyhow!("getrandom failed: {e}"))?;
            nonce_owned = hex_encode(&rnd);
            &nonce_owned
        }
    };

    let payload_hash = if let Some(body) = p.payload {
        let ct_norm = p
            .content_type
            .split(';')
            .next()
            .unwrap_or("application/json")
            .trim()
            .to_ascii_lowercase();
        let mut h = Sha256::new();
        h.update(b"hawk.1.payload\n");
        h.update(ct_norm.as_bytes());
        h.update(b"\n");
        h.update(body.as_bytes());
        h.update(b"\n");
        B64_STD.encode(h.finalize())
    } else {
        String::new()
    };

    let normalized = format!(
        "hawk.1.header\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n\n",
        p.timestamp_secs,
        nonce,
        p.method.to_ascii_uppercase(),
        u.path_and_query,
        u.host.to_ascii_lowercase(),
        u.port,
        payload_hash,
    );

    let mut mac = HmacSha256::new_from_slice(p.hawk_key)
        .map_err(|e| anyhow::anyhow!("HMAC init failed: {e}"))?;
    mac.update(normalized.as_bytes());
    let mac_b64 = B64_STD.encode(mac.finalize().into_bytes());

    if payload_hash.is_empty() {
        Ok(format!(
            "Hawk id=\"{}\", ts=\"{}\", nonce=\"{nonce}\", mac=\"{mac_b64}\"",
            p.hawk_id, p.timestamp_secs
        ))
    } else {
        Ok(format!(
            "Hawk id=\"{}\", ts=\"{}\", nonce=\"{nonce}\", hash=\"{payload_hash}\", mac=\"{mac_b64}\"",
            p.hawk_id, p.timestamp_secs
        ))
    }
}

pub struct FxaClient {
    http: HttpClient,
    auth_endpoint: String,
    oauth_token_url: String,
    clock_offset_secs: AtomicI64,
}

impl FxaClient {
    pub fn new(http: HttpClient, auth_endpoint: String, oauth_token_url: String) -> Self {
        Self {
            http,
            auth_endpoint: auth_endpoint.trim_end_matches('/').to_string(),
            oauth_token_url: oauth_token_url.trim_end_matches('/').to_string(),
            clock_offset_secs: AtomicI64::new(0),
        }
    }

    fn now_secs(&self) -> i64 {
        let local = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        local + self.clock_offset_secs.load(Ordering::Relaxed)
    }

    /// Обменивает верифицированный `session_token` FxA на OAuth-токены через PKCE.
    pub async fn exchange_session_for_oauth(
        &self,
        session_token: &str,
    ) -> std::result::Result<OAuthTokens, FxaError> {
        let mut verifier_raw = Zeroizing::new([0u8; 32]);
        let mut state_raw = [0u8; 16];
        getrandom::fill(verifier_raw.as_mut())
            .map_err(|e| FxaError::Transport(anyhow::anyhow!("getrandom verifier: {e}")))?;
        getrandom::fill(&mut state_raw)
            .map_err(|e| FxaError::Transport(anyhow::anyhow!("getrandom state: {e}")))?;

        let verifier = Zeroizing::new(B64_URL.encode(verifier_raw.as_ref()));
        let challenge = B64_URL.encode(Sha256::digest(verifier.as_bytes()));
        let state = hex_encode(&state_raw);

        let auth_url = format!("{}/oauth/authorization", self.auth_endpoint);
        let auth_body = serde_json::to_string(&serde_json::json!({
            "client_id": FIREFOX_CLIENT_ID,
            "response_type": "code",
            "scope": VPN_OAUTH_SCOPE,
            "state": state,
            "access_type": "offline",
            "code_challenge": challenge,
            "code_challenge_method": "S256",
        }))
        .map_err(|e| FxaError::Transport(e.into()))?;

        let auth_resp = self
            .hawk_request("POST", &auth_url, session_token, Some(&auth_body))
            .await?;
        check_fxa_ok(&auth_resp)?;

        #[derive(Deserialize)]
        struct AuthCodeResp {
            code: String,
            state: String,
        }
        let auth_data: AuthCodeResp = serde_json::from_slice(&auth_resp.body)
            .context("parse oauth/authorization response")
            .map_err(FxaError::Transport)?;
        if auth_data.code.is_empty() || auth_data.state != state {
            return Err(FxaError::Transport(anyhow::anyhow!(
                "OAuth authorization state mismatch or empty code"
            )));
        }

        let mut token_body = serde_json::to_vec(&serde_json::json!({
            "client_id": FIREFOX_CLIENT_ID,
            "grant_type": "authorization_code",
            "code": auth_data.code,
            "code_verifier": verifier.as_str(),
        }))
        .map_err(|e| FxaError::Transport(e.into()))?;

        let tok_resp = self
            .http
            .request(
                "POST",
                &self.oauth_token_url,
                &[
                    ("Content-Type", "application/json; charset=utf-8"),
                    ("Accept", "application/json;q=0.9,*/*;q=0.2"),
                ],
                Some(&token_body),
            )
            .await;
        token_body.fill(0);
        let tok_resp = tok_resp?;
        check_fxa_ok(&tok_resp)?;

        let tokens: OAuthTokens = serde_json::from_slice(&tok_resp.body)
            .context("parse OAuth token response")
            .map_err(FxaError::Transport)?;
        if tokens.access_token.is_empty() {
            return Err(FxaError::Transport(anyhow::anyhow!(
                "OAuth token response contained empty access_token"
            )));
        }
        Ok(tokens)
    }

    pub async fn refresh_oauth_token(
        &self,
        refresh_token: &str,
    ) -> std::result::Result<OAuthTokens, FxaError> {
        let mut token_body = serde_json::to_vec(&serde_json::json!({
            "client_id": FIREFOX_CLIENT_ID,
            "grant_type": "refresh_token",
            "refresh_token": refresh_token,
            "scope": VPN_OAUTH_SCOPE,
        }))
        .map_err(|e| FxaError::Transport(e.into()))?;

        let resp = self
            .http
            .request(
                "POST",
                &self.oauth_token_url,
                &[("Content-Type", "application/json; charset=utf-8")],
                Some(&token_body),
            )
            .await;
        token_body.fill(0);
        let resp = resp?;
        check_fxa_ok(&resp)?;

        let mut tokens: OAuthTokens = serde_json::from_slice(&resp.body)
            .context("parse OAuth refresh response")
            .map_err(FxaError::Transport)?;
        if tokens.access_token.is_empty() {
            return Err(FxaError::Transport(anyhow::anyhow!(
                "OAuth refresh response contained empty access_token"
            )));
        }
        if tokens.refresh_token.is_empty() {
            tokens.refresh_token = refresh_token.to_string();
        }
        Ok(tokens)
    }

    async fn hawk_request(
        &self,
        method: &str,
        url: &str,
        session_token: &str,
        body: Option<&str>,
    ) -> std::result::Result<HttpResponse, FxaError> {
        let (hawk_id, hawk_key) =
            derive_hawk_credentials(session_token, "sessionToken").map_err(FxaError::Transport)?;
        let content_type = "application/json; charset=utf-8";

        for attempt in 0..2 {
            let auth = Zeroizing::new(
                build_hawk_header(&HawkParams {
                    method,
                    raw_url: url,
                    hawk_id: &hawk_id,
                    hawk_key: &hawk_key,
                    payload: body,
                    content_type,
                    timestamp_secs: self.now_secs(),
                    nonce_override: None,
                })
                .map_err(FxaError::Transport)?,
            );

            let mut headers = vec![("Authorization", auth.as_str())];
            if body.is_some() {
                headers.push(("Content-Type", content_type));
            }
            let resp = self
                .http
                .request(method, url, &headers, body.map(str::as_bytes))
                .await?;

            if attempt == 0
                && resp.status == 401
                && let Ok(err_body) = serde_json::from_slice::<FxaApiErrBody>(&resp.body)
                && err_body.errno == 111
                && let Some(server_time) = err_body.server_time
            {
                let local = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                self.clock_offset_secs
                    .store(server_time - local, Ordering::Relaxed);
                continue;
            }
            return Ok(resp);
        }
        unreachable!("loop returns on second attempt")
    }
}

fn check_fxa_ok(resp: &HttpResponse) -> std::result::Result<(), FxaError> {
    if (200..300).contains(&resp.status) {
        return Ok(());
    }
    Err(parse_fxa_error(resp))
}

fn parse_fxa_error(resp: &HttpResponse) -> FxaError {
    if resp.status == 406 {
        return FxaError::ChallengeRequired;
    }
    let err_body: FxaApiErrBody = serde_json::from_slice(&resp.body).unwrap_or(FxaApiErrBody {
        errno: 0,
        server_time: None,
    });
    if err_body.errno == 138 {
        return FxaError::SessionUnverified { errno: 138 };
    }
    FxaError::Api {
        status: resp.status,
        errno: err_body.errno,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hawk_header_generates_valid_base64_mac_and_hash() {
        let token = "aa".repeat(32);
        let (id, key) = derive_hawk_credentials(&token, "sessionToken").unwrap();
        assert_eq!(id.len(), 64);

        let hdr = build_hawk_header(&HawkParams {
            method: "POST",
            raw_url: "https://api.accounts.firefox.com/v1/oauth/authorization",
            hawk_id: &id,
            hawk_key: &key,
            payload: Some(r#"{"code":"123456"}"#),
            content_type: "application/json; charset=utf-8",
            timestamp_secs: 1700000000,
            nonce_override: Some("deadbeef1234"),
        })
        .unwrap();

        assert!(hdr.starts_with(&format!(
            "Hawk id=\"{id}\", ts=\"1700000000\", nonce=\"deadbeef1234\", hash=\""
        )));
        assert!(hdr.contains(", mac=\""));
        let hash_val = hdr
            .split("hash=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        assert_eq!(B64_STD.decode(hash_val).unwrap().len(), 32);
    }

    #[test]
    fn hex_roundtrip_and_rejection() {
        let raw = [0x00, 0x0a, 0x7f, 0xff];
        let enc = hex_encode(&raw);
        assert_eq!(enc, "000a7fff");
        assert_eq!(hex_decode(&enc).unwrap(), raw);
        assert!(hex_decode("abc").is_err());
        assert!(hex_decode("zz").is_err());
    }
}
