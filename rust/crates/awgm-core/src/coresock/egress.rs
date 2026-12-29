//! `GET /ndms/interfaces/{id}/egress`: NAT и политика своего интерфейса.

use awgm_proto::ndms::Egress;

use super::*;

pub(super) async fn get(State(st): State<St>, c: Caller, g: Granted<NdmsRead>, UrlPath(id): UrlPath<String>) -> Result<Json<Egress>, ApiError> {
    st.s.ndms.egress(&g, &c.name, &id).await.map(Json).map_err(guest_error)
}
