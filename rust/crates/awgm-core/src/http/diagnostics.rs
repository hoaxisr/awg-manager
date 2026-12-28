//! Диагностика (system B22, B23): запуск, ход и файл отчёта.

use awgm_proto::error::Code;
use axum::Json;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::Value;

use super::{ApiError, App, Raw, body};
use crate::diag::Client;
use crate::tunnel::record::{RecordError, TunnelId};
use crate::tunnel::supervisor::TunnelError;

pub(super) async fn view(State(a): State<App>) -> Json<Value> {
    Json(a.diag.view())
}

pub(super) async fn run(State(a): State<App>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Run {
        tunnel: Option<TunnelId>,
        #[serde(default)]
        client: Client,
    }
    let Run { tunnel, client } = body(&b)?;
    if !client.fits() {
        return Err(ApiError::new(Code::InvalidBody, "client: слишком длинное значение"));
    }
    if let Some(id) = &tunnel && !a.tunnels.world().store.get().tunnels.iter().any(|(t, _)| t == id) {
        return Err(TunnelError::Record(RecordError::NotFound(id.clone())).into());
    }
    if !a.diag.start(a.clone(), tunnel, client) {
        return Err(ApiError::new(Code::Conflict, "диагностика уже идёт"));
    }
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn report(State(a): State<App>) -> Result<Response, ApiError> {
    let b = a.diag.report().ok_or_else(|| ApiError::new(Code::NotFound, "отчёта ещё нет: запустите диагностику"))?;
    // Имя файла даёт ссылка панели.
    Ok(([(header::CONTENT_TYPE, "application/json"), (header::CONTENT_DISPOSITION, "attachment")], b).into_response())
}
