//! `GET /ndms/interfaces`: карта интерфейсов ядра в форме контракта.

use std::time::Duration;

use awgm_proto::ndms::{FRESH, IfaceOut};
use axum::extract::RawQuery;

use super::*;
use crate::ndms::facade::guest_rci;
use crate::tunnel::own::foreign::owned;

/// `?fresh=true` — свежий список: `global`, описание и уровень хуки не несут.
pub(super) async fn list(State(st): State<St>, c: Caller, _g: Granted<NdmsRead>, RawQuery(query): RawQuery) -> Result<Json<Vec<IfaceOut>>, ApiError> {
    let ifaces = st.s.ndms.ifaces();
    let map = match query.as_deref() {
        Some(FRESH) => ifaces.seen().await,
        _ => ifaces.snapshot(Duration::MAX).await,
    };
    let map = map.map_err(|e| guest_error(guest_rci(e)))?;
    let data = st.s.store.get();
    Ok(Json(
        map.values()
            .map(|i| IfaceOut {
                id: i.id.clone(),
                r#type: i.kind.clone(),
                description: i.description.clone(),
                state: i.state.clone(),
                link_up: i.link_up,
                conf: i.conf.clone(),
                address: i.address.clone(),
                mask: i.mask.clone(),
                kernel: ifaces.kernel_name(i),
                global: i.global,
                own: owned(&st.s.ndms, &data.tunnels, i),
                owner: st.s.ndms.owner(i).filter(|(m, _)| *m == c.name).map(|(_, own)| own),
            })
            .collect(),
    ))
}
