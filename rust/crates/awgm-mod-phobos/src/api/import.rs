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
use crate::{import, install_link, package};

/// Секреты внутри: ни `Debug`, ни эха в отказе.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    text: Option<String>,
    install_link: Option<String>,
    name: Option<String>,
    pin: Option<String>,
}

#[derive(Serialize)]
pub struct Created {
    id: TunnelId,
    ignored: Vec<String>,
}

pub async fn post(State(engine): State<Engine>, raw: Result<Bytes, BytesRejection>) -> Result<(StatusCode, Json<Created>), Fail> {
    let request: Request = body::secret(raw)?;
    let page = request.name.as_deref();
    let (parsed, name) = match (request.text, request.install_link, request.pin) {
        (Some(text), None, None) => import::read(&text, page)?,
        (None, Some(link), pin) => {
            let link = install_link::parse(&link)?;
            let package = package::fetch(&engine, link, pin).await?;
            import::read_package(&package, page)?
        }
        _ => return Err(Fail::common(Code::InvalidBody, "нужно ровно одно из text и installLink; pin — только с installLink")),
    };
    let (id, ignored) = import::create(engine, parsed, name).await?;
    Ok((StatusCode::CREATED, Json(Created { id, ignored })))
}
