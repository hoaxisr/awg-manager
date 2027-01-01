//! `POST /adopt`: автоподмена у туннеля WARP, который пользователь завёл сам (B92).

use awgm_proto::body;
use awgm_proto::core::CoreError;
use awgm_proto::fail::Fail;
use awgm_proto::tunnel::Tunnel;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::response::Json;
use serde::{Deserialize, Serialize};

use super::guards::ensure_not_getting_warp;
use super::ops::spawn_account_op;
use super::st::St;
use super::state::{AutoswapOut, autoswap_out};
use super::{require_ready, unix_now};
use crate::autoswap::Signal;
use crate::error::FreeVpnError;
use crate::module;
use crate::runtime::{self, CoreWriteError, SnapshotDir};
use crate::scanner_exec::resolve_or_register_scan_account_cancellable;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AdoptRequest {
    tunnel_id: String,
    enabled: bool,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct AdoptOut {
    /// Строка `GET /state.autoswap`; нет — туннель возвращён.
    #[serde(flatten)]
    row: Option<AutoswapOut>,
    /// Туннель принят, но искать ему сервер пока нечем: запасного ключа получить не удалось.
    #[serde(skip_serializing_if = "Option::is_none")]
    key_error: Option<KeyError>,
}

#[derive(Serialize)]
struct KeyError {
    code: &'static str,
    message: String,
}

pub(super) async fn adopt_post(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<AdoptOut>, Fail> {
    require_ready(&st)?;
    let req: AdoptRequest = body::json(b)?;
    let out = spawn_account_op(st, None, move |st| async move {
        if req.enabled { adopt(&st, &req.tunnel_id).await } else { release(&st, &req.tunnel_id).await }
    })
    .await?;
    Ok(Json(out))
}

/// Туннель и снимок, где он есть. Созданный модулем не принимают и не возвращают.
async fn users_tunnel(st: &St, id: &str) -> Result<(SnapshotDir, Tunnel), FreeVpnError> {
    let snapshot = st.snapshot(&st.data()).await?;
    let tunnel = snapshot
        .raw_tunnel(id)
        .ok_or_else(|| FreeVpnError::TunnelGone(format!("туннель {id} не найден")))?;
    if runtime::is_created(&tunnel) {
        return Err(FreeVpnError::InvalidInput(format!("туннель {id} создан здесь: принимать его не нужно")));
    }
    Ok((snapshot, tunnel))
}

/// Ключ — до принятия: принятому туннелю поиск может понадобиться сразу. Занятому другим модулем ключ не
/// нужен: ему откажет ядро.
async fn adopt(st: &St, id: &str) -> Result<AdoptOut, FreeVpnError> {
    let (snapshot, tunnel) = users_tunnel(st, id).await?;
    if !snapshot.get_tunnel(None, id)?.is_warp {
        return Err(FreeVpnError::InvalidInput(format!("туннель {id} не относится к WARP")));
    }
    let adopted = runtime::is_adopted(&tunnel);
    let free = tunnel.created_by.is_none() && tunnel.adopted_by.is_none();
    let key = if adopted || free { spare_key(st, &snapshot).await.err() } else { None };
    if !adopted {
        ask(st, &tunnel, true).await?;
    }
    settle(st, Signal::Sync, "tunnel_adopted").await?;
    let data = st.data();
    let auto = st.auto();
    let row = autoswap_out(&data, &auto, id)
        .ok_or_else(|| FreeVpnError::TunnelGone(format!("туннель {id} не найден")))?;
    let key_error = key.map(|e| KeyError { code: e.code(), message: e.to_string() });
    Ok(AdoptOut { row: Some(row), key_error })
}

/// Свободный ключ для поиска автоподмены: сама она его не регистрирует, а ключа принятого туннеля у модуля
/// нет. Код — ручного поиска; ключ работающего туннеля не одалживается.
async fn spare_key(st: &St, snapshot: &SnapshotDir) -> Result<(), FreeVpnError> {
    let data = st.data();
    let label = "включение автоподмены";
    resolve_or_register_scan_account_cancellable(
        &st.scanner, st, &data, snapshot, None, None, None, unix_now(), label, false,
    )
    .await
    .map(drop)
}

/// Туннель возвращается таким, какой он есть. Сначала ядро: откажет — история и место сервера целы.
async fn release(st: &St, id: &str) -> Result<AdoptOut, FreeVpnError> {
    let _turn = st.scanner.yield_auto().await;
    let lock = st.op_lock.lock().await;
    let (_, tunnel) = users_tunnel(st, id).await?;
    if !runtime::is_adopted(&tunnel) {
        return Ok(AdoptOut::default());
    }
    ensure_not_getting_warp(st)?;
    ask(st, &tunnel, false).await?;
    drop(lock);
    settle(st, Signal::Changed, "tunnel_released").await?;
    Ok(AdoptOut::default())
}

/// Просит ядро принять либо вернуть туннель. Ответа нет — один раз перечитывает, чей он.
async fn ask(st: &St, tunnel: &Tunnel, take: bool) -> Result<(), FreeVpnError> {
    let id = &tunnel.id;
    let res = if take { st.core.adopt_tunnel(id).await } else { st.core.release_tunnel(id).await };
    let err = match res {
        Ok(()) => return Ok(()),
        Err(CoreError::Api { status: 409, body }) => {
            let holder = body.details.as_ref().and_then(|d| d["holder"].as_str()).map(str::to_owned);
            return Err(match holder {
                Some(holder) => FreeVpnError::Held { message: body.message, holder },
                None => FreeVpnError::Conflict(body.message),
            });
        }
        Err(e) => match runtime::write_error(e) {
            CoreWriteError::Definite(err) => return Err(err),
            CoreWriteError::Ambiguous(err) => err,
        },
    };
    let unknown = |why: &str| FreeVpnError::OutcomeUnknown(format!("неизвестно, кто ведёт туннель {id}: {why}"));
    let now = st.reread_tunnel(&id.to_string(), &unknown).await?;
    if runtime::is_adopted(&now) == take { Ok(()) } else { Err(err) }
}

/// Сводит файл и автоподмену с тем, что решило ядро.
async fn settle(st: &St, signal: Signal, reason: &str) -> Result<(), FreeVpnError> {
    module::converge(st).await?;
    st.signal(signal);
    st.publish(reason).await;
    Ok(())
}
