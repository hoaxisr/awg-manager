//! Ends a connection that goes through shoes (B103).

use super::*;
use crate::controller::Ends;

pub(super) async fn post(State(st): State<St>, raw: Result<Bytes, BytesRejection>) -> Result<StatusCode, Fail> {
    let ends: Ends = body::json(raw)?;
    tokio::time::timeout(BUDGET, close(&st, ends)).await.map_err(late)?
}

async fn close(st: &St, ends: Ends) -> Result<StatusCode, Fail> {
    // The client opens it anew at once: by the rules saved before this request.
    let (done, taken) = oneshot::channel();
    st.tx.send(Msg::Taken(done)).map_err(|_| manager::gone())?;
    taken.await.map_err(|_| manager::gone())?;
    let client = lock(&st.shared).client.clone();
    // A shoes that does not serve has no connections.
    if let Some(client) = client {
        blocking(move || client.close(ends, BUDGET)).await?.map_err(engine_error)?;
    }
    Ok(StatusCode::NO_CONTENT)
}
