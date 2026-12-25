//! Воркер исполнителя `awgm-firefox` для локального loopback SOCKS5/HTTP CONNECT прокси.
//!
//! Поток: строгий разбор недоверенного JSON → одноразовый каталог `0700` строго внутри
//! `AWGM_RUN_DIR`/`TMPDIR` → разрешение OAuth (`access_token`, `refresh_token` или
//! `session_token` без паролей FxA и без профилей браузера) + проверка у Guardian →
//! привязка `ProxyServer` строго к loopback (без TOCTOU на порте `0`) → единственный
//! `ready.send` с безопасными сведениями о портах и транспорте → ожидание `stop`
//! или отказа задачи прокси. Секреты затираются и никогда не попадают в `stdout`/`stderr`.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};
use tokio::sync::oneshot::{Receiver, Sender};
use tokio::task::JoinHandle;
use zeroize::Zeroize;

use crate::accounts::sanitize_id;
use crate::cancel::CancelToken;
use crate::config::{RuntimeConfig, TransportMode};
use crate::fxa::{FxaClient, OAuthTokens, hex_decode};
use crate::guardian::{GuardianClient, GuardianError, ProxyUsage, now_unix};
use crate::http_client::HttpClient;
use crate::proxy::{ProxyAuth, ProxyServer};
use crate::upstream::UpstreamController;

const MAX_TOKEN_BYTES: usize = 8 * 1024;
const MAX_TOKEN_LIFETIME_SECS: i64 = 366 * 24 * 60 * 60;
const MAX_IDENTITY_BYTES: usize = 256;
const MAX_AUTH_BYTES: usize = 255;
const MAX_COUNTRY_BYTES: usize = 64;
/// Общий бюджет времени на всю стартовую цепочку авторизации и проверки (FxA, Guardian
/// и однократная активация). Строго меньше `START_TIMEOUT = 25 с` модуля и 20 с таймаута
/// `HttpClient`, чтобы исполнитель всегда успел отдать точный статический код отказа.
const STARTUP_AUTH_BUDGET: Duration = Duration::from_secs(18);
const STOP_TIMEOUT: Duration = Duration::from_millis(1500);
const ABORT_TIMEOUT: Duration = Duration::from_millis(300);
const TEMP_PREFIX: &str = "awgm-firefox-worker-";

struct ParsedConfig {
    listen: SocketAddr,
    country: String,
    transport: TransportMode,
    pool_size: usize,
    tls_fragment: bool,
    quota_threshold_pct: u8,
    username: String,
    password: String,
    access_token: String,
    refresh_token: String,
    session_token: String,
    expires_in: i64,
    access_expired: bool,
    email: String,
    uid: String,
    no_activation: bool,
    #[cfg(test)]
    test_endpoints: TestEndpoints,
}

impl Drop for ParsedConfig {
    fn drop(&mut self) {
        self.password.zeroize();
        self.access_token.zeroize();
        self.refresh_token.zeroize();
        self.session_token.zeroize();
    }
}

#[cfg(test)]
#[derive(Default)]
struct TestEndpoints {
    guardian: Option<String>,
    serverlist: Option<String>,
    fxa: Option<String>,
    fxa_oauth: Option<String>,
}

struct Prepared {
    ctrl: Arc<UpstreamController>,
    proxy: ProxyServer,
    listen: SocketAddr,
    transport: TransportMode,
    state_dir: TempDataDir,
}

/// Одноразовый каталог состояния с правами `0700` внутри `AWGM_RUN_DIR`/`TMPDIR`.
struct TempDataDir {
    path: PathBuf,
}

static TEMP_SEQ: AtomicUsize = AtomicUsize::new(0);

impl TempDataDir {
    fn create() -> Result<Self, &'static str> {
        let base = std::env::var_os("AWGM_RUN_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for _ in 0..8 {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("{TEMP_PREFIX}{pid}-{nanos}-{seq}"));
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        if std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                            .is_err()
                        {
                            let _ = std::fs::remove_dir_all(&path);
                            return Err("temp_dir_failed");
                        }
                    }
                    return Ok(Self { path });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err("temp_dir_failed"),
            }
        }
        Err("temp_dir_failed")
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDataDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Запускает воркер. `ready` получает ровно одно сообщение только после
/// реальной авторизации и привязки loopback-слушателя; при `stop` слушатель
/// и задачи освобождаются не позднее 2 с. Все ошибки — статические коды.
pub async fn run(
    config: Value,
    ready: Sender<Value>,
    stop: Receiver<()>,
) -> Result<(), &'static str> {
    let parsed = parse_config(config)?;
    let mut stop = stop;

    let prepared = {
        let starting = start_service(parsed);
        tokio::pin!(starting);
        tokio::select! {
            biased;
            _ = &mut stop => return Ok(()),
            result = &mut starting => result?,
        }
    };

    let Prepared {
        ctrl,
        proxy,
        listen,
        transport,
        state_dir,
    } = prepared;
    let token = CancelToken::new();
    let serve_token = token.clone();
    let mut task = tokio::spawn(async move {
        proxy.serve(serve_token).await;
    });

    let host = listen.ip().to_string();
    let port = listen.port();
    let info = serde_json::json!({
        "socks5_host": &host,
        "socks5_port": port,
        "http_connect_host": &host,
        "http_connect_port": port,
        "listen": listen.to_string(),
        "transport": transport.as_str(),
    });

    if ready.send(info).is_err() {
        let _ = shutdown_proxy(token, &mut task).await;
        drop(ctrl);
        drop(state_dir);
        return Err("ready_failed");
    }

    let stopped = tokio::select! {
        biased;
        _ = &mut stop => true,
        _ = &mut task => false,
    };
    if stopped {
        let result = shutdown_proxy(token, &mut task).await;
        drop(ctrl);
        drop(state_dir);
        result
    } else {
        token.cancel();
        drop(ctrl);
        drop(state_dir);
        Err("proxy_failed")
    }
}

