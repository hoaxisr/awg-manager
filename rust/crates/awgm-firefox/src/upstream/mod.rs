//! Контроллер upstream-сессий Firefox VPN: выбор аккаунта, ProxyPass, каталог серверов,
//! TLS H2/H1 пулы и single-flight перевыпуск токена при 407 без фоновых таймеров.

pub mod h1;
pub mod h2_pool;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use portable_atomic::{AtomicU64, Ordering};
#[cfg(test)]
use rustls::pki_types::CertificateDer;
use serde::Serialize;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, RwLock};

use crate::accounts::{AccountStore, AccountSummary};
use crate::config::{RuntimeConfig, TransportMode};
use crate::fxa::{FxaClient, FxaError};
use crate::guardian::{GuardianClient, GuardianError, ProxyPass, now_unix};
use crate::http_client::HttpClient;
use crate::serverlist::{
    CountryEntry, ResolvedEndpoint, fetch_server_list, load_cache, save_cache, select_endpoints,
};
use crate::upstream::h1::H1ProxyTransport;
use crate::upstream::h2_pool::H2ProxyPool;

pub trait AsyncReadWrite: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncReadWrite for T {}
pub type BoxedStream = Box<dyn AsyncReadWrite>;

pub type DialFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<BoxedStream>> + Send + 'a>>;

pub trait TcpDialer: Send + Sync {
    fn connect<'a>(&'a self, host: &'a str, port: u16) -> DialFuture<'a>;
}

pub(crate) async fn dial_tcp_transport(
    dialer: Option<&Arc<dyn TcpDialer>>,
    host: &str,
    port: u16,
) -> Result<BoxedStream> {
    if let Some(d) = dialer {
        return d.connect(host, port).await;
    }
    let tcp = TcpStream::connect((host, port))
        .await
        .with_context(|| format!("TCP connect {host}:{port}"))?;
    let _ = tcp.set_nodelay(true);
    Ok(Box::new(tcp))
}

#[derive(Debug, Error)]
pub enum UpstreamError {
    #[error("no usable Firefox account configured")]
    NoAccount,
    #[error("Mozilla server list has no available endpoints")]
    NoEndpoint,
    #[error("invalid CONNECT target authority: {0}")]
    InvalidAuthority(String),
    #[error("ProxyPass bearer token rejected (401/407)")]
    TokenRejected,
    #[error("upstream refused target {authority} (HTTP {status})")]
    TargetRefused { status: u16, authority: String },
    #[error(transparent)]
    Transport(#[from] anyhow::Error),
}

pub fn validate_connect_authority(raw: &str) -> Result<String> {
    if raw.is_empty() || raw.len() > 300 {
        bail!("authority length out of range");
    }
    if raw.bytes().any(|b| {
        b.is_ascii_control()
            || b.is_ascii_whitespace()
            || matches!(b, b'/' | b'\\' | b'?' | b'#' | b'@')
    }) {
        bail!("authority contains forbidden characters");
    }
    let parsed: http::uri::Authority = raw
        .parse()
        .map_err(|e| anyhow::anyhow!("malformed authority: {e}"))?;
    let host = parsed.host();
    if host.is_empty() {
        bail!("authority has empty host");
    }
    let port = parsed
        .port_u16()
        .filter(|&p| p > 0)
        .ok_or_else(|| anyhow::anyhow!("authority missing non-zero port"))?;
    if host.contains(':') && !host.starts_with('[') {
        Ok(format!("[{host}]:{port}"))
    } else {
        Ok(format!("{host}:{port}"))
    }
}

pub fn validate_bearer_token(token: &str) -> Result<()> {
    if token.is_empty() {
        bail!("empty bearer token");
    }
    if token
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        bail!("bearer token contains control or whitespace characters");
    }
    Ok(())
}

enum ActiveTransport {
    H2(Arc<H2ProxyPool>),
    H1(Arc<H1ProxyTransport>),
}

impl ActiveTransport {
    fn update_token(&self, token: String) {
        match self {
            Self::H2(p) => p.update_token(token),
            Self::H1(p) => p.update_token(token),
        }
    }

    async fn open_tunnel(
        &self,
        authority: &str,
    ) -> std::result::Result<BoxedStream, UpstreamError> {
        match self {
            Self::H2(p) => p.open_tunnel(authority).await,
            Self::H1(p) => p.open_tunnel(authority).await,
        }
    }
}

