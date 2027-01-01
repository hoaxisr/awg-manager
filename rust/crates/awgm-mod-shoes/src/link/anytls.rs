//! `anytls://`, a password and the layers; TLS unless the link says otherwise.

use super::spec::*;
use super::stream::password_layers;
use super::uri::{Params, param};

/// The settings of the session pool, under mihomo's names.
pub(crate) const POOL: [&str; 3] = ["idle-session-check-interval", "idle-session-timeout", "min-idle-session"];

pub(crate) fn from_params(password: String, params: Params) -> Result<(Proto, Vec<Note>), LinkError> {
    // What is no number is left to the engine.
    let [idle_check, idle_timeout, min_idle] = POOL.map(|key| param(&params, key).and_then(|v| v.parse().ok()));
    let (password, layers, notes) = password_layers(password, params)?;
    Ok((Proto::AnyTls(AnyTls { password, idle_check, idle_timeout, min_idle, layers }), notes))
}