async fn start_service(parsed: ParsedConfig) -> Result<Prepared, &'static str> {
    let state_dir = TempDataDir::create()?;

    let runtime = RuntimeConfig {
        listen: parsed.listen.to_string(),
        data_dir: state_dir.path().to_path_buf(),
        country: parsed.country.clone(),
        transport: parsed.transport,
        username: parsed.username.clone(),
        password: zeroize::Zeroizing::new(parsed.password.clone()),
        quota_threshold_pct: parsed.quota_threshold_pct,
        pool_size: parsed.pool_size,
        tls_fragment: parsed.tls_fragment,
        no_activation: parsed.no_activation,
        #[cfg(test)]
        fxa_endpoint: crate::config::DEFAULT_FXA_ENDPOINT.to_string(),
        #[cfg(test)]
        fxa_oauth_token_url: crate::config::DEFAULT_FXA_OAUTH_TOKEN_URL.to_string(),
        #[cfg(test)]
        guardian_endpoint: crate::config::DEFAULT_GUARDIAN_ENDPOINT.to_string(),
        #[cfg(test)]
        serverlist_url: crate::config::DEFAULT_SERVERLIST_URL.to_string(),
    };
    #[cfg(test)]
    let mut runtime = runtime;

    #[cfg(test)]
    {
        apply_loopback_override(
            &mut runtime.guardian_endpoint,
            parsed.test_endpoints.guardian.as_deref(),
        )?;
        apply_loopback_override(
            &mut runtime.serverlist_url,
            parsed.test_endpoints.serverlist.as_deref(),
        )?;
        apply_loopback_override(
            &mut runtime.fxa_endpoint,
            parsed.test_endpoints.fxa.as_deref(),
        )?;
        apply_loopback_override(
            &mut runtime.fxa_oauth_token_url,
            parsed.test_endpoints.fxa_oauth.as_deref(),
        )?;
    }
    runtime.validate().map_err(|_| "invalid_config")?;

    let http = HttpClient::new(runtime.tls_fragment);
    let fxa = FxaClient::new(
        http.clone(),
        runtime.fxa_endpoint().to_string(),
        runtime.fxa_oauth_token_url().to_string(),
    );
    let guardian = GuardianClient::new(http, runtime.guardian_endpoint().to_string());

    let (tokens, usage) =
        resolve_and_probe_tokens(&fxa, &guardian, &parsed, STARTUP_AUTH_BUDGET).await?;
    drop(guardian);
    drop(fxa);

    let auth = runtime
        .auth_credentials()
        .map(|(username, password)| ProxyAuth {
            username: username.to_owned(),
            password: password.to_owned(),
        });
    let listen_str = runtime.listen.clone();
    let transport = runtime.transport;
    let ctrl = Arc::new(UpstreamController::new(runtime).map_err(|_| "controller_init_failed")?);

    let store_uid = derive_store_uid(&parsed.uid, &parsed.email);
    ctrl.upsert_account_with_usage(&parsed.email, &store_uid, &tokens, usage)
        .await
        .map_err(|_| "account_setup_failed")?;
    drop(tokens);

    if !ctrl.has_usable_account().await {
        return Err("account_unusable");
    }

    // Привязываем слушатель напрямую (без drop-and-rebind TOCTOU при порте 0).
    let proxy = ProxyServer::bind(&listen_str, Arc::clone(&ctrl), auth)
        .await
        .map_err(|_| "listen_failed")?;
    let actual_listen = proxy.local_addr().map_err(|_| "listen_failed")?;
    if !actual_listen.ip().is_loopback() || actual_listen.port() == 0 {
        return Err("listen_failed");
    }

    Ok(Prepared {
        ctrl,
        proxy,
        listen: actual_listen,
        transport,
        state_dir,
    })
}

fn derive_store_uid(uid: &str, email: &str) -> String {
    let candidate = sanitize_id(if !uid.is_empty() { uid } else { email });
    if !candidate.is_empty() {
        candidate
    } else {
        "firefox-vpn-oauth".to_owned()
    }
}

/// Разрешает OAuth-токены (прямой `access_token`, `refresh_token` или обмен `session_token`)
/// и проверяет учётную запись у Guardian в рамках единого общего бюджета `budget`
/// до привязки прокси и до `--ready-fd`.
async fn resolve_and_probe_tokens(
    fxa: &FxaClient,
    guardian: &GuardianClient,
    parsed: &ParsedConfig,
    budget: Duration,
) -> Result<(OAuthTokens, Option<ProxyUsage>), &'static str> {
    if parsed.no_activation
        && (parsed.access_token.is_empty()
            || parsed.access_expired
            || !parsed.refresh_token.is_empty()
            || !parsed.session_token.is_empty())
    {
        return Err("invalid_oauth");
    }
    let deadline = tokio::time::Instant::now() + budget;
    let mut tokens = if !parsed.access_token.is_empty() && !parsed.access_expired {
        OAuthTokens {
            access_token: parsed.access_token.clone(),
            refresh_token: parsed.refresh_token.clone(),
            expires_in: parsed.expires_in,
            scope: String::new(),
            token_type: "bearer".to_owned(),
        }
    } else if !parsed.refresh_token.is_empty() {
        tokio::time::timeout_at(deadline, fxa.refresh_oauth_token(&parsed.refresh_token))
            .await
            .map_err(|_| "fxa_timeout")?
            .map_err(|_| "fxa_refresh_failed")?
    } else {
        tokio::time::timeout_at(
            deadline,
            fxa.exchange_session_for_oauth(&parsed.session_token),
        )
        .await
        .map_err(|_| "fxa_timeout")?
        .map_err(|_| "fxa_exchange_failed")?
    };

    match probe_guardian(
        guardian,
        &tokens.access_token,
        deadline,
        parsed.no_activation,
    )
    .await
    {
        Ok(usage) => Ok((tokens, usage)),
        Err("oauth_rejected")
            if !parsed.no_activation
                && !parsed.access_token.is_empty()
                && !parsed.access_expired
                && !tokens.refresh_token.is_empty() =>
        {
            let refreshed =
                tokio::time::timeout_at(deadline, fxa.refresh_oauth_token(&tokens.refresh_token))
                    .await
                    .map_err(|_| "fxa_timeout")?
                    .map_err(|_| "fxa_refresh_failed")?;
            tokens = refreshed;
            let usage = probe_guardian(guardian, &tokens.access_token, deadline, false).await?;
            Ok((tokens, usage))
        }
        Err(code) => Err(code),
    }
}

