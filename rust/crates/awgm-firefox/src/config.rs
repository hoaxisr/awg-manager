//! Конфигурация исполнителя Firefox VPN (без чтения паролей из `argv` или env).

use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

pub const DEFAULT_FXA_ENDPOINT: &str = "https://api.accounts.firefox.com/v1";
pub const DEFAULT_FXA_OAUTH_TOKEN_URL: &str = "https://oauth.accounts.firefox.com/v1/token";
pub const DEFAULT_GUARDIAN_ENDPOINT: &str = "https://vpn.mozilla.org";
pub const DEFAULT_SERVERLIST_URL: &str = "https://firefox.settings.services.mozilla.com/v1/buckets/main/collections/vpn-serverlist/records";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransportMode {
    #[default]
    H2,
    H1,
}

impl TransportMode {
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "h2" | "http2" | "auto" => Ok(Self::H2),
            "h1" | "http1" | "http1.1" => Ok(Self::H1),
            other => bail!("unsupported transport '{other}' (expected 'h2' or 'h1')"),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::H2 => "h2",
            Self::H1 => "h1",
        }
    }
}

#[derive(Clone)]
pub struct RuntimeConfig {
    pub listen: String,
    pub data_dir: PathBuf,
    pub country: String,
    pub transport: TransportMode,
    pub username: String,
    pub password: Zeroizing<String>,
    pub quota_threshold_pct: u8,
    pub pool_size: usize,
    pub tls_fragment: bool,
    /// Режим проверки только уже выданного access-token: запрещает `POST /api/v1/fpn/activate`
    /// и любые refresh/exchange через FxA.
    pub no_activation: bool,
    #[cfg(test)]
    pub fxa_endpoint: String,
    #[cfg(test)]
    pub fxa_oauth_token_url: String,
    #[cfg(test)]
    pub guardian_endpoint: String,
    #[cfg(test)]
    pub serverlist_url: String,
}

impl fmt::Debug for RuntimeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeConfig")
            .field("listen", &self.listen)
            .field("data_dir", &self.data_dir)
            .field("country", &self.country)
            .field("transport", &self.transport)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("quota_threshold_pct", &self.quota_threshold_pct)
            .field("pool_size", &self.pool_size)
            .field("tls_fragment", &self.tls_fragment)
            .field("no_activation", &self.no_activation)
            .finish()
    }
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:0".to_string(),
            data_dir: PathBuf::new(),
            country: String::new(),
            transport: TransportMode::H2,
            username: String::new(),
            password: Zeroizing::new(String::new()),
            quota_threshold_pct: 95,
            pool_size: 2,
            tls_fragment: false,
            no_activation: false,
            #[cfg(test)]
            fxa_endpoint: DEFAULT_FXA_ENDPOINT.to_string(),
            #[cfg(test)]
            fxa_oauth_token_url: DEFAULT_FXA_OAUTH_TOKEN_URL.to_string(),
            #[cfg(test)]
            guardian_endpoint: DEFAULT_GUARDIAN_ENDPOINT.to_string(),
            #[cfg(test)]
            serverlist_url: DEFAULT_SERVERLIST_URL.to_string(),
        }
    }
}

impl RuntimeConfig {
    pub fn fxa_endpoint(&self) -> &str {
        #[cfg(test)]
        {
            self.fxa_endpoint.as_str()
        }
        #[cfg(not(test))]
        {
            DEFAULT_FXA_ENDPOINT
        }
    }

    pub fn fxa_oauth_token_url(&self) -> &str {
        #[cfg(test)]
        {
            self.fxa_oauth_token_url.as_str()
        }
        #[cfg(not(test))]
        {
            DEFAULT_FXA_OAUTH_TOKEN_URL
        }
    }

    pub fn guardian_endpoint(&self) -> &str {
        #[cfg(test)]
        {
            self.guardian_endpoint.as_str()
        }
        #[cfg(not(test))]
        {
            DEFAULT_GUARDIAN_ENDPOINT
        }
    }

    pub fn serverlist_url(&self) -> &str {
        #[cfg(test)]
        {
            self.serverlist_url.as_str()
        }
        #[cfg(not(test))]
        {
            DEFAULT_SERVERLIST_URL
        }
    }

    pub fn validate(&self) -> Result<()> {
        let addr: SocketAddr = self
            .listen
            .parse()
            .with_context(|| format!("invalid listen socket address '{}'", self.listen))?;
        if !addr.ip().is_loopback() {
            bail!("listen address must be loopback");
        }
        if self.data_dir.as_os_str().is_empty() {
            bail!("data_dir must not be empty");
        }
        if !(50..=99).contains(&self.quota_threshold_pct) {
            bail!(
                "quota_threshold_pct must be between 50 and 99, got {}",
                self.quota_threshold_pct
            );
        }
        if self.pool_size == 0 || self.pool_size > 8 {
            bail!("pool_size must be between 1 and 8, got {}", self.pool_size);
        }
        let country = self.country.trim();
        if country.len() > 64 || country.bytes().any(|b| b.is_ascii_control()) {
            bail!("invalid country '{country}'");
        }
        if self.username.is_empty() != self.password.is_empty() {
            bail!("username and password must either both be set or both be empty");
        }
        for (label, raw_url) in [
            ("fxa-endpoint", self.fxa_endpoint()),
            ("fxa-oauth-token-url", self.fxa_oauth_token_url()),
            ("guardian-endpoint", self.guardian_endpoint()),
            ("serverlist-url", self.serverlist_url()),
        ] {
            let parsed = crate::http_client::ParsedUrl::parse(raw_url)
                .with_context(|| format!("invalid {label} URL"))?;
            if !parsed.is_allowed_api_endpoint() {
                bail!("invalid {label} URL: untrusted API endpoint");
            }
        }
        Ok(())
    }

    pub fn auth_credentials(&self) -> Option<(&str, &str)> {
        if !self.username.is_empty() && !self.password.is_empty() {
            Some((self.username.as_str(), self.password.as_str()))
        } else {
            None
        }
    }
}
