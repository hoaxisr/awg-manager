//! The TUN interface and the routes into it, through the core's NDMS endpoints
//! (B50, B51). The RCI forms are those of AWG Manager 2.x
//! (`internal/ndms/command/{interfaces,acl,routes}.go`); none of them is
//! confirmed on a router.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr};

use awgm_proto::core::{Core, CoreError};
use awgm_proto::log;
use awgm_proto::ndms::{CreateIface, IfaceClass, WriteReq, owner_of};
use serde_json::{Value, json};

use crate::data::Net;

/// The module's id of the interface, part of the NDMS label.
const OWN_ID: &str = "tun";

/// Address of the interface and the other host of its /30, which clients use as
/// their DNS server (`DefaultFakeIPTunParams`, `DeriveTunDNS`).
const ADDRESS4: &str = "172.18.0.1";
const MASK4: &str = "255.255.255.252";
const ADDRESS6: &str = "fdfe:dcba:9876::1";
pub const CLIENT_DNS: &str = "172.18.0.2";

/// An interface of this module.
#[derive(Debug, Clone, PartialEq)]
pub struct Iface {
    /// NDMS id, `OpkgTunN`.
    pub id: String,
    /// Kernel device shoes creates and opens, `opkgtunN`.
    pub kernel: String,
}

/// The interfaces that carry this module's label, as the core's list has them.
pub async fn find(core: &Core) -> Result<Vec<Iface>, CoreError> {
    Ok(core
        .ndms_interfaces()
        .await?
        .into_iter()
        .filter(|iface| {
            owner_of(&iface.description).is_some_and(|(module, own)| {
                module.to_string() == "shoes" && own.to_string() == OWN_ID
            })
        })
        .map(|iface| Iface {
            kernel: iface
                .kernel
                .unwrap_or_else(|| iface.id.to_ascii_lowercase()),
            id: iface.id,
        })
        .collect())
}

/// The module's interface, created when there is none.
///
/// The core looks at a fresh list when it creates, and names the one that is
/// there in its refusal. Its interface list is not asked: hooks keep it, and it
/// can still hold an interface that was just removed.
pub async fn ensure(core: &Core) -> Result<Iface, CoreError> {
    let request = CreateIface {
        class: IfaceClass::OpkgTun,
        own_id: OWN_ID.parse().expect("a valid own id"),
        description: "AWG Manager shoes".to_owned(),
    };
    match core.ndms_create_iface(&request).await {
        Ok(made) => Ok(Iface {
            id: made.id,
            kernel: made.kernel,
        }),
        Err(CoreError::Api { status: 409, body }) => {
            let id = body.details.as_ref().and_then(|d| d["id"].as_str());
            match id {
                Some(id) => Ok(Iface {
                    id: id.to_owned(),
                    kernel: id.to_ascii_lowercase(),
                }),
                None => Err(CoreError::Api { status: 409, body }),
            }
        }
        Err(e) => Err(e),
    }
}

/// Brings the interface to the settings of B50. Idempotent.
pub async fn configure(core: &Core, id: &str) -> Result<(), CoreError> {
    let set = |settings: Value| json!({ "interface": { id: settings } });
    let parse = |line: String| json!({ "parse": line });
    let acl = format!("_WEBADMIN_{id}");
    // A list that is bound to the interface has its permit rule: it is added
    // before the binding. Adding it again makes the router log an error.
    let (bound4, bound6) = bound(core, id, &acl).await;

    let mut ipv4 = vec![
        set(json!({ "security-level": { "public": true } })),
        set(json!({ "ip": { "address": { "no": true } } })),
        set(json!({ "ip": { "address": { "address": ADDRESS4, "mask": MASK4 } } })),
        set(
            json!({ "ipv6": { "address": [{ "no": true }, { "block": format!("{ADDRESS6}/128") }] } }),
        ),
    ];
    if !bound4 {
        ipv4.push(parse(format!(
            "access-list {acl} permit ip 0.0.0.0 0.0.0.0 0.0.0.0 0.0.0.0"
        )));
    }
    ipv4.push(parse(format!("interface {id} ip access-group {acl} in")));
    ipv4.push(parse(format!("access-list {acl} auto-delete")));
    // A rule that is there already.
    let duplicate = "a duplicate was found";
    write(core, ipv4, &[duplicate]).await?;

    let mut ipv6 = Vec::new();
    if !bound6 {
        ipv6.push(parse(format!(
            "ipv6 access-list {acl} permit ipv6 ::/0 ::/0"
        )));
    }
    ipv6.push(parse(format!("interface {id} ipv6 access-group {acl} in")));
    ipv6.push(parse(format!("ipv6 access-list {acl} auto-delete")));
    // Firmware without IPv6 ACLs.
    let tolerate = [
        duplicate,
        "no such command: access-list",
        "no such command: access-group",
    ];
    write(core, ipv6, &tolerate).await?;

    let rest = vec![
        set(
            json!({ "ip": { "mtu": crate::data::TUN_MTU, "tcp": { "adjust-mss": { "pmtu": true } } } }),
        ),
        set(json!({ "up": true })),
    ];
    write(core, rest, &[]).await
}