async fn probe_guardian(
    guardian: &GuardianClient,
    access_token: &str,
    deadline: tokio::time::Instant,
    no_activation: bool,
) -> Result<Option<ProxyUsage>, &'static str> {
    let usage = tokio::time::timeout_at(deadline, guardian.fetch_usage(access_token))
        .await
        .map_err(|_| "guardian_timeout")?;
    match usage {
        Ok(Some(u)) if u.exhausted() => Err("oauth_quota_exhausted"),
        Ok(u) => Ok(u),
        Err(GuardianError::Unauthorized) => Err("oauth_rejected"),
        Err(GuardianError::QuotaExhausted { .. }) => Err("oauth_quota_exhausted"),
        Err(GuardianError::NotActivated { .. }) if no_activation => Err("guardian_not_activated"),
        Err(GuardianError::NotActivated { .. }) => {
            let activated = tokio::time::timeout_at(deadline, guardian.activate(access_token))
                .await
                .map_err(|_| "guardian_timeout")?;
            match activated {
                Ok(entitlement) => {
                    if !entitlement.subscribed {
                        return Err("guardian_not_activated");
                    }
                    Ok(None)
                }
                Err(err) => Err(guardian_error_code(err)),
            }
        }
        Err(err) => Err(guardian_error_code(err)),
    }
}

fn guardian_error_code(err: GuardianError) -> &'static str {
    match err {
        GuardianError::Unauthorized => "oauth_rejected",
        GuardianError::QuotaExhausted { .. } => "oauth_quota_exhausted",
        GuardianError::NotActivated { .. } => "guardian_not_activated",
        GuardianError::Api { status: 401 | 407 } => "oauth_rejected",
        GuardianError::Api { status: 403 | 404 } => "guardian_not_activated",
        GuardianError::Api { status: 429 } => "oauth_quota_exhausted",
        GuardianError::Api { status } if status >= 500 => "guardian_unavailable",
        GuardianError::Api { .. } => "guardian_rejected",
        GuardianError::Transport(_) => "guardian_unreachable",
    }
}

async fn shutdown_proxy(
    token: CancelToken,
    task: &mut JoinHandle<()>,
) -> Result<(), &'static str> {
    token.cancel();
    match tokio::time::timeout(STOP_TIMEOUT, &mut *task).await {
        Ok(_) => Ok(()),
        Err(_) => {
            task.abort();
            let _ = tokio::time::timeout(ABORT_TIMEOUT, &mut *task).await;
            Err("shutdown_timeout")
        }
    }
}

#[cfg(test)]
fn apply_loopback_override(slot: &mut String, raw: Option<&str>) -> Result<(), &'static str> {
    let Some(raw) = raw else {
        return Ok(());
    };
    let url = crate::http_client::ParsedUrl::parse(raw).map_err(|_| "invalid_config")?;
    if !crate::http_client::is_loopback_host(&url.host) {
        return Err("invalid_config");
    }
    *slot = raw.to_owned();
    Ok(())
}

