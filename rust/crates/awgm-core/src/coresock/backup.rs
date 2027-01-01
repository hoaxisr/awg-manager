//! `/backup/*` на `core.sock`: слот операций для компонента резервного копирования и части копии.

mod parts;

use awgm_proto::backup::{Held, Hold};

use super::tunnels::app;
use super::*;
use crate::grant::Backup as Right;
use crate::http::refused;

pub(super) fn routes() -> Router<St> {
    Router::new().route("/backup/slot", post(hold).delete(free)).merge(parts::routes())
}

async fn hold(State(st): State<St>, c: Caller, _g: Granted<Right>, Raw(b): Raw) -> Result<Json<Held>, ApiError> {
    let (r, a): (Hold, _) = (body(&b)?, app(&st)?);
    let modules = a.backup.slot().hold(a, &c, r.kind).map_err(|e| refused(c.name.as_str(), e))?;
    Ok(Json(Held { modules }))
}

async fn free(State(st): State<St>, c: Caller, _g: Granted<Right>) -> Result<StatusCode, ApiError> {
    app(&st)?.backup.slot().free(&c);
    Ok(StatusCode::NO_CONTENT)
}
