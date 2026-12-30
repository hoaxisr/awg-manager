//! `/config`, `/autoswap`, `/export` и проверки туннелей по настройкам.

use awgm_proto::{body, log};
use awgm_proto::fail::Fail;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::State;
use axum::response::Json;
use serde::Deserialize;
use serde_json::json;

use crate::autoswap;
use crate::data::check_exclusions;
use crate::error::FreeVpnError;
use crate::runtime::{self, CoreWriteError, SnapshotDir};
use crate::warp::{
    self, AwgParams, ConfigPatch, ExportRequest, ExportResult, FreeVpnConfig, TargetMode,
};
use super::require_ready;
use super::st::St;
use super::ops::spawn_op;
use super::state::{AutoswapOut, autoswap_out};

pub(super) async fn config_post(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<FreeVpnConfig>, Fail> {
    require_ready(&st)?;
    let patch: ConfigPatch = body::json(b)?;
    let route_changed = patch.proton_api_route.is_some();
    let saved = spawn_op(st, move |st| async move {
        let saved = {
            let _lock = st.op_lock.lock().await;
            let new_colos = patch.exclude_colos.is_some();
            let saved = st.update(move |d| warp::apply_config_patch(d, patch)).await?;
            if new_colos {
                match st.snapshot(&st.data()).await {
                    Ok(snapshot) => sync_exclusions(&st, &snapshot).await,
                    // Настройка сохранена; проверку поправит следующее сведение.
                    Err(e) => log::warn(format_args!("проверка туннелей WARP не поправлена: {e}")),
                }
            }
            saved
        };
        if route_changed {
            st.proton_rt.note_reason_and_wake();
        }
        st.publish("config_saved").await;
        Ok(saved)
    })
    .await?;
    Ok(Json(saved))
}

fn no_autoswap() -> FreeVpnError {
    FreeVpnError::InvalidInput("автоподмена есть только у туннелей WARP и ProtonVPN, созданных здесь".to_owned())
}

/// Включает и выключает автоподмену у своего туннеля WARP или ProtonVPN.
pub(super) async fn autoswap_post(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<AutoswapOut>, Fail> {
    require_ready(&st)?;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        tunnel_id: String,
        enabled: bool,
    }
    let Body { tunnel_id: id, enabled } = body::json(b)?;
    let out = spawn_op(st, move |st| async move {
        if !st.auto().own.contains_key(&id) {
            return Err(no_autoswap());
        }
        if st.data().autoswap_off.contains(&id) == enabled {
            let key = id.clone();
            st.update(move |d| {
                if enabled {
                    d.autoswap_off.remove(&key);
                } else {
                    d.autoswap_off.insert(key);
                }
                Ok(())
            })
            .await?;
            // Включена у лежащего — ищет сразу; выключена — идущий поиск не нужен.
            st.signal(if enabled { autoswap::Signal::Sync } else { autoswap::Signal::Changed });
            st.publish("autoswap_switched").await;
        }
        let data = st.data();
        let auto = st.auto();
        // Удалён, пока переключали.
        autoswap_out(&data, &auto, &id).ok_or_else(no_autoswap)
    })
    .await?;
    Ok(Json(out))
}

/// Сверяет `check.excludeColos` своих WARP-туннелей с настройками и правит разошедшиеся — одним этим
/// полем (B65). Вызывается под `op_lock`. Отказ ядра — только в журнал и один раз: туннель работает и так,
/// а `tunnel.changed` приходит на каждый хук интерфейса.
pub(crate) async fn sync_exclusions(st: &St, snapshot: &SnapshotDir) {
    let data = st.data();
    for t in snapshot.tunnels().iter().filter(|t| t.owned && t.is_warp) {
        let Some(raw) = snapshot.raw_tunnel(t.mode, &t.id) else {
            continue;
        };
        // Операция уже записала туннель с нужным списком, а место сервера ещё нет.
        if data.colo_of(&t.id, &t.endpoint).is_none() && st.scanner.is_create_in_flight() {
            continue;
        }
        let want = check_exclusions(&data, &t.id, &t.endpoint);
        if raw.check.settings.exclude_colos == want {
            st.auto().refused.remove(&t.id);
            continue;
        }
        let again = st.auto().refused.get(&t.id).filter(|(list, _)| *list == want).cloned();
        if again.as_ref().is_some_and(|(_, definite)| *definite) {
            continue;
        }
        let body = json!({"check": {"excludeColos": want}});
        let res = tokio::select! {
            biased;
            () = st.fetch.stopped() => return,
            res = st.core.edit_tunnel(&raw.id, &body) => res,
        };
        if let Err(e) = res {
            if again.is_none() {
                log::warn(format_args!("проверка туннеля {} не поправлена: {e}", t.id));
            }
            let definite = matches!(runtime::write_error(e), CoreWriteError::Definite(_));
            st.auto().refused.insert(t.id.clone(), (want, definite));
        }
    }
}

/// `/export` только читает снимок состояния и не берёт `op_lock`.
pub(super) async fn export_post(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<ExportResult>, Fail> {
    require_ready(&st)?;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        endpoint: String,
        #[serde(default)]
        colo: String,
        #[serde(default)]
        protocol: String,
        #[serde(default)]
        mtu: u16,
        #[serde(default)]
        awg: Option<AwgParams>,
        #[serde(default)]
        target_id: String,
        #[serde(default)]
        mode: Option<TargetMode>,
    }
    let body: Body = body::json(b)?;
    let req = ExportRequest {
        endpoint: body.endpoint,
        colo: body.colo,
        protocol: body.protocol,
        mtu: body.mtu,
        awg: body.awg,
    };
    let data = st.data();
    let result = if body.target_id.trim().is_empty() {
        warp::export_conf(&data, &req)?
    } else {
        warp::export_tunnel_conf(
            &data,
            body.mode.unwrap_or(TargetMode::Kernel),
            body.target_id.trim(),
            &req,
        )?
    };
    Ok(Json(result))
}
