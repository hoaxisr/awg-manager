//! `POST import` (B12, B33): `{"text","name"?}` или `{"installLink","name"?,"pin"?}`.

use awgm_proto::body;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::tunnel::TunnelId;
use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};

use crate::engine::Engine;
use crate::import;

/// Секреты внутри: ни `Debug`, ни эха в отказе.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    text: Option<String>,
    name: Option<String>,
}

#[derive(Serialize)]
pub struct Created {
    id: TunnelId,
    ignored: Vec<String>,
}

pub async fn post(State(engine): State<Engine>, raw: Result<Bytes, BytesRejection>) -> Result<(StatusCode, Json<Created>), Fail> {
    let request: Request = body::secret(raw)?;
    let page = request.name.as_deref();
    let (parsed, name) = match request.text {
        Some(text) => import::read(&text, page)?,
        None => return Err(Fail::common(Code::InvalidBody, "нужно text")),
    };
    let (id, ignored) = import::create(engine, parsed, name).await?;
    Ok((StatusCode::CREATED, Json(Created { id, ignored })))
}
