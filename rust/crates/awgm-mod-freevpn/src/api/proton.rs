//! `/proton/*`.

use awgm_proto::fail::Fail;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::State;
use axum::response::Json;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::proton::{ProtonImportRequest, PublicProtonAccount};
use crate::proton_http;
use awgm_proto::body::secret as secret_body;
use super::{require_ready, parse_optional_body, parse_optional_route};
use super::st::St;
use super::ops::spawn_proton_op;

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProtonRouteBody {
    #[serde(default, alias = "interface")]
    ifname: String,
    #[serde(default)]
    dns: Vec<String>,
}

pub(super) async fn proton_connect(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicProtonAccount>, Fail> {
    require_ready(&st)?;
    let body: ProtonRouteBody = parse_optional_body(b)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;

    let public = spawn_proton_op(st, move |st| async move {
        proton_http::connect_or_rotate(&st, explicit_route, true).await
    })
    .await?;
    Ok(Json(public))
}

pub(super) async fn proton_import(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicProtonAccount>, Fail> {
    require_ready(&st)?;
    let body: ProtonImportRequest = secret_body(b)?;

    let public = spawn_proton_op(st, move |st| async move {
        proton_http::import_proton(&st, body).await
    })
    .await?;
    Ok(Json(public))
}

pub(super) async fn proton_refresh(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicProtonAccount>, Fail> {
    require_ready(&st)?;
    let body: ProtonRouteBody = parse_optional_body(b)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;

    let public = spawn_proton_op(st, move |st| async move {
        proton_http::refresh_proton(&st, explicit_route, true).await
    })
    .await?;
    Ok(Json(public))
}

pub(super) async fn proton_delete(State(st): State<St>) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    spawn_proton_op(st, move |st| async move {
        proton_http::delete_proton(&st).await
    })
    .await?;
    Ok(Json(json!({"deleted": true})))
}