/// Whether the router's configuration of the interface has `acl` bound for
/// IPv4 and for IPv6. What cannot be read counts as not bound.
async fn bound(core: &Core, id: &str, acl: &str) -> (bool, bool) {
    let Ok(config) = core.ndms_rci(&format!("show/rc/interface/{id}")).await else {
        return (false, false);
    };
    let has = |family: &str| {
        let group = &config[family]["access-group"];
        // A list, or a single entry as an object.
        let entries = match group.as_array() {
            Some(list) => list.as_slice(),
            None => std::slice::from_ref(group),
        };
        entries.iter().any(|e| e["acl"] == acl)
    };
    (has("ip"), has("ipv6"))
}

/// Whether routes are added as rejecting ones, the `reject` of 2.x
/// (`routes.go`, `addRoutePayload`), so that while shoes does not take the
/// traffic it does not go past it either (Q17). On a KN-1810 with 5.2.2
/// `reject` acts only while no process holds the TUN: the route is
/// `unreachable` then and leads into the TUN again when one does. 5.0 and 5.1
/// were not checked; 2.x noted on 5.01 that it acted always. Where it does,
/// this is what to change.
const REJECT: bool = true;

/// The comment of every route of the module.
const COMMENT: &str = "awgm shoes";

/// The routes to `id` that the router's configuration has with the module's
/// comment, whatever the data file says. A route somebody else added to the
/// interface has no such comment and is left alone. Firmware without IPv6 has no
/// `ipv6/route`, which the core reports as `ndms_rejected`: no routes there.
pub async fn routes_of(core: &Core, id: &str) -> Result<Vec<String>, CoreError> {
    let mut found = Vec::new();
    for tree in ["ip/route", "ipv6/route"] {
        let answer = match core.ndms_rci(tree).await {
            Err(CoreError::Api { body, .. })
                if tree == "ipv6/route" && body.code == "ndms_rejected" =>
            {
                continue;
            }
            answer => answer?,
        };
        // A list, or a single entry as an object.
        let entries = match answer.as_array() {
            Some(list) => list.as_slice(),
            None => std::slice::from_ref(&answer),
        };
        let ours = entries
            .iter()
            .filter(|e| e["interface"] == id && e["comment"] == COMMENT);
        found.extend(ours.filter_map(destination).map(|n| n.to_string()));
    }
    Ok(found)
}

/// The destination of a route of the configuration.
fn destination(entry: &Value) -> Option<Net> {
    let text = |key: &str| entry[key].as_str();
    if let Some(prefix) = text("prefix") {
        return Net::parse(prefix);
    }
    if let Some(host) = text("host") {
        return Net::parse(host);
    }
    let mask: Ipv4Addr = text("mask")?.parse().ok()?;
    let length = u32::from(mask).leading_ones();
    Net::parse(&format!("{}/{length}", text("network")?))
}

/// Route commands in one write, as AWG Manager 2.x sends them
/// (`ndms/command/routes.go`): about 2 s on a router it was measured on.
pub const ROUTE_BATCH: usize = 100;

