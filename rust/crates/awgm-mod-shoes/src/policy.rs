//! The interface as a connection that an access policy can allow (B99): `ip global`
//! and a default route. Forms: KN-1810, 5.02.C.2, 2027-01-01.

use awgm_proto::core::{Core, CoreError};
use awgm_proto::ndms::route::{GONE, default_add, default_no};
use serde_json::{Value, json};

use crate::tun::{COMMENT, list, settings_of, write};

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
    Ok(list("ip/route", &routes)?.iter().any(ours))
}

#[cfg(test)]
mod tests {
    use awgm_devkit::unread;

    use super::*;
    use crate::tun::{routes_of, tests::core};

    // B51, B99: a refusal inside an answer of 200 is not "nothing there": the
    // route and `ip global` would stay, forgotten. Mutations: the refusal is not
    // looked at in `tun::list` or in `settings_of`: red.
    #[tokio::test]
    async fn b99_what_was_not_read_is_not_absent() {
        let (_dir, fake, core) = core().await;
        let id = "OpkgTun0";
        let settings = json!({ "ip": { "global": { "priority": PRIORITY } } });
        let fine = [("ip/route", json!([])), ("ipv6/route", json!([])), ("show/rc/interface/OpkgTun0", settings)];
        for (refused, want) in [
            (None, [false; 4]),
            (Some("ip/route"), [true; 4]),
            (Some("ipv6/route"), [true, false, false, false]),
            (Some("show/rc/interface/OpkgTun0"), [false, true, true, false]),
        ] {
            for (path, answer) in &fine {
                let answer = if refused == Some(*path) { unread() } else { answer.clone() };
                fake.rule("GET", &format!("/ndms/rci/{path}"), 200, answer);
            }
            let routes = routes_of(&core, id).await.is_err();
            let (set, unset) = (set(&core, id).await.is_err(), unset(&core, id).await.is_err());
            assert_eq!([routes, set, unset, unroute(&core, id).await.is_err()], want, "{refused:?}");
        }
    }
}
