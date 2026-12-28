//! Замер скорости туннеля (pingcheck B22): наличие `iperf3`, запуск и отмена.

use awgm_proto::error::Code;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;

use super::pingcheck::not_running;
use super::{ApiError, Raw, body, id};
use crate::tunnel::iperf::Goal;
use crate::tunnel::record::RecordError;
use crate::tunnel::speed::View;
use crate::tunnel::supervisor::{TunnelError, Tunnels};

pub(super) async fn view(State(t): State<Tunnels>) -> Json<View> {
    Json(t.world().speed.view())
}

pub(super) async fn start(State(t): State<Tunnels>, Path(s): Path<String>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    let goal: Goal = body(&b)?;
    let id = id(&s)?;
    let w = t.world();
    if w.store.get().tunnels.get(&id).is_none() {
        return Err(TunnelError::Record(RecordError::NotFound(id)).into());
    }
    if !w.speed.available() {
        return Err(ApiError::new(Code::Iperf3Missing, "iperf3 не установлен"));
    }
    let claim = w.speed.claim(id.clone(), goal.direction).ok_or_else(|| ApiError::new(Code::Conflict, "замер скорости уже идёт"))?;
    // После `claim`: остановку туннеля с этой минуты замер заметит сам.
    if !t.is_up(&id).await {
        return Err(not_running());
    }
    let snap = w.store.get();
    let link = snap.tunnels.get(&id).and_then(|t| t.link()).ok_or_else(not_running)?;
    claim.start(&goal, link.kernel());
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn cancel(State(t): State<Tunnels>) -> StatusCode {
    t.world().speed.cancel().await;
    StatusCode::NO_CONTENT
}
