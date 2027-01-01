//! `POST` и `DELETE /tunnels/{id}/adopt`: принять туннель, созданный пользователем, и вернуть его.

use super::tunnels::tunnels;
use super::*;
use crate::grant::TunnelsWrite;
use crate::http::id as tunnel_id;

pub(super) async fn post(State(st): State<St>, c: Caller, g: Granted<TunnelsWrite>, UrlPath(s): UrlPath<String>) -> Result<StatusCode, ApiError> {
    tunnels(&st)?.adopt_by(&g, &c.name, &tunnel_id(&s)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn delete(State(st): State<St>, c: Caller, g: Granted<TunnelsWrite>, UrlPath(s): UrlPath<String>) -> Result<StatusCode, ApiError> {
    tunnels(&st)?.forget_by(&g, &c.name, &tunnel_id(&s)?).await?;
    Ok(StatusCode::NO_CONTENT)
}
