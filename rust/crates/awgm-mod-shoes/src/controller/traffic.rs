//! How much went through each way out since shoes started (B106).

use std::time::Duration;

use serde::Deserialize;

use super::{Client, ControllerError};

/// What the connections of one way out carried, open and closed ones.
#[derive(Deserialize)]
pub(crate) struct Carried {
    /// In the names of shoes: the exit, then the groups it was chosen through.
    pub(crate) chains: Vec<String>,
    pub(crate) upload: u64,
    pub(crate) download: u64,
}

impl Client {
    /// Each way out once.
    pub(crate) fn traffic(&self, patience: Duration) -> Result<Vec<Carried>, ControllerError> {
        #[derive(Deserialize)]
        struct Body {
            chains: Vec<Carried>,
        }
        Ok(self.get::<Body>("/shoes/traffic", patience)?.chains)
    }
}