struct ActiveSession {
    account_id: String,
    endpoint: ResolvedEndpoint,
    transport_mode: TransportMode,
    pass: ProxyPass,
    transport: ActiveTransport,
    net_epoch: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrafficStats {
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub active_conns: u64,
    pub total_conns: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeSnapshot {
    pub state: String,
    pub listen: String,
    pub transport: String,
    pub country: String,
    pub active_account_id: String,
    pub active_endpoint: Option<ResolvedEndpoint>,
    pub pass_expires_at: i64,
    pub accounts_count: usize,
    pub last_error: String,
    pub traffic: TrafficStats,
}

pub struct UpstreamController {
    cfg: RwLock<RuntimeConfig>,
    http: HttpClient,
    fxa: Arc<FxaClient>,
    guardian: Arc<GuardianClient>,
    accounts: Mutex<AccountStore>,
    server_list: RwLock<Vec<CountryEntry>>,
    session: RwLock<Option<Arc<ActiveSession>>>,
    renew_mu: Mutex<()>,
    generation: AtomicU64,
    net_epoch: AtomicU64,
    last_error: std::sync::RwLock<String>,
    no_activation: bool,
    dialer: Option<Arc<dyn TcpDialer>>,
    #[cfg(test)]
    extra_roots: Option<Arc<Vec<CertificateDer<'static>>>>,
    bytes_tx: AtomicU64,
    bytes_rx: AtomicU64,
    active_conns: AtomicU64,
    total_conns: AtomicU64,
}

impl UpstreamController {
    pub fn new(cfg: RuntimeConfig) -> Result<Self> {
        Self::new_with_dialer(cfg, None)
    }

    pub fn new_with_dialer(cfg: RuntimeConfig, dialer: Option<Arc<dyn TcpDialer>>) -> Result<Self> {
        let accounts = AccountStore::load(cfg.data_dir.clone(), cfg.quota_threshold_pct)?;
        let no_activation = cfg.no_activation;
        let cached_servers = load_cache(&cfg.data_dir)
            .map(|c| c.countries)
            .unwrap_or_default();
        let http = HttpClient::new(cfg.tls_fragment).with_dialer(dialer.clone());
        let fxa = Arc::new(FxaClient::new(
            http.clone(),
            cfg.fxa_endpoint().to_string(),
            cfg.fxa_oauth_token_url().to_string(),
        ));
        let guardian = Arc::new(GuardianClient::new(
            http.clone(),
            cfg.guardian_endpoint().to_string(),
        ));
        Ok(Self {
            cfg: RwLock::new(cfg),
            http,
            fxa,
            guardian,
            accounts: Mutex::new(accounts),
            server_list: RwLock::new(cached_servers),
            session: RwLock::new(None),
            renew_mu: Mutex::new(()),
            generation: AtomicU64::new(0),
            net_epoch: AtomicU64::new(0),
            last_error: std::sync::RwLock::new(String::new()),
            no_activation,
            dialer,
            #[cfg(test)]
            extra_roots: None,
            bytes_tx: AtomicU64::new(0),
            bytes_rx: AtomicU64::new(0),
            active_conns: AtomicU64::new(0),
            total_conns: AtomicU64::new(0),
        })
    }

    #[cfg(test)]
    pub fn with_extra_roots(mut self, roots: Vec<CertificateDer<'static>>) -> Self {
        self.extra_roots = Some(Arc::new(roots));
        self
    }

    pub fn add_tx_bytes(&self, n: u64) {
        self.bytes_tx.fetch_add(n, Ordering::Relaxed);
    }

    pub fn add_rx_bytes(&self, n: u64) {
        self.bytes_rx.fetch_add(n, Ordering::Relaxed);
    }

    pub fn on_conn_open(&self) {
        self.active_conns.fetch_add(1, Ordering::Relaxed);
        self.total_conns.fetch_add(1, Ordering::Relaxed);
    }

    pub fn on_conn_close(&self) {
        self.active_conns.fetch_sub(1, Ordering::Relaxed);
    }

    pub fn last_error(&self) -> String {
        self.last_error
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    fn set_last_error(&self, msg: impl Into<String>) {
        if let Ok(mut g) = self.last_error.write() {
            *g = msg.into();
        }
    }

    pub async fn accounts_summaries(&self) -> Vec<AccountSummary> {
        self.accounts.lock().await.summaries()
    }

    pub async fn has_usable_account(&self) -> bool {
        self.accounts.lock().await.has_usable_account(now_unix())
    }

    /// Сохраняет проверенную учётную запись и уже полученную квоту без повторного
    /// сетевого запроса к Guardian (ошибки квоты не проглатываются).
    pub async fn upsert_account_with_usage(
        &self,
        email: &str,
        uid: &str,
        tokens: &crate::fxa::OAuthTokens,
        usage: Option<crate::guardian::ProxyUsage>,
    ) -> Result<crate::accounts::AccountMeta> {
        let mut accs = self.accounts.lock().await;
        let meta = accs.upsert_account(email, uid, tokens)?;
        if let Some(u) = usage {
            if u.exhausted() {
                let _ = accs.mark_exhausted(&meta.id, Some(u), "quota exhausted");
            } else {
                let _ = accs.record_usage(&meta.id, u);
            }
        }
        Ok(meta)
    }

    pub async fn refresh_server_list(&self) -> Result<Vec<CountryEntry>> {
        let (url, data_dir) = {
            let cfg = self.cfg.read().await;
            (cfg.serverlist_url().to_string(), cfg.data_dir.clone())
        };
        let list = fetch_server_list(&self.http, &url).await?;
        if !list.is_empty() {
            let _ = save_cache(&data_dir, &list, now_unix());
            *self.server_list.write().await = list.clone();
        }
        Ok(list)
    }

    #[cfg(test)]
    pub async fn snapshot(&self) -> RuntimeSnapshot {
        let cfg = self.cfg.read().await.clone();
        let (active_id, accounts_count) = {
            let accs = self.accounts.lock().await;
            (accs.active_id().to_string(), accs.summaries().len())
        };

        let sess = self.session.read().await.clone();
        let (state, active_endpoint, pass_expires_at) = match sess {
            Some(s) => (
                "connected".to_string(),
                Some(s.endpoint.clone()),
                s.pass.expires_at_unix(),
            ),
            None if accounts_count == 0 => ("awaiting_account".to_string(), None, 0),
            None => ("idle".to_string(), None, 0),
        };

        RuntimeSnapshot {
            state,
            listen: cfg.listen.clone(),
            transport: cfg.transport.as_str().to_string(),
            country: cfg.country.clone(),
            active_account_id: active_id,
            active_endpoint,
            pass_expires_at,
            accounts_count,
            last_error: self.last_error(),
            traffic: TrafficStats {
                bytes_tx: self.bytes_tx.load(Ordering::Relaxed),
                bytes_rx: self.bytes_rx.load(Ordering::Relaxed),
                active_conns: self.active_conns.load(Ordering::Relaxed),
                total_conns: self.total_conns.load(Ordering::Relaxed),
            },
        }
    }

    pub async fn open_tunnel(
        &self,
        authority: &str,
    ) -> std::result::Result<BoxedStream, UpstreamError> {
        let canonical = validate_connect_authority(authority)
            .map_err(|e| UpstreamError::InvalidAuthority(e.to_string()))?;

        let sess = self.ensure_session(None, false).await?;
        match sess.transport.open_tunnel(&canonical).await {
            Ok(stream) => Ok(stream),
            Err(UpstreamError::TokenRejected) => {
                let fresh = self
                    .ensure_session(Some(sess.pass.raw_token.as_str()), false)
                    .await?;
                fresh.transport.open_tunnel(&canonical).await
            }
            Err(e) => Err(e),
        }
    }

    async fn ensure_session(
        &self,
        rejected_token: Option<&str>,
        force_refresh: bool,
    ) -> std::result::Result<Arc<ActiveSession>, UpstreamError> {
        let cur_epoch = self.net_epoch.load(Ordering::SeqCst);
        if !force_refresh {
            let existing = self.session.read().await.clone();
            if let Some(cur) = existing
                && cur.net_epoch == cur_epoch
                && cur.pass.ttl_remaining() > Duration::from_secs(30)
                && rejected_token.is_none_or(|rej| cur.pass.raw_token != rej)
            {
                return Ok(cur);
            }
        }

        let _lock = self.renew_mu.lock().await;
        let gen_before = self.generation.load(Ordering::SeqCst);
        let epoch_before = self.net_epoch.load(Ordering::SeqCst);

        if !force_refresh {
            let existing = self.session.read().await.clone();
            if let Some(cur) = existing
                && cur.net_epoch == epoch_before
                && cur.pass.ttl_remaining() > Duration::from_secs(30)
                && rejected_token.is_none_or(|rej| cur.pass.raw_token != rej)
            {
                return Ok(cur);
            }
        }

        {
            let stale_epoch = self
                .session
                .read()
                .await
                .as_ref()
                .is_some_and(|cur| cur.net_epoch != epoch_before);
            if stale_epoch {
                *self.session.write().await = None;
            }
        }

        let (account_id, pass) = match self.acquire_proxy_pass().await {
            Ok(pair) => pair,
            Err(e) => {
                self.clear_demoted_session_locked().await;
                return Err(e);
            }
        };
        let endpoint = match self.resolve_endpoint().await {
            Ok(ep) => ep,
            Err(e) => {
                self.clear_demoted_session_locked().await;
                return Err(e);
            }
        };
        let cfg = self.cfg.read().await.clone();

        if self.generation.load(Ordering::SeqCst) != gen_before {
            self.clear_demoted_session_locked().await;
            return Err(UpstreamError::Transport(anyhow::anyhow!(
                "configuration changed during session renewal"
            )));
        }

        let existing = self.session.read().await.clone();
        if let Some(cur) = existing
            && cur.net_epoch == epoch_before
            && cur.endpoint.host == endpoint.host
            && cur.endpoint.port == endpoint.port
            && cur.transport_mode == cfg.transport
        {
            cur.transport.update_token(pass.raw_token.clone());
            let updated = Arc::new(ActiveSession {
                account_id,
                endpoint: cur.endpoint.clone(),
                transport_mode: cur.transport_mode,
                pass,
                transport: match &cur.transport {
                    ActiveTransport::H2(p) => ActiveTransport::H2(Arc::clone(p)),
                    ActiveTransport::H1(p) => ActiveTransport::H1(Arc::clone(p)),
                },
                net_epoch: epoch_before,
            });
            *self.session.write().await = Some(Arc::clone(&updated));
            self.set_last_error("");
            return Ok(updated);
        }

        let transport = match cfg.transport {
            TransportMode::H2 => {
                #[cfg(not(test))]
                let pool = H2ProxyPool::new(
                    endpoint.host.clone(),
                    endpoint.port,
                    cfg.pool_size,
                    cfg.tls_fragment,
                    pass.raw_token.clone(),
                );
                #[cfg(test)]
                let pool = H2ProxyPool::new(
                    endpoint.host.clone(),
                    endpoint.port,
                    cfg.pool_size,
                    cfg.tls_fragment,
                    pass.raw_token.clone(),
                    self.extra_roots.clone(),
                );
                ActiveTransport::H2(Arc::new(pool.with_dialer(self.dialer.clone())))
            }
            TransportMode::H1 => {
                #[cfg(not(test))]
                let h1 = H1ProxyTransport::new(
                    endpoint.host.clone(),
                    endpoint.port,
                    cfg.tls_fragment,
                    pass.raw_token.clone(),
                );
                #[cfg(test)]
                let h1 = H1ProxyTransport::new(
                    endpoint.host.clone(),
                    endpoint.port,
                    cfg.tls_fragment,
                    pass.raw_token.clone(),
                    self.extra_roots.clone(),
                );
                ActiveTransport::H1(Arc::new(h1.with_dialer(self.dialer.clone())))
            }
        };

        let new_sess = Arc::new(ActiveSession {
            account_id,
            endpoint,
            transport_mode: cfg.transport,
            pass,
            transport,
            net_epoch: epoch_before,
        });
        *self.session.write().await = Some(Arc::clone(&new_sess));
        self.set_last_error("");
        Ok(new_sess)
    }

    async fn clear_demoted_session_locked(&self) {
        let cur_info = self
            .session
            .read()
            .await
            .as_ref()
            .map(|s| (s.account_id.clone(), s.net_epoch));
        if let Some((acc_id, sess_epoch)) = cur_info {
            let stale_epoch = sess_epoch != self.net_epoch.load(Ordering::SeqCst);
            let usable = !stale_epoch && self.accounts.lock().await.is_account_usable(&acc_id);
            if !usable {
                *self.session.write().await = None;
            }
        }
    }

    async fn resolve_endpoint(&self) -> std::result::Result<ResolvedEndpoint, UpstreamError> {
        let country = self.cfg.read().await.country.clone();
        let mut list = self.server_list.read().await.clone();
        if list.is_empty() {
            list = self
                .refresh_server_list()
                .await
                .map_err(UpstreamError::Transport)?;
        }
        let eps = select_endpoints(&list, &country);
        if let Some(ep) = eps.into_iter().next() {
            return Ok(ep);
        }
        let fresh = self
            .refresh_server_list()
            .await
            .map_err(UpstreamError::Transport)?;
        select_endpoints(&fresh, &country)
            .into_iter()
            .next()
            .ok_or(UpstreamError::NoEndpoint)
    }

    async fn acquire_proxy_pass(&self) -> std::result::Result<(String, ProxyPass), UpstreamError> {
        let max_attempts = {
            let accs = self.accounts.lock().await;
            accs.summaries().len().max(1)
        };

        for _ in 0..max_attempts {
            let acc = {
                let mut accs = self.accounts.lock().await;
                accs.select_usable_account(now_unix())
            };
            let Some(acc) = acc else {
                self.set_last_error("no usable Firefox account");
                return Err(UpstreamError::NoAccount);
            };

            let creds_res = { self.accounts.lock().await.load_credentials(&acc.id) };
            let mut creds = match creds_res {
                Ok(c) => c,
                Err(e) => {
                    let mut accs = self.accounts.lock().await;
                    let _ = accs.mark_reauth_required(&acc.id, &e.to_string());
                    continue;
                }
            };

            if !self.no_activation
                && creds.expires_at_unix > 0
                && creds.expires_at_unix <= now_unix() + 60
                && !creds.refresh_token.is_empty()
                && let Ok(refreshed) = self.fxa.refresh_oauth_token(&creds.refresh_token).await
            {
                let mut accs = self.accounts.lock().await;
                let _ = accs.update_credentials(&acc.id, &refreshed);
                creds.access_token = refreshed.access_token.clone();
                if !refreshed.refresh_token.is_empty() {
                    creds.refresh_token = refreshed.refresh_token.clone();
                }
            }

            match self.fetch_pass_with_recovery(&acc.id, &mut creds).await {
                Ok(pass) => {
                    if let Some(usage) = pass.usage.clone() {
                        let mut accs = self.accounts.lock().await;
                        let _ = accs.record_usage(&acc.id, usage);
                    }
                    return Ok((acc.id, pass));
                }
                Err(GuardianError::QuotaExhausted { usage }) => {
                    let mut accs = self.accounts.lock().await;
                    let _ = accs.mark_exhausted(&acc.id, usage, "quota exhausted");
                    continue;
                }
                Err(GuardianError::Unauthorized) => {
                    let mut accs = self.accounts.lock().await;
                    let _ =
                        accs.mark_reauth_required(&acc.id, "OAuth token rejected; sign in again");
                    continue;
                }
                Err(err) => {
                    self.set_last_error(err.to_string());
                    return Err(UpstreamError::Transport(anyhow::anyhow!(err)));
                }
            }
        }

        self.set_last_error("all Firefox accounts exhausted or require re-authentication");
        Err(UpstreamError::NoAccount)
    }

    async fn fetch_pass_with_recovery(
        &self,
        account_id: &str,
        creds: &mut crate::accounts::AccountCredentials,
    ) -> std::result::Result<ProxyPass, GuardianError> {
        let mut refreshed = false;
        let mut activated = false;

        loop {
            match self.guardian.fetch_proxy_pass(&creds.access_token).await {
                Ok(pass) => return Ok(pass),
                Err(GuardianError::Unauthorized)
                    if !self.no_activation
                        && !refreshed
                        && !creds.refresh_token.is_empty() =>
                {
                    refreshed = true;
                    match self.fxa.refresh_oauth_token(&creds.refresh_token).await {
                        Ok(new_tokens) => {
                            {
                                let mut accs = self.accounts.lock().await;
                                let _ = accs.update_credentials(account_id, &new_tokens);
                            }
                            creds.access_token = new_tokens.access_token.clone();
                            if !new_tokens.refresh_token.is_empty() {
                                creds.refresh_token = new_tokens.refresh_token.clone();
                            }
                            continue;
                        }
                        Err(FxaError::Api {
                            status: 400 | 401, ..
                        }) => {
                            return Err(GuardianError::Unauthorized);
                        }
                        Err(e) => {
                            return Err(GuardianError::Transport(anyhow::anyhow!(
                                "transient OAuth refresh failure: {e}"
                            )));
                        }
                    }
                }
                Err(GuardianError::NotActivated { .. })
                    if !self.no_activation && !activated =>
                {
                    activated = true;
                    let entitlement = self.guardian.activate(&creds.access_token).await?;
                    if !entitlement.subscribed {
                        return Err(GuardianError::NotActivated { status: 403 });
                    }
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
    }
}
