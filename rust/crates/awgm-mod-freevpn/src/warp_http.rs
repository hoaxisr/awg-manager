//! Единый асинхронный HTTP-путь Cloudflare WARP поверх [`crate::fetch::FetchClient`].
//!
//! Реализует контракт Go-клиента (`internal/warpscout/account.go` и `service.go`):
//! переход на запасной хост `api.cloudflareclient.com` при сетевых ошибках, TLS, 403, 429, 5xx,
//! запрет передачи токена на пользовательский relay, долговечные черновики `pendingRegister`
//! и `pendingKey` до подтверждения Cloudflare, двухфазную привязку лицензии `PUT` + `GET /account`,
//! сохранение нового аккаунта при неудаче переноса лицензии (B5) и срок запроса 15 с.

use std::collections::BTreeSet;
use std::future::Future;
use std::io::Read;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use awgm_proto::log;
use awgm_store::StoreHandle;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::data::{ModuleData, PendingCreate, PendingKey, read_store, same_account_identity, update_store};
use crate::error::FreeVpnError;
use crate::fetch::{FetchClient, FetchError, FetchRequest};
use crate::warp::{
    self, API_BASE_ALT, API_BASE_PRIMARY, AccountMeta, ApplyRequest, CloudflareApiError,
    DEFAULT_TUNNEL_IPV4, LicenseWarning, Protocol, PublicWarpAccount, RegisterRequest,
    TokenOrigin, TunnelRef, WarpAccount, WarpCreatePlan,
};

mod register;
mod license;
mod retire;
mod account;
mod create_new;
mod draft;
use license::{put_license_with_fallback, verify_license_meta};
use retire::cleanup_failed_new_registration;
use register::{NewRegInput, register_new_persisted};
pub(crate) use register::register_persisted_slot;
pub use license::{LicenseSlot, set_license};
pub use retire::{retire_account, retire_account_confirmed};
pub use account::register_account;
pub(crate) use create_new::{prepare_create_new_account_with_options, rollback_and_clear_pending_create};
pub use create_new::prepare_create_new_account;
pub(crate) use draft::{DraftParams, register_draft};

const CF_CLIENT_VERSION: &str = "a-6.11-2223";
const CF_USER_AGENT: &str = "okhttp/3.12.1";
/// Срок HTTP-запроса к Cloudflare WARP API (как в 2.x).
pub const WARP_API_TIMEOUT_SEC: u64 = 15;
const WARP_API_MAX_BYTES: u64 = 64 << 10;

/// Входные параметры регистрации или перевыпуска основного слота WARP.
pub struct RegisterParams<'a> {
    pub tunnels: &'a [TunnelRef],
    pub req: &'a RegisterRequest,
    pub secret: [u8; 32],
    pub now_unix: i64,
    pub route: Option<(String, Vec<String>)>,
}

/// Входные параметры создания нового туннеля с выделенной регистрацией (`reuseAccount=false`).
pub struct CreateNewParams<'a> {
    pub tunnels: &'a [TunnelRef],
    pub used_ipv4: &'a [String],
    pub req: &'a ApplyRequest,
    pub secret: [u8; 32],
    pub now_unix: i64,
    pub route: Option<(String, Vec<String>)>,
}

struct ApiCall<'a> {
    method: &'a str,
    base: &'a str,
    path: &'a str,
    token: &'a str,
    body_json: Option<&'a str>,
    is_license_request: bool,
    route: Option<&'a (String, Vec<String>)>,
}

enum PersistTarget {
    PendingRegister { custom_ipv4: Option<String> },
    PendingTunnel { custom_ipv4: Option<String> },
}

#[derive(Clone, Copy)]
enum PendingSlot {
    Register,
    Create,
}

enum RegStepError {
    Api(CloudflareApiError),
    Storage(FreeVpnError),
}

fn is_official_base(base: &str) -> bool {
    let base = base.trim().trim_end_matches('/');
    base == API_BASE_PRIMARY.trim_end_matches('/') || base == API_BASE_ALT.trim_end_matches('/')
}

fn token_origin_for_base(base: &str) -> TokenOrigin {
    if is_official_base(base) {
        TokenOrigin::Official
    } else {
        TokenOrigin::CustomRelay(base.trim_end_matches('/').to_owned())
    }
}

