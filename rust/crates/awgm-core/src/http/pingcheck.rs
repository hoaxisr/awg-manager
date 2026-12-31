//! Проверки туннелей (pingcheck B18–B21): `/api/pingcheck*` и «Связность».

use std::str::FromStr;

use awgm_proto::check::TunnelCheck;
use awgm_proto::error::Code;
use awgm_proto::tunnel::AnyTunnelId;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

use super::{ApiError, Raw, body, id, param};
use crate::tunnel::checks::LogEntry;
use crate::tunnel::guest::Guests;
use crate::tunnel::probe::Outcome;
use crate::tunnel::supervisor::Tunnels;

pub(super) async fn checks(State(t): State<Tunnels>, State(g): State<Guests>) -> Response {
    #[derive(Serialize)]
    struct Out {
        id: AnyTunnelId,
        check: TunnelCheck,
    }
    let own = t.checks().into_iter().map(|(id, check)| Out { id: id.into(), check });
    let guests = g.checks().into_iter().map(|(id, check)| Out { id: id.into(), check });
    Json(own.chain(guests).collect::<Vec<_>>()).into_response()
}

/// `?id=&after=&last=`; `last` — сколько последних у каждого туннеля. Журнал — не о туннеле, а о пробах: неизвестный id — пустой ответ, а не 404.
pub(super) async fn check_log(State(t): State<Tunnels>, uri: Uri) -> Result<Response, ApiError> {
    #[derive(Serialize)]
    struct Out {
        entries: Vec<LogEntry>,
        next: u64,
    }
    fn number<T: FromStr>(uri: &Uri, name: &str, absent: T) -> Result<T, ApiError> {
        param(uri, name).map_or(Ok(absent), |v| v.parse().map_err(|_| ApiError::new(Code::InvalidBody, format!("{name}: {v} — не число"))))
    }
    let after = number(&uri, "after", 0)?;
    let last = number(&uri, "last", usize::MAX)?;
    let id = param(&uri, "id").map(str::parse::<AnyTunnelId>).transpose();
    let (mut entries, next) = t.check_log(id.as_ref().ok().and_then(Option::as_ref), after, last);
    if id.is_err() {
        entries.clear();
    }
    Ok(Json(Out { entries, next }).into_response())
}

/// `?id=` — одного туннеля; негодный — отказ, а не очистка всего.
pub(super) async fn check_log_clear(State(t): State<Tunnels>, uri: Uri) -> Result<StatusCode, ApiError> {
    t.clear_check_log(param(&uri, "id").map(id).transpose()?.as_ref());
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn check_run(State(t): State<Tunnels>, State(g): State<Guests>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Run {
        id: Option<AnyTunnelId>,
    }
    match body::<Run>(&b)?.id {
        Some(AnyTunnelId::Own(id)) => t.check_now(Some(&id))?,
        Some(AnyTunnelId::Guest(id)) => g.check_now(Some(&id))?,
        None => {
            t.check_now(None)?;
            g.check_now(None)?;
        }
    }
    Ok(StatusCode::ACCEPTED)
}

pub(super) fn not_running() -> ApiError {
    ApiError::new(Code::TunnelNotRunning, "туннель не работает")
}

pub(super) async fn connectivity(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<Response, ApiError> {
    probed(t.connectivity(&id(&s)?).await?)
}

/// Ответ «Связности»: `None` — туннель не работает.
pub(super) fn probed(o: Option<Outcome>) -> Result<Response, ApiError> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Out {
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        latency_ms: Option<u32>,
        #[serde(skip_serializing_if = "String::is_empty")]
        reason: String,
    }
    let o = o.ok_or_else(not_running)?;
    Ok(Json(Out { ok: o.ok, latency_ms: o.latency_ms, reason: o.error }).into_response())
}
