//! What other modules may read (MODULES.md §1): the connections of shoes, each
//! with its site, its rule and its way out. The secret and the socket of the controller stay here.

use std::time::Duration;

use awgm_proto::card::Text;
use awgm_proto::fail::Fail;
use awgm_proto::log;
use axum::extract::State;
use axum::response::Json;
use serde::Serialize;

use crate::api::{St, blocking, engine_error};
use crate::controller::Flow;
use crate::exits::Exits;
use crate::manager::lock;

mod ways;

use ways::{Names, Way};

pub const CONNECTIONS: &str = "shoes.connections";

/// The core waits 5 s for the answer to begin.
const BUDGET: Duration = Duration::from_secs(4);

#[derive(Serialize, Default)]
pub struct Connections {
    connections: Vec<Flow>,
    /// The names a `rule` of a connection is the number of.
    rules: Vec<Text>,
    /// What an `exit` of a connection is the number of; `None` for one that has
    /// no name now.
    exits: Vec<Option<Way>>,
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
    let data = st.store.get();
    let used = data.model.exits();
    let named = tokio::time::timeout(BUDGET, Exits::read_for(&st.core, &st.net, &used));
    let (read, named) = tokio::join!(tokio::time::timeout(BUDGET, read), named);
    let flows = read.map_err(silent)??.map_err(engine_error)?;
    let named = named.ok().and_then(Result::ok);
    if named.is_none() {
        log::warn("the names of the tunnels were not read for the connections");
    }
    let names = Names::new(&data, named);
    let exits = flows.chains.iter().map(|chain| names.way(chain)).collect();
    Ok(Json(Connections { connections: flows.list, rules, exits }))
}