/// Removes and adds static routes to the interface, the removals first, in
/// writes of [`ROUTE_BATCH`] commands.
pub async fn route(
    core: &Core,
    id: &str,
    remove: &[String],
    add: &[String],
) -> Result<(), CoreError> {
    // What means the route is not there: `toleratesRouteRemoval` of 2.x, whose
    // `file exists` is an answer to a removal that was made, and `no such
    // route`, which its stand notes for a route that is not on the router.
    // Nothing is tolerated of an addition: there `file exists` is a refusal
    // (`tolerate_file_exists` of the core).
    let gone: &[&str] = &["no such interface", "no such route", "file exists"];
    for (destinations, add, tolerate) in [(remove, false, gone), (add, true, &[])] {
        for batch in destinations.chunks(ROUTE_BATCH) {
            let nets = batch.iter().filter_map(|d| Net::parse(d));
            let cmds = nets.map(|net| route_command(id, net, add)).collect();
            write(core, cmds, tolerate).await?;
        }
    }
    Ok(())
}

fn route_command(id: &str, net: Net, add: bool) -> Value {
    let (family, mut route) = match net.address {
        IpAddr::V4(address) => {
            let mask = u32::MAX
                .checked_shl(32 - u32::from(net.prefix))
                .unwrap_or(0);
            let route = json!({ "network": address, "mask": Ipv4Addr::from(mask) });
            ("ip", route)
        }
        IpAddr::V6(_) => ("ipv6", json!({ "prefix": net.to_string() })),
    };
    route["interface"] = json!(id);
    if !add {
        route["no"] = json!(true);
    } else {
        route["auto"] = json!(true);
        if REJECT {
            route["reject"] = json!(true);
        }
        // By it the module knows its routes again (B51). 2.x comments IPv4
        // routes only; its stand has NDMS keeping one on IPv6 too.
        route["comment"] = json!(COMMENT);
    }
    json!({ family: { "route": route } })
}

/// Removes the interface. One that is gone, or is no longer labelled as this
/// module's, is nothing to remove.
pub async fn delete(core: &Core, id: &str) -> Result<(), CoreError> {
    match core.ndms_delete_iface(id).await {
        Err(CoreError::Api { status: 403, body }) if body.code == "not_owned" => {
            log::warn(format_args!(
                "{id} is not this module's interface and stays"
            ));
            Ok(())
        }
        other => other,
    }
}

pub async fn write(core: &Core, cmds: Vec<Value>, tolerate: &[&str]) -> Result<(), CoreError> {
    let tolerate = tolerate.iter().map(|t| (*t).to_owned()).collect();
    core.ndms_write(&WriteReq { cmds, tolerate })
        .await
        .map(drop)
}