fn parse_config(config: Value) -> Result<ParsedConfig, &'static str> {
    let Value::Object(mut obj) = config else {
        return Err("invalid_config");
    };

    let listen_val = take_one(&mut obj, &["listen"], "invalid_config")?;
    let country_val = take_one(&mut obj, &["country"], "invalid_config")?;
    let transport_val = take_one(&mut obj, &["transport"], "invalid_config")?;
    let pool_val = take_one(&mut obj, &["poolSize", "pool_size"], "invalid_config")?;
    let tls_fragment_val = take_one(&mut obj, &["tlsFragment", "tls_fragment"], "invalid_config")?;
    let quota_val = take_one(
        &mut obj,
        &["quotaThresholdPct", "quota_threshold_pct"],
        "invalid_config",
    )?;
    let username_val = take_one(&mut obj, &["username"], "invalid_auth")?;
    let password_val = take_one(&mut obj, &["password"], "invalid_auth")?;
    let oauth_val = take_one(
        &mut obj,
        &["oauth", "vpn_oauth", "vpnOauth"],
        "invalid_config",
    )?;
    let email_val = take_one(&mut obj, &["email"], "invalid_config")?;
    let uid_val = take_one(&mut obj, &["uid"], "invalid_config")?;
    let no_activation_val = take_one(
        &mut obj,
        &["no_activation", "noActivation"],
        "invalid_config",
    )?;

    #[cfg(test)]
    let test_endpoints = TestEndpoints {
        guardian: take_string(
            take_one(
                &mut obj,
                &["guardianEndpoint", "guardian_endpoint"],
                "invalid_config",
            )?,
            "invalid_config",
        )?,
        serverlist: take_string(
            take_one(
                &mut obj,
                &["serverlistUrl", "serverlist_url"],
                "invalid_config",
            )?,
            "invalid_config",
        )?,
        fxa: take_string(
            take_one(&mut obj, &["fxaEndpoint", "fxa_endpoint"], "invalid_config")?,
            "invalid_config",
        )?,
        fxa_oauth: take_string(
            take_one(
                &mut obj,
                &["fxaOauthTokenUrl", "fxa_oauth_token_url"],
                "invalid_config",
            )?,
            "invalid_config",
        )?,
    };

    if !obj.is_empty() {
        return Err("invalid_config");
    }
    let no_activation = match no_activation_val {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => value,
        Some(_) => return Err("invalid_config"),
    };
    let oauth_val = oauth_val.ok_or("invalid_config")?;

    let listen_raw =
        take_string(listen_val, "invalid_listen")?.unwrap_or_else(|| "127.0.0.1:0".to_owned());
    if listen_raw.is_empty()
        || listen_raw.len() > 128
        || listen_raw
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err("invalid_listen");
    }
    let listen: SocketAddr = listen_raw.parse().map_err(|_| "invalid_listen")?;
    if !listen.ip().is_loopback() {
        return Err("listen_not_loopback");
    }

    let country = match take_string(country_val, "invalid_country")? {
        Some(raw) => {
            if raw.len() > 256
                || raw.bytes().any(|b| b < 0x20 || b == 0x7f)
                || raw.trim().len() > MAX_COUNTRY_BYTES
            {
                return Err("invalid_country");
            }
            raw.trim().to_owned()
        }
        None => String::new(),
    };

    let transport = match take_string(transport_val, "invalid_transport")? {
        Some(raw) => {
            if raw.len() > 16 {
                return Err("invalid_transport");
            }
            TransportMode::parse(&raw).map_err(|_| "invalid_transport")?
        }
        None => TransportMode::H2,
    };

    let pool_size = match pool_val {
        None | Some(Value::Null) => 2usize,
        Some(Value::Number(n)) => {
            let value = n.as_u64().ok_or("invalid_pool_size")?;
            if !(1..=8).contains(&value) {
                return Err("invalid_pool_size");
            }
            value as usize
        }
        Some(_) => return Err("invalid_pool_size"),
    };

    let quota_threshold_pct = match quota_val {
        None | Some(Value::Null) => 95u8,
        Some(Value::Number(n)) => {
            let value = n.as_u64().ok_or("invalid_quota_threshold")?;
            if !(50..=99).contains(&value) {
                return Err("invalid_quota_threshold");
            }
            value as u8
        }
        Some(_) => return Err("invalid_quota_threshold"),
    };

    let tls_fragment = match tls_fragment_val {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => value,
        Some(_) => return Err("invalid_tls_fragment"),
    };

    let username = parse_auth_field(username_val)?;
    let password = parse_auth_field(password_val)?;
    if username.is_empty() != password.is_empty() {
        return Err("invalid_auth");
    }

    let (access_raw, refresh_raw, session_raw, expires_in, expires_at_unix) = match oauth_val {
        Value::String(token) => (token, String::new(), String::new(), 0i64, 0i64),
        Value::Object(mut oauth) => {
            let access_raw = match take_one(
                &mut oauth,
                &["access_token", "accessToken"],
                "invalid_oauth",
            )
            .map_err(|_| "invalid_oauth")?
            {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(value)) => value,
                Some(_) => return Err("invalid_oauth"),
            };
            let refresh_raw = match take_one(
                &mut oauth,
                &["refresh_token", "refreshToken"],
                "invalid_oauth",
            )
            .map_err(|_| "invalid_oauth")?
            {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(value)) => value,
                Some(_) => return Err("invalid_oauth"),
            };
            let session_raw = match take_one(
                &mut oauth,
                &["session_token", "sessionToken"],
                "invalid_oauth",
            )
            .map_err(|_| "invalid_oauth")?
            {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(value)) => value,
                Some(_) => return Err("invalid_oauth"),
            };
            let expires_in = parse_i64_field(
                take_one(&mut oauth, &["expires_in", "expiresIn"], "invalid_oauth")
                    .map_err(|_| "invalid_oauth")?,
                "invalid_oauth",
            )?;
            let expires_at_unix = parse_i64_field(
                take_one(
                    &mut oauth,
                    &["expires_at_unix", "expiresAtUnix"],
                    "invalid_oauth",
                )
                .map_err(|_| "invalid_oauth")?,
                "invalid_oauth",
            )?;
            let scope =
                take_one(&mut oauth, &["scope"], "invalid_oauth").map_err(|_| "invalid_oauth")?;
            let token_type = take_one(&mut oauth, &["token_type", "tokenType"], "invalid_oauth")
                .map_err(|_| "invalid_oauth")?;
            if !oauth.is_empty() {
                return Err("invalid_oauth");
            }
            validate_optional_label(scope)?;
            validate_optional_label(token_type)?;
            (
                access_raw,
                refresh_raw,
                session_raw,
                expires_in,
                expires_at_unix,
            )
        }
        _ => return Err("invalid_oauth"),
    };

    let access_token = validate_token(&access_raw, true)?;
    let refresh_token = validate_token(&refresh_raw, true)?;
    let session_token = validate_session_token(&session_raw)?;

    if access_token.is_empty() && refresh_token.is_empty() && session_token.is_empty() {
        return Err("invalid_oauth");
    }
    if no_activation
        && (access_token.is_empty()
            || !refresh_token.is_empty()
            || !session_token.is_empty())
    {
        return Err("invalid_oauth");
    }
    if !(0..=MAX_TOKEN_LIFETIME_SECS).contains(&expires_in) || expires_at_unix < 0 {
        return Err("invalid_oauth");
    }

    let now = now_unix();
    let mut access_expired = false;
    let expires_in = if expires_at_unix > 0 {
        if expires_at_unix <= now {
            if refresh_token.is_empty() && session_token.is_empty() {
                return Err("invalid_oauth");
            }
            access_expired = true;
            0
        } else {
            expires_at_unix
                .saturating_sub(now)
                .min(MAX_TOKEN_LIFETIME_SECS)
        }
    } else {
        expires_in
    };

    let email = parse_identity(email_val, "invalid_email")?;
    let mut uid = parse_identity(uid_val, "invalid_uid")?;
    if uid.is_empty() && email.is_empty() {
        uid = "firefox-vpn-oauth".to_owned();
    }

    Ok(ParsedConfig {
        listen,
        country,
        transport,
        pool_size,
        tls_fragment,
        quota_threshold_pct,
        username,
        password,
        access_token,
        refresh_token,
        session_token,
        expires_in,
        access_expired,
        email,
        uid,
        no_activation,
        #[cfg(test)]
        test_endpoints,
    })
}

fn take_one(
    obj: &mut Map<String, Value>,
    names: &[&str],
    duplicate: &'static str,
) -> Result<Option<Value>, &'static str> {
    let mut found = None;
    for name in names {
        if let Some(value) = obj.remove(*name) {
            if found.is_some() {
                return Err(duplicate);
            }
            found = Some(value);
        }
    }
    Ok(found)
}

