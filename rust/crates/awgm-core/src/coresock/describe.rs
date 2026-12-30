//! `PUT /ndms/interfaces/{id}/description`: модуль меняет имя своего интерфейса.

use awgm_proto::ndms::DescribeIface;

use super::*;

pub(super) async fn put(State(st): State<St>, c: Caller, g: Granted<NdmsWrite>, UrlPath(id): UrlPath<String>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    let r: DescribeIface = body(&b)?;
    let n = st.s.ndms.clone();
    whole(async move { n.describe_guest(&g, &c.name, &id, &r.description).await }).await.map_err(guest_error)?;
    Ok(StatusCode::NO_CONTENT)
}