fn cf_unknown_origin_error() -> CloudflareApiError {
    CloudflareApiError::Parse(
        "происхождение токена WARP не зафиксировано — перевыпустите аккаунт".to_owned(),
    )
}

fn bases_for_request_relay(relay_base: &str) -> Vec<String> {
    let relay = relay_base.trim();
    let primary = if relay.is_empty() {
        API_BASE_PRIMARY
    } else {
        relay
    };
    let mut bases = vec![primary.to_owned()];
    if let Some(alt) = warp::alt_api_base_for(primary, relay, API_BASE_ALT)
        && !bases.iter().any(|b| b == &alt)
    {
        bases.push(alt);
    }
    bases
}

fn bases_for_origin(origin: &TokenOrigin) -> Result<Vec<String>, CloudflareApiError> {
    match origin {
        TokenOrigin::Official => Ok(bases_for_request_relay("")),
        TokenOrigin::CustomRelay(base) => {
            let trimmed = base.trim().trim_end_matches('/');
            if trimmed.is_empty() {
                return Err(cf_unknown_origin_error());
            }
            Ok(vec![trimmed.to_owned()])
        }
        TokenOrigin::Unknown => Err(cf_unknown_origin_error()),
    }
}

async fn api_request_once(
    fetch: &FetchClient,
    call: ApiCall<'_>,
) -> Result<String, CloudflareApiError> {
    let url = format!(
        "{}/{}",
        call.base.trim_end_matches('/'),
        call.path.trim_start_matches('/')
    );
    let auth = if call.token.is_empty() {
        None
    } else {
        Some(format!("Bearer {}", call.token))
    };
    let mut headers: Vec<(&str, &str)> = vec![
        ("CF-Client-Version", CF_CLIENT_VERSION),
        ("User-Agent", CF_USER_AGENT),
        ("Accept", "application/json"),
    ];
    if call.body_json.is_some() {
        headers.push(("Content-Type", "application/json"));
    }
    if let Some(ref auth_val) = auth {
        headers.push(("Authorization", auth_val.as_str()));
    }
    let (status, _headers, body) = fetch
        .request(FetchRequest {
            method: call.method,
            url: &url,
            headers: &headers,
            body: call.body_json.unwrap_or(""),
            route: call.route,
            timeout_sec: Some(WARP_API_TIMEOUT_SEC),
            max_bytes: Some(WARP_API_MAX_BYTES),
        })
        .await
        .map_err(CloudflareApiError::from_fetch_error)?;
    if (200..300).contains(&status) {
        Ok(body)
    } else {
        Err(CloudflareApiError::from_response(
            status,
            body.as_bytes(),
            call.is_license_request,
        ))
    }
}

/// Единый цикл перебора хостов Cloudflare (`api.devices.cloudflare.com` → `api.cloudflareclient.com`).
async fn try_bases<'a, T, F, Fut>(bases: &'a [String], mut op: F) -> Result<T, CloudflareApiError>
where
    F: FnMut(usize, &'a str) -> Fut,
    Fut: Future<Output = Result<T, CloudflareApiError>>,
{
    let mut first_err = None;
    for (idx, base) in bases.iter().enumerate() {
        match op(idx, base.as_str()).await {
            Ok(val) => return Ok(val),
            Err(err) => {
                if !err.should_retry_fallback() {
                    return Err(err);
                }
                if idx + 1 >= bases.len() {
                    return Err(first_err.take().unwrap_or(err));
                }
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }
    Err(first_err.unwrap_or_else(|| CloudflareApiError::Transport {
        message: "нет доступного адреса Cloudflare API".to_owned(),
        retryable: false,
        ambiguous: false,
        cancelled: false,
    }))
}

/// Получает 32 байта энтропии из `/dev/urandom`.
pub fn random_secret_bytes() -> Result<[u8; 32], FreeVpnError> {
    let mut bytes = [0u8; 32];
    let mut file = std::fs::File::open("/dev/urandom").map_err(|e| {
        FreeVpnError::Storage(format!(
            "системный генератор случайных чисел недоступен: {e}"
        ))
    })?;
    file.read_exact(&mut bytes).map_err(|e| {
        FreeVpnError::Storage(format!("не удалось получить случайные байты: {e}"))
    })?;
    Ok(bytes)
}
