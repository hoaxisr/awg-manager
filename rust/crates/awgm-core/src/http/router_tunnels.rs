//! Туннели роутера: список, карточка, маскировка, проверка связи и замер скорости.

use awgm_proto::check::CheckSettings;
use awgm_proto::error::Code;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Map, Value};

use super::pingcheck::probed;
use super::speed::launch;
use super::tunnels::tunnel_json;
use super::{ApiError, Raw, body};
use crate::tunnel::conf::read;
use crate::tunnel::iperf::Goal;
use crate::tunnel::probe::ProbeSpec;
use crate::tunnel::router::{self, Card, Error, View};
use crate::tunnel::supervisor::{TunnelError, Tunnels};

impl From<Error> for ApiError {
    fn from(e: Error) -> ApiError {
        match e {
            Error::NotFound(id) => ApiError::new(Code::NotFound, format!("туннеля роутера {id} нет")),
            Error::Invalid(m) => ApiError::new(Code::InvalidBody, m),
            Error::Failed(r) => TunnelError::Failed(r).into(),
        }
    }
}

pub(super) async fn list(State(t): State<Tunnels>) -> Result<Json<Vec<View>>, ApiError> {
    Ok(Json(router::list(t.world()).await?))
}

pub(super) async fn view(State(t): State<Tunnels>, Path(id): Path<String>) -> Result<Json<Card>, ApiError> {
    Ok(Json(router::card(t.world(), &id).await?))
}

pub(super) async fn asc(State(t): State<Tunnels>, Path(id): Path<String>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    let p = read::body(&tunnel_json::<Map<String, Value>>(&b)?).map_err(Error::Invalid)?;
    router::set_asc(t.world(), &id, p).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn connectivity(State(t): State<Tunnels>, Path(id): Path<String>) -> Result<Response, ApiError> {
    let dev = router::device(t.world(), &id).await?;
    let spec = dev.map(|d| ProbeSpec::direct(d, &CheckSettings::default(), &t.check_settings().url));
    probed(match spec {
        Some(spec) => Some(t.world().probe.run(spec).await),
        None => None,
    })
}

pub(super) async fn speed(State(t): State<Tunnels>, Path(id): Path<String>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    let goal: Goal = body(&b)?;
    let dev = router::device(t.world(), &id).await?;
    launch(t.world(), id, &goal, async { dev }).await
}
