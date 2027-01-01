//! `/policies` на `core.sock`: политики доступа роутера. Пишет их только ядро — ручкой этого права и удержанием
//! туннелей без связи, под одним замком.

use awgm_proto::policies::Policies;

use super::tunnels::tunnels;
use super::*;
use crate::grant::Policies as Right;
use crate::http::title_of;
use crate::ndms::facade::guest_rci;

pub(super) fn routes() -> Router<St> {
    Router::new().route("/policies", get(list))
}

async fn list(State(st): State<St>, _g: Granted<Right>) -> Result<Json<Policies>, ApiError> {
    let title = |m: &ModuleName| title_of(&st.s.modules, m);
    tunnels(&st)?.policies(&title).await.map(Json).map_err(|e| guest_error(guest_rci(e)))
}
