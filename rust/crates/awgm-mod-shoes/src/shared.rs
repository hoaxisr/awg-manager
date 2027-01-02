//! What other modules may read (MODULES.md §1): the connections of shoes, each
//! with its site and rule. The secret and the socket of the controller stay here.

use std::time::Duration;

use awgm_proto::card::Text;
use awgm_proto::fail::Fail;
use axum::extract::State;
use axum::response::Json;
use serde::Serialize;

use crate::api::{St, blocking, engine_error};
use crate::controller::Flow;
use crate::manager::lock;

pub const CONNECTIONS: &str = "shoes.connections";

/// The core waits 5 s for the answer to begin.
const BUDGET: Duration = Duration::from_secs(4);

#[derive(Serialize, Default)]
pub struct Connections {
    connections: Vec<Flow>,
    /// The names a `rule` of a connection is the number of.
    rules: Vec<Text>,
}

/// B27. Without a shoes that serves there are no connections of it.
pub async fn connections(State(st): State<St>) -> Result<Json<Connections>, Fail> {
    let (client, rules) = {
        let shared = lock(&st.shared);
        (shared.client.clone(), shared.rules.clone())
    };
    let Some(client) = client else {
        return Ok(Json(Connections::default()));
    };
    // The last name is that of the rest.
    let count = rules.len().saturating_sub(1);
    let read = blocking(move || client.flows(count, BUDGET));
    let silent = |_| Fail::module(502, "shoes.engine_error", "shoes did not answer in time");
    let connections = tokio::time::timeout(BUDGET, read).await.map_err(silent)??.map_err(engine_error)?;
    Ok(Json(Connections { connections, rules }))
}