/// Which commands of a write NDMS refused, when it says so: the others of the
/// same write were applied (`MODULES.md` §1).
pub fn refused(error: &CoreError) -> Option<BTreeSet<usize>> {
    let CoreError::Api { body, .. } = error else {
        return None;
    };
    let errors = body.details.as_ref()?["errors"].as_array()?;
    let indices = errors
        .iter()
        .map(|e| usize::try_from(e["index"].as_u64()?).ok());
    indices.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use awgm_proto::testkit::FakeCore;

    // B51: the routes of the configuration, in the forms of 2.x
    // (`StaticRouteEntry`): only those to the interface with the comment.
    #[tokio::test]
    async fn b51_the_routes_of_the_router_are_read_by_their_comment() {
        let dir = TestDir::new("tun");
        let socket = dir.path().join("c.sock");
        let fake = FakeCore::start(&socket).await;
        let entry = |more: Value| {
            let mut e = json!({"interface": "OpkgTun0", "comment": "awgm shoes", "auto": true});
            e.as_object_mut()
                .expect("an object")
                .extend(more.as_object().expect("an object").clone());
            e
        };
        fake.rule(
            "GET",
            "/ndms/rci/ip/route",
            200,
            json!([
                entry(json!({"network": "203.0.113.0", "mask": "255.255.255.0"})),
                entry(json!({"host": "192.0.2.7"})),
                entry(json!({"host": "192.0.2.8", "comment": "mine"})),
                entry(json!({"host": "192.0.2.9", "interface": "OpkgTun1"})),
                entry(json!({"default": true})),
            ]),
        );
        fake.rule(
            "GET",
            "/ndms/rci/ipv6/route",
            200,
            entry(json!({"prefix": "2001:db8::/32"})),
        );
        let core = Core::new(socket.clone(), "shoes".parse().expect("a name"));
        assert_eq!(
            routes_of(&core, "OpkgTun0").await.expect("read"),
            ["203.0.113.0/24", "192.0.2.7/32", "2001:db8::/32"]
        );
    }

    // B50: firmware without IPv6 ACLs is tolerated for the IPv6 commands only,
    // and a list that is bound already gets no rule again.
    #[tokio::test]
    async fn b50_the_access_lists_of_the_two_families() {
        let dir = TestDir::new("tun");
        let socket = dir.path().join("c.sock");
        let fake = FakeCore::start(&socket).await;
        fake.rule("POST", "/ndms/write", 200, json!({"replies": []}));
        let core = Core::new(socket.clone(), "shoes".parse().expect("a name"));
        let writes = || {
            fake.requests()
                .into_iter()
                .filter(|r| r.path == "/ndms/write")
                .map(|r| {
                    let cmds = r.body["cmds"].as_array().expect("commands").clone();
                    let lines: Vec<String> = cmds
                        .iter()
                        .filter_map(|c| c["parse"].as_str().map(str::to_owned))
                        .collect();
                    (lines, r.body["tolerate"].clone())
                })
                .collect::<Vec<_>>()
        };
        configure(&core, "OpkgTun0").await.expect("set up");
        let first = writes();
        assert_eq!(first.len(), 3);
        for (lines, tolerate) in &first {
            let ipv6 = lines.iter().any(|l| l.starts_with("ipv6 "));
            let excuses = tolerate
                .as_array()
                .is_some_and(|t| t.iter().any(|t| t == "no such command: access-list"));
            assert_eq!(excuses, ipv6, "{lines:?}");
        }
        let permits = |writes: &[(Vec<String>, Value)]| {
            writes
                .iter()
                .flat_map(|w| &w.0)
                .filter(|l| l.contains(" permit "))
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(permits(&first).len(), 2);

        let group = json!({"acl": "_WEBADMIN_OpkgTun0", "in": true});
        fake.rule(
            "GET",
            "/ndms/rci/show/rc/interface/OpkgTun0",
            200,
            json!({"ip": {"access-group": [group]}, "ipv6": {"access-group": group}}),
        );
        configure(&core, "OpkgTun0").await.expect("set up");
        assert_eq!(permits(&writes()[3..]), Vec::<String>::new());
    }

    // B61: what of a removal and of an addition may be refused. Mutations:
    // `file exists` for an addition, or not for a removal: red.
    #[tokio::test]
    async fn b61_only_a_removal_tolerates_file_exists() {
        let dir = TestDir::new("tun");
        let socket = dir.path().join("c.sock");
        let fake = FakeCore::start(&socket).await;
        fake.rule("POST", "/ndms/write", 200, json!({"replies": []}));
        let core = Core::new(socket.clone(), "shoes".parse().expect("a name"));
        let one = ["203.0.113.0/24".to_owned()];
        route(&core, "OpkgTun0", &one, &one).await.expect("written");
        let tolerated: Vec<Value> = fake
            .requests()
            .iter()
            .map(|r| r.body["tolerate"].clone())
            .collect();
        assert_eq!(
            tolerated,
            [
                json!(["no such interface", "no such route", "file exists"]),
                json!([])
            ]
        );
    }

    // B51, B63: the forms of 2.x for both families. An addition rejects; a
    // removal names the route without `reject`, as 2.x does.
    #[test]
    fn b51_route_commands() {
        let net = |s| Net::parse(s).expect("a range");
        assert_eq!(
            route_command("OpkgTun0", net("198.18.0.0/15"), true),
            json!({"ip": {"route": {"interface": "OpkgTun0", "auto": true, "reject": true,
                                    "network": "198.18.0.0", "mask": "255.254.0.0",
                                    "comment": "awgm shoes"}}})
        );
        assert_eq!(
            route_command("OpkgTun0", net("198.18.0.0/15"), false),
            json!({"ip": {"route": {"interface": "OpkgTun0", "no": true, "network": "198.18.0.0",
                                    "mask": "255.254.0.0"}}})
        );
        assert_eq!(
            route_command("OpkgTun0", net("fc00::/18"), true),
            json!({"ipv6": {"route": {"interface": "OpkgTun0", "auto": true, "reject": true,
                                      "prefix": "fc00::/18", "comment": "awgm shoes"}}})
        );
        assert_eq!(
            route_command("OpkgTun0", net("fc00::/18"), false),
            json!({"ipv6": {"route": {"interface": "OpkgTun0", "no": true, "prefix": "fc00::/18"}}})
        );
    }
}