fn take_string(value: Option<Value>, code: &'static str) -> Result<Option<String>, &'static str> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(code),
    }
}

fn parse_auth_field(value: Option<Value>) -> Result<String, &'static str> {
    match value {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => {
            if text.len() > MAX_AUTH_BYTES
                || text.bytes().any(|b| b < 0x20 || b == 0x7f || b == b':')
            {
                return Err("invalid_auth");
            }
            Ok(text)
        }
        Some(_) => Err("invalid_auth"),
    }
}

fn parse_i64_field(value: Option<Value>, code: &'static str) -> Result<i64, &'static str> {
    match value {
        None | Some(Value::Null) => Ok(0),
        Some(Value::Number(number)) => number.as_i64().ok_or(code),
        Some(_) => Err(code),
    }
}

fn validate_optional_label(value: Option<Value>) -> Result<(), &'static str> {
    match value {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(text)) => {
            if text.len() > 256 || text.bytes().any(|b| b < 0x20 || b == 0x7f) {
                Err("invalid_oauth")
            } else {
                Ok(())
            }
        }
        Some(_) => Err("invalid_oauth"),
    }
}

fn validate_token(raw: &str, allow_empty: bool) -> Result<String, &'static str> {
    if raw.is_empty() {
        return if allow_empty {
            Ok(String::new())
        } else {
            Err("invalid_oauth")
        };
    }
    if raw.len() > MAX_TOKEN_BYTES || !raw.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err("invalid_oauth");
    }
    Ok(raw.to_owned())
}

fn validate_session_token(raw: &str) -> Result<String, &'static str> {
    if raw.is_empty() {
        return Ok(String::new());
    }
    if raw.len() < 16 || raw.len() > 512 || hex_decode(raw).is_err() {
        return Err("invalid_oauth");
    }
    Ok(raw.to_owned())
}

