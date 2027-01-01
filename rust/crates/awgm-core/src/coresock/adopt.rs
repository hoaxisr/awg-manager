//! `POST` и `DELETE /ndms/interfaces/{id}/adopt`: принять запись, заведённую в Keenetic, и вернуть её.

use awgm_proto::ndms::AdoptIface;

use super::*;

pub(super) async fn post(State(st): State<St>, c: Caller, g: Granted<NdmsWrite>, UrlPath(id): UrlPath<String>, Raw(b): Raw) -> Result<Json<CreatedIface>, ApiError> {
    let r: AdoptIface = body(&b)?;
    let n = st.s.ndms.clone();
    let kernel = whole({
        let id = id.clone();
        async move { n.adopt_guest(&g, &c.name, &id, &r.own_id).await }
    });
    Ok(Json(CreatedIface { id, kernel: kernel.await.map_err(guest_error)? }))
}

pub(super) async fn delete(State(st): State<St>, c: Caller, g: Granted<NdmsWrite>, UrlPath(id): UrlPath<String>) -> Result<StatusCode, ApiError> {
    let n = st.s.ndms.clone();
    whole(async move { n.forget_guest(&g, &c.name, &id).await }).await.map_err(guest_error)?;
    Ok(StatusCode::NO_CONTENT)
}
