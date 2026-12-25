//! Клиент Mozilla Guardian API (`ProxyPass` JWT, квота `X-Quota-*` и активация подписки).

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64_URL;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

use crate::http_client::{HttpClient, HttpResponse};

const CLAIM_TIME_TOLERANCE_SECS: i64 = 60;

#[derive(Debug, Error)]
pub enum GuardianError {
    #[error("OAuth access token rejected (HTTP 401)")]
    Unauthorized,
    #[error("quota exhausted (HTTP 429)")]
    QuotaExhausted { usage: Option<ProxyUsage> },
    #[error("account entitlement not active (HTTP {status})")]
    NotActivated { status: u16 },
    #[error("Guardian API error (HTTP {status})")]
    Api { status: u16 },
    #[error(transparent)]
    Transport(#[from] anyhow::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entitlement {
    #[serde(default)]
    pub subscribed: bool,
    #[serde(default)]
    pub uid: i64,
    #[serde(default, rename = "maxBytes")]
    pub max_bytes: String,
    #[serde(default)]
    pub limited_bandwidth: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxyUsage {
    pub unlimited: bool,
    pub limit: u64,
    pub remaining: u64,
    pub reset_at_unix: i64,
}

impl ProxyUsage {
    pub fn used(&self) -> u64 {
        self.limit.saturating_sub(self.remaining)
    }

    pub fn exhausted(&self) -> bool {
        !self.unlimited && self.limit > 0 && self.remaining == 0
    }

    pub fn reaches_threshold(&self, threshold_pct: u8) -> bool {
        if self.unlimited || self.limit == 0 {
            return false;
        }
        (self.used() as u128) * 100 >= (self.limit as u128) * (threshold_pct as u128)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProxyPassClaims {
    #[serde(default)]
    pub iat: i64,
    #[serde(default)]
    pub nbf: i64,
    #[serde(default)]
    pub exp: i64,
}

#[derive(Clone)]
pub struct ProxyPass {
    pub raw_token: String,
    pub claims: ProxyPassClaims,
    pub clock_shift_secs: i64,
    pub expires_monotonic: Instant,
    pub usage: Option<ProxyUsage>,
}

impl Drop for ProxyPass {
    fn drop(&mut self) {
        self.raw_token.zeroize();
    }
}

impl ProxyPass {
    pub fn expires_at_unix(&self) -> i64 {
        self.claims.exp.saturating_add(self.clock_shift_secs)
    }

    pub fn ttl_remaining(&self) -> Duration {
        self.expires_monotonic
            .saturating_duration_since(Instant::now())
    }

    #[cfg(test)]
    pub fn is_valid_at(&self, now_unix: i64) -> bool {
        self.expires_at_unix() > now_unix
    }
}

pub fn parse_quota_headers(resp: &HttpResponse) -> Option<ProxyUsage> {
    if let Some(v) = resp.header("x-quota-unlimited")
        && v.trim().eq_ignore_ascii_case("true")
    {
        return Some(ProxyUsage {
            unlimited: true,
            limit: 0,
            remaining: 0,
            reset_at_unix: 0,
        });
    }

    let limit = resp.header("x-quota-limit")?.trim().parse::<u64>().ok()?;
    let remaining = resp
        .header("x-quota-remaining")?
        .trim()
        .parse::<u64>()
        .ok()?;
    if remaining > limit {
        return None;
    }
    let reset_raw = resp.header("x-quota-reset").unwrap_or("0").trim();
    let reset_at_unix = parse_quota_reset(reset_raw).unwrap_or(0);
    Some(ProxyUsage {
        unlimited: false,
        limit,
        remaining,
        reset_at_unix,
    })
}

fn parse_quota_reset(raw: &str) -> Option<i64> {
    if raw.is_empty() {
        return Some(0);
    }
    if let Ok(ts) = raw.parse::<i64>() {
        if ts > 10_000_000_000 {
            return Some(ts / 1000);
        }
        return Some(ts);
    }
    parse_rfc3339_utc(raw)
}

fn parse_rfc3339_utc(s: &str) -> Option<i64> {
    let s = s.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 20
        || !bytes.ends_with(b"Z")
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b't')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: i64 = s.get(5..7)?.parse().ok()?;
    let day: i64 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let min: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(days * 86400 + hour * 3600 + min * 60 + sec)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn parse_proxy_pass_jwt(
    raw_token: &str,
    received_at_unix: i64,
    usage: Option<ProxyUsage>,
) -> Result<ProxyPass> {
    let parts: Vec<&str> = raw_token.split('.').collect();
    if parts.len() != 3 {
        anyhow::bail!("ProxyPass is not a 3-part JWT");
    }
    let payload_bytes = B64_URL
        .decode(parts[1])
        .context("decode ProxyPass JWT payload")?;
    let claims: ProxyPassClaims =
        serde_json::from_slice(&payload_bytes).context("parse ProxyPass JWT claims")?;
    if claims.exp <= 0 {
        anyhow::bail!("ProxyPass JWT missing exp claim");
    }
    let start = if claims.nbf > 0 {
        claims.nbf
    } else {
        claims.iat
    };
    let shift = if start > 0 && claims.exp > start {
        let offset = received_at_unix - start;
        if offset.abs() <= CLAIM_TIME_TOLERANCE_SECS {
            0
        } else {
            offset
        }
    } else {
        0
    };
    let lifetime_secs = claims
        .exp
        .saturating_add(shift)
        .saturating_sub(received_at_unix)
        .clamp(0, 86400 * 30) as u64;
    Ok(ProxyPass {
        raw_token: raw_token.to_string(),
        claims,
        clock_shift_secs: shift,
        expires_monotonic: Instant::now() + Duration::from_secs(lifetime_secs),
        usage,
    })
}

pub struct GuardianClient {
    http: HttpClient,
    endpoint: String,
}

impl GuardianClient {
    pub fn new(http: HttpClient, endpoint: String) -> Self {
        Self {
            http,
            endpoint: endpoint.trim_end_matches('/').to_string(),
        }
    }

    pub async fn fetch_proxy_pass(
        &self,
        access_token: &str,
    ) -> std::result::Result<ProxyPass, GuardianError> {
        let url = format!("{}/api/v1/fpn/token", self.endpoint);
        let auth = Zeroizing::new(format!("Bearer {access_token}"));
        let resp = self
            .http
            .request(
                "GET",
                &url,
                &[
                    ("Authorization", auth.as_str()),
                    ("Content-Type", "application/json"),
                ],
                None,
            )
            .await?;
        let usage = parse_quota_headers(&resp);
        match resp.status {
            200 => {
                #[derive(Deserialize)]
                struct PassBody {
                    token: String,
                }
                let body: PassBody = serde_json::from_slice(&resp.body)
                    .context("parse Guardian ProxyPass JSON")
                    .map_err(GuardianError::Transport)?;
                let now = now_unix();
                parse_proxy_pass_jwt(&body.token, now, usage).map_err(GuardianError::Transport)
            }
            401 => Err(GuardianError::Unauthorized),
            429 => Err(GuardianError::QuotaExhausted { usage }),
            403 | 404 => Err(GuardianError::NotActivated {
                status: resp.status,
            }),
            status => Err(GuardianError::Api { status }),
        }
    }

    pub async fn fetch_usage(
        &self,
        access_token: &str,
    ) -> std::result::Result<Option<ProxyUsage>, GuardianError> {
        let url = format!("{}/api/v1/fpn/token", self.endpoint);
        let auth = Zeroizing::new(format!("Bearer {access_token}"));
        let resp = self
            .http
            .request("HEAD", &url, &[("Authorization", auth.as_str())], None)
            .await?;
        let usage = parse_quota_headers(&resp);
        match resp.status {
            200 | 204 => Ok(usage),
            429 => Err(GuardianError::QuotaExhausted { usage }),
            401 => Err(GuardianError::Unauthorized),
            403 | 404 => Err(GuardianError::NotActivated {
                status: resp.status,
            }),
            status => Err(GuardianError::Api { status }),
        }
    }

    pub async fn activate(
        &self,
        access_token: &str,
    ) -> std::result::Result<Entitlement, GuardianError> {
        let url = format!("{}/api/v1/fpn/activate", self.endpoint);
        let auth = Zeroizing::new(format!("Bearer {access_token}"));
        let resp = self
            .http
            .request(
                "POST",
                &url,
                &[
                    ("Authorization", auth.as_str()),
                    ("Content-Type", "application/json"),
                ],
                Some(b"{}"),
            )
            .await?;
        match resp.status {
            200 | 201 => serde_json::from_slice(&resp.body)
                .context("parse Guardian activate response")
                .map_err(GuardianError::Transport),
            401 => Err(GuardianError::Unauthorized),
            status => Err(GuardianError::Api { status }),
        }
    }
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn parses_quota_headers_and_threshold() {
        let mut headers = HashMap::new();
        headers.insert("x-quota-limit".into(), vec!["53687091200".into()]);
        headers.insert("x-quota-remaining".into(), vec!["2684354560".into()]);
        headers.insert("x-quota-reset".into(), vec!["2027-01-01T00:00:00Z".into()]);
        let resp = HttpResponse {
            status: 200,
            headers,
            body: Vec::new(),
        };

        let u = parse_quota_headers(&resp).unwrap();
        assert!(!u.unlimited);
        assert!(!u.exhausted());
        assert!(u.reaches_threshold(95));
        assert!(!u.reaches_threshold(96));
        assert_eq!(u.reset_at_unix, 1798761600);
    }

    #[test]
    fn jwt_clock_skew_anchoring_handles_unsynced_router_clock() {
        let header = B64_URL.encode(r#"{"alg":"RS256"}"#);
        let payload =
            B64_URL.encode(r#"{"sub":"u1","iat":1700000000,"nbf":1700000000,"exp":1700003600}"#);
        let tok = format!("{header}.{payload}.sig");

        let pass = parse_proxy_pass_jwt(&tok, 1000, None).unwrap();
        assert_eq!(pass.expires_at_unix(), 1000 + 3600);
        assert!(pass.is_valid_at(1000 + 3500));
        assert!(!pass.is_valid_at(1000 + 3601));

        let pass2 = parse_proxy_pass_jwt(&tok, 1700000030, None).unwrap();
        assert_eq!(pass2.clock_shift_secs, 0);
        assert_eq!(pass2.expires_at_unix(), 1700003600);
    }
}