fn parse_identity(value: Option<Value>, code: &'static str) -> Result<String, &'static str> {
    match value {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => {
            if text.len() > MAX_IDENTITY_BYTES || text.bytes().any(|b| b < 0x20 || b == 0x7f) {
                return Err(code);
            }
            Ok(text.trim().to_owned())
        }
        Some(_) => Err(code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::oneshot;

    const ACCESS_MARKER: &str = "test-access-token-marker";
    const REFRESH_MARKER: &str = "test-refresh-token-marker";

    fn base_config() -> Value {
        serde_json::json!({
            "listen": "127.0.0.1:0",
            "oauth": {
                "access_token": ACCESS_MARKER,
                "refresh_token": REFRESH_MARKER,
                "expires_in": 3600
            }
        })
    }

    fn config_with_endpoints(base: &str) -> Value {
        let mut cfg = base_config();
        let obj = cfg.as_object_mut().expect("объект конфигурации");
        obj.insert("guardianEndpoint".to_owned(), Value::String(base.to_owned()));
        obj.insert("fxaEndpoint".to_owned(), Value::String(base.to_owned()));
        obj.insert(
            "fxaOauthTokenUrl".to_owned(),
            Value::String(format!("{base}/v1/token")),
        );
        cfg
    }

    async fn run_invalid(config: Value) -> &'static str {
        let (ready_tx, mut ready_rx) = oneshot::channel();
        let (_stop_tx, stop_rx) = oneshot::channel();
        let result = tokio::time::timeout(Duration::from_secs(2), run(config, ready_tx, stop_rx))
            .await
            .expect("невалидный конфиг не должен доходить до сети");
        let code = result.expect_err("невалидный конфиг должен быть отклонён");
        assert!(ready_rx.try_recv().is_err(), "ready не должен отправляться");
        code
    }

    async fn spawn_mock_api<F>(handler: F) -> (String, JoinHandle<()>)
    where
        F: Fn(&str, &str, &str, &str) -> (u16, Vec<(&'static str, &'static str)>, String)
            + Send
            + Sync
            + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("привязка loopback-мока");
        let addr = listener.local_addr().expect("адрес мока");
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let h = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 2048];
                    let header_end = loop {
                        match stream.read(&mut buf).await {
                            Ok(0) => return,
                            Ok(n) => {
                                raw.extend_from_slice(&buf[..n]);
                                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                                    break pos + 4;
                                }
                                if raw.len() > 16 * 1024 {
                                    return;
                                }
                            }
                            Err(_) => return,
                        }
                    };
                    let head = String::from_utf8_lossy(&raw[..header_end - 4]).to_string();
                    let mut lines = head.split("\r\n");
                    let req_line = lines.next().unwrap_or("");
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("GET");
                    let path = parts.next().unwrap_or("/");
                    let mut auth = String::new();
                    let mut cl = 0usize;
                    for line in lines {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("authorization") {
                                auth = v.trim().to_owned();
                            } else if k.trim().eq_ignore_ascii_case("content-length") {
                                cl = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    let mut body = raw[header_end..].to_vec();
                    while body.len() < cl {
                        match stream.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => body.extend_from_slice(&buf[..n]),
                        }
                    }
                    body.truncate(cl);
                    let body_str = String::from_utf8_lossy(&body).to_string();
                    let (status, headers, resp_body) = h(method, path, &auth, &body_str);
                    let mut response = format!(
                        "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n",
                        resp_body.len()
                    );
                    for (name, value) in &headers {
                        response.push_str(&format!("{name}: {value}\r\n"));
                    }
                    response.push_str("\r\n");
                    response.push_str(&resp_body);
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        (format!("http://{addr}"), task)
    }

    #[tokio::test]
    async fn validation_rejects_untrusted_config_with_static_codes() {
        let with = |key: &str, value: Value| -> Value {
            let mut cfg = base_config();
            cfg.as_object_mut().unwrap().insert(key.to_owned(), value);
            cfg
        };
        let duplicate_alias: Value =
            serde_json::from_str(r#"{"listen":"127.0.0.1:0","oauth":"ok","vpn_oauth":"ok"}"#)
                .unwrap();
        let duplicate_no_activation: Value = serde_json::from_str(
            r#"{"listen":"127.0.0.1:0","oauth":{"access_token":"ok"},"no_activation":true,"noActivation":false}"#,
        )
        .unwrap();

        let cases = vec![
            (serde_json::json!(null), "invalid_config"),
            (serde_json::json!([]), "invalid_config"),
            (serde_json::json!({"listen": "127.0.0.1:0"}), "invalid_config"),
            (with("unknownField", serde_json::json!(true)), "invalid_config"),
            (duplicate_alias, "invalid_config"),
            (with("listen", serde_json::json!("0.0.0.0:10810")), "listen_not_loopback"),
            (with("listen", serde_json::json!("[::]:10810")), "listen_not_loopback"),
            (with("listen", serde_json::json!("localhost:10810")), "invalid_listen"),
            (with("transport", serde_json::json!("h3")), "invalid_transport"),
            (with("poolSize", serde_json::json!(0)), "invalid_pool_size"),
            (with("poolSize", serde_json::json!(9)), "invalid_pool_size"),
            (with("quotaThresholdPct", serde_json::json!(49)), "invalid_quota_threshold"),
            (with("quotaThresholdPct", serde_json::json!(100)), "invalid_quota_threshold"),
            (with("username", serde_json::json!("onlyuser")), "invalid_auth"),
            (with("password", serde_json::json!("onlypass")), "invalid_auth"),
            (with("oauth", serde_json::json!("")), "invalid_oauth"),
            (with("oauth", serde_json::json!({})), "invalid_oauth"),
            (with("oauth", serde_json::json!({"session_token": "not-hex"})), "invalid_oauth"),
            (with("oauth", serde_json::json!({"access_token": "ok", "expires_at_unix": 1})), "invalid_oauth"),
            (with("no_activation", serde_json::json!("true")), "invalid_config"),
            (with("no_activation", serde_json::json!(1)), "invalid_config"),
            (duplicate_no_activation, "invalid_config"),
        ];
        for (config, expected) in cases {
            assert_eq!(run_invalid(config).await, expected);
        }

        let mut cfg_noact_refresh = base_config();
        cfg_noact_refresh["no_activation"] = serde_json::json!(true);
        assert_eq!(run_invalid(cfg_noact_refresh).await, "invalid_oauth");

        let mut cfg_noact_session = config_with_endpoints("http://127.0.0.1:9");
        cfg_noact_session["no_activation"] = serde_json::json!(true);
        cfg_noact_session["oauth"] = serde_json::json!({"session_token": "ab".repeat(32)});
        assert_eq!(run_invalid(cfg_noact_session).await, "invalid_oauth");

        let mut cfg_noact_expired = config_with_endpoints("http://127.0.0.1:9");
        cfg_noact_expired["no_activation"] = serde_json::json!(true);
        cfg_noact_expired["oauth"] = serde_json::json!({
            "access_token": "expired-access",
            "refresh_token": "must-not-refresh",
            "expires_at_unix": 1
        });
        assert_eq!(run_invalid(cfg_noact_expired).await, "invalid_oauth");

        let mut cfg_noact_missing = config_with_endpoints("http://127.0.0.1:9");
        cfg_noact_missing["no_activation"] = serde_json::json!(true);
        cfg_noact_missing["oauth"] = serde_json::json!({});
        assert_eq!(run_invalid(cfg_noact_missing).await, "invalid_oauth");

        for alias in ["no_activation", "noActivation"] {
            let mut cfg = serde_json::json!({
                "listen": "127.0.0.1:0",
                "oauth": {"access_token": ACCESS_MARKER}
            });
            cfg[alias] = serde_json::json!(true);
            let parsed = parse_config(cfg).unwrap();
            assert!(parsed.no_activation);
        }
        let parsed_default = parse_config(base_config()).unwrap();
        assert!(!parsed_default.no_activation);
    }

    #[tokio::test]
    async fn stop_before_ready_returns_ok_without_ready() {
        let (ready_tx, mut ready_rx) = oneshot::channel();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        drop(stop_tx);
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            run(base_config(), ready_tx, stop_rx),
        )
        .await
        .expect("остановка до готовности должна быть быстрой");
        assert_eq!(result, Ok(()));
        assert!(ready_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn loopback_lifecycle_ready_socks5_auth_and_stop() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_c = Arc::clone(&seen);
        let (base, mock) = spawn_mock_api(move |method, path, auth, _body| {
            if method == "HEAD" && path == "/api/v1/fpn/token" {
                seen_c.lock().unwrap().push(auth.to_owned());
                return (200, vec![("X-Quota-Unlimited", "true")], String::new());
            }
            (404, vec![], String::new())
        })
        .await;

        let mut cfg = config_with_endpoints(&base);
        cfg["username"] = serde_json::json!("proxyuser");
        cfg["password"] = serde_json::json!("proxypass-secret");
        cfg["transport"] = serde_json::json!("h1");

        let (ready_tx, mut ready_rx) = oneshot::channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        let worker = tokio::spawn(run(cfg, ready_tx, stop_rx));

        let info = tokio::time::timeout(Duration::from_secs(5), &mut ready_rx)
            .await
            .unwrap()
            .unwrap();
        let host = info["socks5_host"].as_str().unwrap();
        let port = info["socks5_port"].as_u64().unwrap() as u16;
        assert_eq!(host, "127.0.0.1");
        assert_eq!(info["transport"].as_str(), Some("h1"));
        assert_eq!(info["http_connect_port"].as_u64(), Some(u64::from(port)));
        let ready_text = info.to_string();
        for secret in [ACCESS_MARKER, REFRESH_MARKER, "proxypass-secret"] {
            assert!(!ready_text.contains(secret), "секрет попал в ready");
        }

        // SOCKS5 с паролем: метод 0x00 отклонён (0xff), 0x02 принят.
        let mut socks = TcpStream::connect((host, port)).await.unwrap();
        socks.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
        let mut reply = [0u8; 2];
        socks.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [0x05, 0xff]);
        drop(socks);

        let mut socks2 = TcpStream::connect((host, port)).await.unwrap();
        socks2.write_all(&[0x05, 0x01, 0x02]).await.unwrap();
        socks2.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [0x05, 0x02]);
        let mut auth_msg = vec![0x01, 9];
        auth_msg.extend_from_slice(b"proxyuser");
        auth_msg.push(16);
        auth_msg.extend_from_slice(b"proxypass-secret");
        socks2.write_all(&auth_msg).await.unwrap();
        socks2.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [0x01, 0x00]);
        drop(socks2);

        stop_tx.send(()).unwrap();
        let joined = tokio::time::timeout(Duration::from_secs(2), worker)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(joined, Ok(()));

        let after_stop =
            tokio::time::timeout(Duration::from_secs(1), TcpStream::connect((host, port))).await;
        assert!(matches!(after_stop, Ok(Err(_))));
        mock.abort();
    }

    #[tokio::test]
    async fn guardian_403_triggers_single_activate_and_refresh_only_and_session_exchange_work() {
        let activated = Arc::new(AtomicUsize::new(0));
        let act_c = Arc::clone(&activated);
        let session_hex = "ab".repeat(32);

        let (base, mock) = spawn_mock_api(move |method, path, auth, body| {
            if method == "POST" && path == "/oauth/authorization" {
                assert!(auth.starts_with("Hawk id=\""));
                let v: Value = serde_json::from_str(body).unwrap();
                return (
                    200,
                    vec![],
                    serde_json::json!({"code": "pkce-code", "state": v["state"]}).to_string(),
                );
            }
            if method == "POST" && path == "/v1/token" {
                return (
                    200,
                    vec![],
                    serde_json::json!({
                        "access_token": "fresh-access-token",
                        "refresh_token": "fresh-refresh-token",
                        "expires_in": 3600
                    })
                    .to_string(),
                );
            }
            if method == "HEAD" && path == "/api/v1/fpn/token" {
                if auth == "Bearer needs-activate" && act_c.load(Ordering::SeqCst) == 0 {
                    return (404, vec![], String::new());
                }
                if auth == "Bearer fresh-access-token" || auth == "Bearer needs-activate" {
                    return (200, vec![("X-Quota-Unlimited", "true")], String::new());
                }
                return (401, vec![], String::new());
            }
            if method == "POST" && path == "/api/v1/fpn/activate" {
                act_c.fetch_add(1, Ordering::SeqCst);
                return (200, vec![], r#"{"subscribed":true}"#.to_owned());
            }
            (404, vec![], String::new())
        })
        .await;

        // 1. 404 на HEAD /api/v1/fpn/token -> 1 активация -> ready!
        let mut cfg_act = config_with_endpoints(&base);
        cfg_act["oauth"] = serde_json::json!({"access_token": "needs-activate"});
        let (rtx, rrx) = oneshot::channel();
        let (stx, srx) = oneshot::channel();
        let w = tokio::spawn(run(cfg_act, rtx, srx));
        let _ = tokio::time::timeout(Duration::from_secs(5), rrx)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(activated.load(Ordering::SeqCst), 1);
        stx.send(()).unwrap();
        assert_eq!(w.await.unwrap(), Ok(()));

        // 2. Refresh-only (без access_token) -> обмен через /v1/token -> ready!
        let mut cfg_ref = config_with_endpoints(&base);
        cfg_ref["oauth"] = serde_json::json!({"refresh_token": "only-refresh"});
        let (rtx, rrx) = oneshot::channel();
        let (stx, srx) = oneshot::channel();
        let w = tokio::spawn(run(cfg_ref, rtx, srx));
        let _ = tokio::time::timeout(Duration::from_secs(5), rrx)
            .await
            .unwrap()
            .unwrap();
        stx.send(()).unwrap();
        assert_eq!(w.await.unwrap(), Ok(()));

        // 3. Session-token -> Hawk + PKCE обмен -> ready!
        let mut cfg_sess = config_with_endpoints(&base);
        cfg_sess["oauth"] = serde_json::json!({"session_token": session_hex});
        let (rtx, rrx) = oneshot::channel();
        let (stx, srx) = oneshot::channel();
        let w = tokio::spawn(run(cfg_sess, rtx, srx));
        let _ = tokio::time::timeout(Duration::from_secs(5), rrx)
            .await
            .unwrap()
            .unwrap();
        stx.send(()).unwrap();
        assert_eq!(w.await.unwrap(), Ok(()));

        mock.abort();
    }

    #[tokio::test]
    async fn guardian_failures_are_static_and_do_not_emit_ready() {
        for (status, expected) in [
            (401u16, "oauth_rejected"),
            (429, "oauth_quota_exhausted"),
            (503, "guardian_unavailable"),
        ] {
            let (base, mock) = spawn_mock_api(move |_, _, _, _| (status, vec![], String::new())).await;
            let mut cfg = config_with_endpoints(&base);
            cfg["oauth"] = serde_json::json!({"access_token": "only-access"});
            let (ready_tx, mut ready_rx) = oneshot::channel();
            let (_stop_tx, stop_rx) = oneshot::channel();
            let result = tokio::time::timeout(Duration::from_secs(5), run(cfg, ready_tx, stop_rx))
                .await
                .unwrap();
            assert_eq!(result, Err(expected));
            assert!(ready_rx.try_recv().is_err());
            mock.abort();
        }
    }

    #[tokio::test]
    async fn activate_with_subscribed_false_and_single_probe_enforced() {
        let head_calls = Arc::new(AtomicUsize::new(0));
        let hc = Arc::clone(&head_calls);
        let (base, mock) = spawn_mock_api(move |method, path, auth, _body| {
            if method == "HEAD" && path == "/api/v1/fpn/token" {
                hc.fetch_add(1, Ordering::SeqCst);
                if auth == "Bearer ok-single-probe" {
                    return (200, vec![("X-Quota-Unlimited", "true")], String::new());
                }
                return (404, vec![], String::new());
            }
            if method == "POST" && path == "/api/v1/fpn/activate" {
                return (200, vec![], r#"{"subscribed":false}"#.to_owned());
            }
            (404, vec![], String::new())
        })
        .await;

        // 1. activate с subscribed=false обязан отказать до ready.
        let mut cfg_unsub = config_with_endpoints(&base);
        cfg_unsub["oauth"] = serde_json::json!({"access_token": "not-subscribed"});
        let (rtx, mut rrx) = oneshot::channel();
        let (_stx, srx) = oneshot::channel();
        let res = tokio::time::timeout(Duration::from_secs(5), run(cfg_unsub, rtx, srx))
            .await
            .unwrap();
        assert_eq!(res, Err("guardian_not_activated"));
        assert!(rrx.try_recv().is_err());

        // 2. Успешный старт делает ровно один HEAD /api/v1/fpn/token (без дубля в upsert).
        head_calls.store(0, Ordering::SeqCst);
        let mut cfg_ok = config_with_endpoints(&base);
        cfg_ok["oauth"] = serde_json::json!({"access_token": "ok-single-probe"});
        let (rtx, rrx) = oneshot::channel();
        let (stx, srx) = oneshot::channel();
        let w = tokio::spawn(run(cfg_ok, rtx, srx));
        let _ = tokio::time::timeout(Duration::from_secs(5), rrx)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(head_calls.load(Ordering::SeqCst), 1);
        stx.send(()).unwrap();
        assert_eq!(w.await.unwrap(), Ok(()));
        mock.abort();
    }

    #[tokio::test]
    async fn fxa_timeout_is_classified_distinctly_within_single_budget() {
        let ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = ln.local_addr().unwrap();
        let slow = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((s, _)) = ln.accept().await {
                held.push(s);
            }
        });
        let base = format!("http://{addr}");
        let http = HttpClient::new(false);
        let fxa = FxaClient::new(http.clone(), base.clone(), format!("{base}/v1/token"));
        let guardian = GuardianClient::new(http, base.clone());

        let parsed = parse_config(serde_json::json!({
            "listen": "127.0.0.1:0",
            "oauth": {"refresh_token": "slow-refresh"}
        }))
        .unwrap();
        let res =
            resolve_and_probe_tokens(&fxa, &guardian, &parsed, Duration::from_millis(120)).await;
        assert_eq!(res.err(), Some("fxa_timeout"));

        let parsed_g = parse_config(serde_json::json!({
            "listen": "127.0.0.1:0",
            "oauth": {"access_token": "slow-guardian"}
        }))
        .unwrap();
        let res_g =
            resolve_and_probe_tokens(&fxa, &guardian, &parsed_g, Duration::from_millis(120)).await;
        assert_eq!(res_g.err(), Some("guardian_timeout"));

        slow.abort();
    }

    #[tokio::test]
    async fn no_activation_fails_closed_without_activate_refresh_or_extra_requests() {
        let requests = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let status = Arc::new(AtomicUsize::new(404));
        let reqs = Arc::clone(&requests);
        let st = Arc::clone(&status);
        let (base, mock) = spawn_mock_api(move |method, path, auth, _body| {
            reqs.lock()
                .unwrap()
                .push((method.to_owned(), path.to_owned()));
            if method == "HEAD" && path == "/api/v1/fpn/token" {
                assert_eq!(auth, format!("Bearer {ACCESS_MARKER}"));
                return (st.load(Ordering::SeqCst) as u16, vec![], String::new());
            }
            if method == "POST" && path == "/api/v1/fpn/activate" {
                return (200, vec![], r#"{"subscribed":true}"#.to_owned());
            }
            if path == "/v1/token" || path == "/oauth/authorization" {
                return (
                    200,
                    vec![],
                    serde_json::json!({
                        "access_token": "unexpected-refresh-access",
                        "refresh_token": "unexpected-refresh",
                        "expires_in": 3600
                    })
                    .to_string(),
                );
            }
            (404, vec![], String::new())
        })
        .await;

        for code in [403usize, 404] {
            status.store(code, Ordering::SeqCst);
            requests.lock().unwrap().clear();
            let mut cfg = config_with_endpoints(&base);
            cfg["no_activation"] = serde_json::json!(true);
            cfg["oauth"] = serde_json::json!({"access_token": ACCESS_MARKER});
            let (ready_tx, mut ready_rx) = oneshot::channel();
            let (_stop_tx, stop_rx) = oneshot::channel();
            let result = tokio::time::timeout(Duration::from_secs(5), run(cfg, ready_tx, stop_rx))
                .await
                .expect("no_activation отказ должен быть быстрым");
            assert_eq!(result, Err("guardian_not_activated"));
            assert!(ready_rx.try_recv().is_err(), "ready не должен отправляться");
            assert_eq!(
                requests.lock().unwrap().as_slice(),
                &[("HEAD".to_owned(), "/api/v1/fpn/token".to_owned())],
                "ровно один HEAD /api/v1/fpn/token, без POST/refresh/refetch"
            );
            assert!(!format!("{result:?}").contains(ACCESS_MARKER));
        }

        // Неподходящий набор токенов с no_activation отклоняется до сети.
        requests.lock().unwrap().clear();
        for oauth in [
            serde_json::json!({"access_token": ACCESS_MARKER, "refresh_token": REFRESH_MARKER}),
            serde_json::json!({"refresh_token": REFRESH_MARKER}),
            serde_json::json!({"session_token": "ab".repeat(32)}),
            serde_json::json!({"access_token": ACCESS_MARKER, "expires_at_unix": 1, "refresh_token": REFRESH_MARKER}),
        ] {
            let mut cfg = config_with_endpoints(&base);
            cfg["no_activation"] = serde_json::json!(true);
            cfg["oauth"] = oauth;
            assert_eq!(run_invalid(cfg).await, "invalid_oauth");
        }
        assert!(
            requests.lock().unwrap().is_empty(),
            "отказ по конфигурации не должен делать сетевых запросов"
        );
        mock.abort();
    }
}
