//! `GET /ndms/interfaces`: карта интерфейсов ядра в форме контракта.

use std::time::Duration;

use awgm_proto::ndms::IfaceOut;

use super::*;
use crate::ndms::facade::guest_rci;
use crate::tunnel::own::foreign::owned;

pub(super) async fn list(State(st): State<St>, _g: Granted<NdmsRead>) -> Result<Json<Vec<IfaceOut>>, ApiError> {
    let ifaces = st.s.ndms.ifaces();
    let map = ifaces.snapshot(Duration::MAX).await.map_err(|e| guest_error(guest_rci(e)))?;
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
            })
            .collect(),
    ))
}
