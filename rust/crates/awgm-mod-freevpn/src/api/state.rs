//! `GET /state` и `GET /targets`.

use awgm_proto::fail::Fail;
use awgm_proto::ndms::FRESH;
use axum::extract::{RawQuery, State};
use axum::response::Json;
use serde::Serialize;

use crate::autoswap::{Auto, LastAttempt};
use crate::data::{HISTORY_MAX, ModuleData, SwapRecord};
use crate::get_warp::GetWarpStatus;
use crate::proton::PublicProtonAccount;
use crate::proton_http::{PROTON_ERR_CLOCK_SKEW, PROTON_ERR_NEED_KEY, RenewError};
use crate::scanner::{FindJunkStatus, ScanStatus, is_false};
use crate::warp::{FreeVpnConfig, PublicWarpAccount, TargetMode, TargetsSnapshot, WarpAccount};
use super::require_ready;
use super::st::St;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PublicTunnelAccount {
    tunnel_mode: TargetMode,
    tunnel_id: String,
    account: PublicWarpAccount,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StateOut {
    account: Option<PublicWarpAccount>,
    /// Cloudflare не подтвердил смену ключа: на его стороне может стоять уже новый.
    pub(super) key_change_unconfirmed: bool,
    tunnel_accounts: Vec<PublicTunnelAccount>,
    config: FreeVpnConfig,
    owned: Vec<String>,
    fetch_available: bool,
    scanner: ScanStatus,
    find_junk: FindJunkStatus,
    get_warp: GetWarpStatus,
    scanner_available: bool,
    ready: bool,
    proton: Option<PublicProtonAccount>,
    #[serde(skip_serializing_if = "String::is_empty")]
    proton_error: String,
    #[serde(skip_serializing_if = "str::is_empty")]
    proton_error_code: &'static str,
    /// Чем именно вызван отказ `protonErrorCode`: код, какой был бы у ручки `/proton/*`.
    #[serde(skip_serializing_if = "str::is_empty")]
    proton_error_cause: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    proton_move_error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    proton_move_error_code: String,
    autoswap: Vec<AutoswapOut>,
}

/// Автоподмена одного своего туннеля.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AutoswapOut {
    tunnel_id: String,
    /// Туннель пользователя, принятый модулем (B92).
    #[serde(skip_serializing_if = "is_false")]
    adopted: bool,
    enabled: bool,
    phase: &'static str,
    /// Через сколько серий провалов следующий поиск; нет — туннель не лежит, поиск уже идёт либо искать
    /// нечем.
    #[serde(skip_serializing_if = "Option::is_none")]
    next_in: Option<u32>,
    /// Попытки обрыва кончились (B82): автоподмена ждёт нового повода.
    #[serde(skip_serializing_if = "is_false")]
    exhausted: bool,
    /// Когда поставлен нынешний сервер, секунды Unix.
    #[serde(skip_serializing_if = "Option::is_none")]
    since: Option<u64>,
    /// Смен за всё время.
    total: u32,
    /// Последние смены, новые — первыми.
    swaps: Vec<SwapRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_attempt: Option<LastAttempt>,
}

/// `None` — у туннеля автоподмены нет: он чужой либо не WARP и не ProtonVPN.
pub(super) fn autoswap_out(data: &ModuleData, auto: &Auto, id: &str) -> Option<AutoswapOut> {
    let led = auto.own.get(id)?;
    let log = data.swaps.get(id);
    Some(AutoswapOut {
        tunnel_id: id.to_owned(),
        adopted: led.adopted,
        enabled: !data.autoswap_off.contains(id),
        phase: auto.book.phase(id),
        next_in: auto.book.next_in(id),
        exhausted: auto.book.is_exhausted(id),
        since: data.server_since(id, &led.server),
        total: log.map_or(0, |l| l.total),
        // `unsure` — внутреннее: следующее чтение туннеля решит, есть ли запись.
        swaps: log
            .map(|l| {
                let last = l.items.iter().rev().take(HISTORY_MAX);
                last.map(|r| SwapRecord { unsure: false, ..r.clone() }).collect()
            })
            .unwrap_or_default(),
        last_attempt: auto.last.get(id).cloned(),
    })
}

pub(super) async fn state_get(State(st): State<St>) -> Result<Json<StateOut>, Fail> {
    require_ready(&st)?;
    let data = st.data();
    let now = st.proton_rt.now_unix();
    let (mut renew_error, mut proton_move_error_code, mut proton_move_error) = st.proton_rt.errors();
    if let Some(p) = &data.proton {
        if !p.need_key.is_empty() {
            renew_error.text = p.need_key.clone();
            renew_error.code = PROTON_ERR_NEED_KEY;
        } else if renew_error.code == PROTON_ERR_CLOCK_SKEW && !p.is_expired(now) {
            renew_error = RenewError::default();
        }
        if p.old_keys.is_empty() {
            proton_move_error.clear();
            proton_move_error_code.clear();
        }
    } else {
        renew_error = RenewError::default();
        proton_move_error.clear();
        proton_move_error_code.clear();
    }
    let autoswap = {
        let auto = st.auto();
        auto.own.keys().filter_map(|id| autoswap_out(&data, &auto, id)).collect()
    };
    let out = StateOut {
        account: data.account.as_ref().map(WarpAccount::to_public),
        key_change_unconfirmed: data.pending_key.is_some(),
        tunnel_accounts: data
            .tunnel_accounts
            .iter()
            .map(|ta| PublicTunnelAccount {
                tunnel_mode: ta.tunnel_mode,
                tunnel_id: ta.tunnel_id.clone(),
                account: ta.account.to_public(),
            })
            .collect(),
        config: data.config,
        owned: data.owned,
        fetch_available: st.fetch.is_available(),
        scanner: st.scanner.scan_status(),
        find_junk: st.scanner.find_junk_status(),
        get_warp: st.scanner.get_warp_status(),
        scanner_available: st.scanner.is_available(),
        ready: true,
        proton: data.proton.as_ref().map(|p| p.to_public(now)),
        proton_error: renew_error.text,
        proton_error_code: renew_error.code,
        proton_error_cause: renew_error.cause,
        proton_move_error,
        proton_move_error_code,
        autoswap,
    };
    Ok(Json(out))
}

/// `?fresh=true` — страницу открыл человек: названия подключений роутера из нового списка.
pub(super) async fn targets_get(State(st): State<St>, RawQuery(query): RawQuery) -> Result<Json<TargetsSnapshot>, Fail> {
    require_ready(&st)?;
    let data = st.data();
    let snapshot = st.snapshot_with_routes(&data, query.as_deref() == Some(FRESH)).await?;
    let auto = st.auto();
    Ok(Json(snapshot.into_targets_snapshot(|id| auto.book.searching(id))))
}
