//! Whether the router names the DNS server of shoes among its own (B52): the
//! page asks before it switches routing off. Read when asked, kept nowhere.

use awgm_proto::fail::Fail;
use axum::extract::State;
use axum::response::Json;
use serde_json::{Value, json};

use super::St;
use crate::tun::{CLIENT_DNS, list};

pub(super) async fn get(State(st): State<St>) -> Result<Json<Value>, Fail> {
    let answer = st.core.ndms_rci("ip/name-server").await.map_err(Fail::from)?;
    let servers = list("ip/name-server", &answer).map_err(Fail::from)?;
    let listed = servers.iter().any(|server| server["address"] == CLIENT_DNS);
    Ok(Json(json!({ "listed": listed })))
}
