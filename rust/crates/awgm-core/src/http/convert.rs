//! Перевод туннеля с модуля ядра на средства Keenetic (tunnels B52).

use super::*;

pub(super) async fn plan(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<Response, ApiError> {
    Ok(Json(t.convert_plan(&id(&s)?).await?).into_response())
}

pub(super) async fn convert(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<StatusCode, ApiError> {
    t.convert(&id(&s)?).await?;
    Ok(StatusCode::NO_CONTENT)
}
