//! The interface as a connection that an access policy can allow (B99): `ip global`
//! and a default route. Forms: KN-1810, 5.02.C.2, 2027-01-01.

use awgm_proto::core::{Core, CoreError};
use awgm_proto::ndms::route::{GONE, configured, default_add, default_no};
use serde_json::{Value, json};

use crate::tun::{COMMENT, settings_of, write};

/// Below every other connection: the default route of the router stays where it is.
const PRIORITY: u64 = 1;

/// Writes what is missing of the two.
pub async fn set(core: &Core, id: &str) -> Result<(), CoreError> {
    let mut cmds = Vec::new();
    if settings_of(core, id).await?["ip"]["global"]["priority"] != PRIORITY {
        cmds.push(global(id, json!({ "priority": PRIORITY })));
    }
    if !is_routed(core, id).await? {
        cmds.push(default_add(id, COMMENT));
    }
    if cmds.is_empty() {
        return Ok(());
    }
    write(core, cmds, &[]).await
}

/// Takes off what is there. Without `ip global` the router forgets the interface in
/// the policies of the user.
pub async fn unset(core: &Core, id: &str) -> Result<(), CoreError> {
    unroute(core, id).await?;
    if settings_of(core, id).await?["ip"]["global"].is_null() {
        return Ok(());
    }
    write(core, vec![global(id, json!({ "no": true }))], &[]).await
}

/// The route alone, for an interface that is about to go.
pub async fn unroute(core: &Core, id: &str) -> Result<(), CoreError> {
    if !is_routed(core, id).await? {
        return Ok(());
    }
    write(core, vec![default_no(id)], GONE).await?;
    // The router answers a removal it has made with a refusal too.
    if is_routed(core, id).await? {
        return Err(CoreError::Transport(format!("the default route to {id} was not removed")));
    }
    Ok(())
}

fn global(id: &str, value: Value) -> Value {
    json!({ "interface": { id: { "ip": { "global": value } } } })
}

/// Whether the router's configuration has the default route of the module.
async fn is_routed(core: &Core, id: &str) -> Result<bool, CoreError> {
    let routes = core.ndms_rci("ip/route").await?;
    let ours = |e: &Value| e["default"] == true && e["interface"] == id && e["comment"] == COMMENT;
    Ok(configured(&routes).iter().any(ours))
}
