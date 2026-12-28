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
use crate::tunnel::world::World;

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
    // Устройство — после `claim`: остановку туннеля с этой минуты замер заметит сам.
    launch(w, id.to_string(), &goal, async {
        let up = t.is_up(&id).await;
        w.store.get().tunnels.get(&id).and_then(|t| t.link()).filter(|_| up).map(|l| l.kernel().to_owned())
    })
    .await
}

/// Замер туннеля `id` через устройство `dev`; `None` — туннель не работает.
pub(super) async fn launch(w: &World, id: String, goal: &Goal, dev: impl Future<Output = Option<String>>) -> Result<StatusCode, ApiError> {
    if !w.speed.available() {
        return Err(ApiError::new(Code::Iperf3Missing, "iperf3 не установлен"));
    }
    let claim = w.speed.claim(id, goal.direction).ok_or_else(|| ApiError::new(Code::Conflict, "замер скорости уже идёт"))?;
    claim.start(goal, &dev.await.ok_or_else(not_running)?);
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn cancel(State(t): State<Tunnels>) -> StatusCode {
    t.world().speed.cancel().await;
    StatusCode::NO_CONTENT
}
