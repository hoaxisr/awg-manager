//! What does not work although shoes serves, as it says itself on
//! `GET /shoes/health` (B102): the first notice is the state, each further one a
//! change of it.

use std::sync::Arc;

use serde::Deserialize;

use crate::controller::{Client, ControllerError, Notices, StreamCloser, follow};

/// A notice. What this module does not know in it is no reason to fail.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Health {
    /// The DNS groups none of whose servers answers.
    pub dns: Vec<Failing>,
    /// The lists that are in memory and not on disk.
    pub rule_cache: Vec<Failing>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Failing {
    pub name: String,
    /// One word of a fixed set: `timed_out`, `permission_denied` and the like.
    pub error: String,
}

/// [`follow`] with every state.
pub fn watch(
    client: Arc<Client>,
    told: impl Fn(Result<Health, ControllerError>) + Send + 'static,
) -> Result<StreamCloser, ControllerError> {
    follow(client, "/shoes/health", |_, notices: &mut Notices| notices.next(), told)
}
