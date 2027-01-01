//! `/scan`, `/find-junk`, `/get-warp`.

use awgm_proto::body;
use awgm_proto::fail::Fail;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::State;
use axum::response::Json;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::get_warp::{GetWarpRequest, GetWarpStatus};
use crate::scanner::{
    FindJunkApplyRequest, FindJunkRequest, FindJunkStatus, ScanRequest, ScanStatus,
};
use awgm_proto::body::secret as secret_body;
use crate::warp::AwgParams;
use super::{require_ready, parse_optional_body, unix_now, salt_now};
use super::st::St;
use super::ops::spawn_op;

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StopRunRequest {
    #[serde(default)]
    run_id: Option<u64>,
}

pub(super) async fn scan_start(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<ScanStatus>, Fail> {
    require_ready(&st)?;
    let req: ScanRequest = parse_optional_body(b)?;
    let _turn = st.scanner.yield_auto().await;
    let status = st
        .scanner
        .start_scan(st.clone(), req, salt_now(), unix_now())
        .await?;
    Ok(Json(status))
}

pub(super) async fn scan_stop(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    let req: StopRunRequest = parse_optional_body(b)?;
    let _ = st.scanner.stop_scan_for_run(req.run_id).await;
    Ok(Json(json!({"stopped": true})))
}

pub(super) async fn find_junk_start(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<FindJunkStatus>, Fail> {
    require_ready(&st)?;
    let req: FindJunkRequest = parse_optional_body(b)?;
    let _turn = st.scanner.yield_auto().await;
    let status = st
        .scanner
        .start_find_junk(st.clone(), req, salt_now(), unix_now())
        .await?;
    Ok(Json(status))
}

pub(super) async fn find_junk_stop(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    let req: StopRunRequest = parse_optional_body(b)?;
    let _ = st.scanner.stop_find_junk_for_run(req.run_id).await;
    Ok(Json(json!({"stopped": true})))
}

pub(super) async fn find_junk_apply(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<AwgParams>, Fail> {
    require_ready(&st)?;
    let req: FindJunkApplyRequest = body::json(b)?;
    let applied = spawn_op(st, move |st| async move {
        let (applied, applied_status) = {
            let _lock = st.op_lock.lock().await;
            let coord = st.scanner.find_junk_coordinator_snapshot();
            let run_id = req.run_id;
            let (awg, applied_attempt) = st.update(move |d| coord.apply(&req, d)).await?;
            let status = st.scanner.mark_find_junk_applied(run_id, applied_attempt);
            (awg, status)
        };
        publish_applied(&st, "find_junk_applied", applied_status).await;
        Ok(applied)
    })
    .await?;
    Ok(Json(applied))
}

/// Маскировка сохранена; `applied` — серия, из которой её взяли.
pub(super) async fn publish_applied(st: &St, reason: &str, applied: Option<FindJunkStatus>) {
    st.publish(reason).await;
    if st.should_publish_streams()
        && let Some(status) = &applied
    {
        st.publish_find_junk_stream(status).await;
    }
}

pub(super) async fn get_warp_start(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<GetWarpStatus>, Fail> {
    require_ready(&st)?;
    let req: GetWarpRequest = secret_body(b)?;
    let _turn = st.scanner.yield_auto().await;
    let status = st
        .scanner
        .start_get_warp(st.clone(), req, salt_now(), unix_now())
        .await?;
    Ok(Json(status))
}

pub(super) async fn get_warp_stop(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    let req: StopRunRequest = parse_optional_body(b)?;
    let _ = st.scanner.stop_get_warp_for_run(req.run_id).await;
    Ok(Json(json!({"stopped": true})))
}
