//! HTTP API модуля `freevpn` за прокси ядра (`/api/m/freevpn/*`, WARP + сканер и маскировка).
//! Ответы — голый JSON (`camelCase`), ошибки — `{"code","message","details"?}` без секретов.
//! Все мутирующие операции вынесены в `tokio::spawn`, чтобы переживать обрыв запроса клиентом.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use awgm_proto::body;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::routes::{refusals, same_version};
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::routing::{get, post};
use serde::de::DeserializeOwned;
use serde_json::json;

use crate::error::FreeVpnError;
use crate::fetch::{self, FetchRoute};
use crate::scanner_exec::unix_now;

mod account;
mod adopt;
mod apply;
mod config;
mod create;
mod guards;
mod masking;
mod ops;
mod proton;
mod rekey;
mod scanner;
mod st;
mod state;
mod status;
mod swap;

pub use st::St;
#[cfg(test)]
use ops::spawn_op;
pub(crate) use guards::ensure_not_getting_warp;
use state::{state_get, targets_get};
use account::{account_register, account_import, account_license, account_address, account_delete};
use adopt::adopt_post;
use config::{config_post, autoswap_post, export_post};
pub(crate) use config::sync_exclusions;
use apply::apply_post;
use masking::masking_post;
pub(crate) use create::{WarpCreateOptions, warp_create_unified};
pub(crate) use rekey::swap_with_new_key;
pub(crate) use swap::{SwapStep, SwapBy, AutoPut, GetWarpPut, warp_swap_unified, return_server};
use proton::{proton_connect, proton_import, proton_refresh, proton_ping, proton_delete};
use scanner::{scan_start, scan_stop, find_junk_start, find_junk_stop, find_junk_apply, get_warp_start, get_warp_stop};
use status::status;

pub const NAME: &str = "freevpn";
pub const RESOURCE_STATE: &str = "freevpn.state";
pub const STREAM_SCAN: &str = "freevpn.scan";
pub const STREAM_FIND_JUNK: &str = "freevpn.find_junk";
pub const STREAM_GET_WARP: &str = "freevpn.get_warp";
pub const STATUS_PATH: &str = "/api/m/freevpn/status";

/// Маршрут запросов к Cloudflare или Proton: интерфейс ядра и DNS; `None` — из настроек.
pub(crate) type Route = Option<(String, Vec<String>)>;

pub fn router(st: St) -> Router {
    let app = Router::new()
        .route(STATUS_PATH, get(status))
        .route("/api/m/freevpn/state", get(state_get))
        .route("/api/m/freevpn/card", get(crate::card::get))
        .route("/api/m/freevpn/targets", get(targets_get))
        .route("/api/m/freevpn/account/register", post(account_register))
        .route("/api/m/freevpn/account/import", post(account_import))
        .route("/api/m/freevpn/account/license", post(account_license))
        .route("/api/m/freevpn/account/address", post(account_address))
        .route("/api/m/freevpn/account/delete", post(account_delete))
        .route("/api/m/freevpn/apply", post(apply_post))
        .route("/api/m/freevpn/masking", post(masking_post))
        .route("/api/m/freevpn/export", post(export_post))
        .route("/api/m/freevpn/config", post(config_post))
        .route("/api/m/freevpn/proton/connect", post(proton_connect))
        .route("/api/m/freevpn/proton/import", post(proton_import))
        .route("/api/m/freevpn/proton/refresh", post(proton_refresh))
        .route("/api/m/freevpn/proton/ping", post(proton_ping))
        .route("/api/m/freevpn/proton/delete", post(proton_delete))
        .route("/api/m/freevpn/autoswap", post(autoswap_post))
        .route("/api/m/freevpn/adopt", post(adopt_post))
        .route("/api/m/freevpn/scan/start", post(scan_start))
        .route("/api/m/freevpn/scan/stop", post(scan_stop))
        .route("/api/m/freevpn/find-junk/start", post(find_junk_start))
        .route("/api/m/freevpn/find-junk/stop", post(find_junk_stop))
        .route("/api/m/freevpn/find-junk/apply", post(find_junk_apply))
        .route("/api/m/freevpn/get-warp/start", post(get_warp_start))
        .route("/api/m/freevpn/get-warp/stop", post(get_warp_stop));
    same_version(refusals(app)).with_state(st)
}

impl From<FreeVpnError> for Fail {
    fn from(e: FreeVpnError) -> Self {
        let fail = Fail::module(e.http_status(), e.code(), e.to_string());
        match e {
            FreeVpnError::KeyInUse { tunnels, .. } => fail.with_details(json!({"tunnels": tunnels})),
            FreeVpnError::AddressInUse { tunnels, .. } if !tunnels.is_empty() => {
                fail.with_details(json!({"tunnels": tunnels}))
            }
            FreeVpnError::Held { holder, .. } => fail.with_details(json!({"holder": holder})),
            FreeVpnError::BadConf { conf, .. } => fail.with_details(json!({"conf": conf})),
            _ => fail,
        }
    }
}

pub(crate) fn require_ready(st: &St) -> Result<(), Fail> {
    if st.ready.load(Ordering::SeqCst) {
        return Ok(());
    }
    Err(
        Fail::common(Code::Unavailable, "модуль ещё не готов")
            .with_details(json!({"state": "starting"})),
    )
}

fn parse_optional_body<T: DeserializeOwned + Default>(
    b: Result<Bytes, BytesRejection>,
) -> Result<T, Fail> {
    let bytes = body::raw(b)?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    body::json(Ok(bytes))
}

fn next_seq() -> u64 {
    static SEQ: AtomicU32 = AtomicU32::new(1);
    SEQ.fetch_add(1, Ordering::Relaxed).into()
}

pub(crate) fn salt_now() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    nanos.wrapping_mul(1_000_003).wrapping_add(next_seq())
}

fn parse_optional_route(
    raw_ifname: &str,
    raw_dns: &[String],
) -> Result<Option<(String, Vec<String>)>, Fail> {
    fetch::validate_interface_route(raw_ifname, raw_dns)
        .map_err(|e| FreeVpnError::InvalidInput(e).into())
}

/// Маршрут берётся только из текущего запроса или из настроек: `config.warpApiRoute` у Cloudflare,
/// `config.protonApiRoute` у Proton.
pub(crate) fn effective_route(
    explicit: Option<(String, Vec<String>)>,
    saved: &Option<FetchRoute>,
) -> Option<(String, Vec<String>)> {
    explicit.or_else(|| saved.as_ref().map(FetchRoute::to_tuple))
}

#[cfg(test)]
pub(crate) mod tests;
