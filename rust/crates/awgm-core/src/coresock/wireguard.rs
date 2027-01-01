//! `GET /ndms/wireguard`: записи Wireguard настроек роутера — чьи бы ни были, без ключей и адресов.

use std::time::Duration;

use awgm_proto::ndms::{BUILTIN_SERVER, WireguardOut};

use super::*;
use crate::ndms::facade::guest_rci;
use crate::tunnel::own::foreign::owned_conf;

pub(super) async fn list(State(st): State<St>, _g: Granted<NdmsRead>) -> Result<Json<Vec<WireguardOut>>, ApiError> {
    let failed = |e| guest_error(guest_rci(e));
    let confs = st.s.ndms.wireguard_confs().await.map_err(failed)?;
    let map = st.s.ndms.ifaces().snapshot(Duration::MAX).await.map_err(failed)?;
    let data = st.s.store.get();
    Ok(Json(
        confs
            .into_iter()
            .map(|(id, c)| {
                let (port, peers, awg, server) = (c.port, c.peers, c.awg(), c.server());
                let own = owned_conf(&st.s.ndms, &data.tunnels, map.get(&id), &c);
                let builtin = c.description == BUILTIN_SERVER;
                WireguardOut { id, description: c.description, port, peers, awg, server, own, builtin }
            })
            .collect(),
    ))
}
