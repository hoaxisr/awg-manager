//! The TUN interface and the routes into it, through the core's NDMS endpoints
//! (B50, B51). The RCI forms are those of AWG Manager 2.x
//! (`internal/ndms/command/{interfaces,acl,routes}.go`); none of them is
//! confirmed on a router.

use std::collections::BTreeSet;

use awgm_proto::core::{Core, CoreError};
use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::ndms::answer::{accepted, listed};
use awgm_proto::ndms::route::{GONE, destination, route_add, route_no};
use awgm_proto::ndms::{CreateIface, IfaceClass, IfaceOut, WriteReq, owner_of};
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

/// Whether the interface carries this module's label.
fn labelled(iface: &IfaceOut) -> bool {
    owner_of(&iface.description)
        .is_some_and(|(module, own)| module.to_string() == "shoes" && own.to_string() == OWN_ID)
}

/// Whether the interface of this id is there and somebody else's: a record that
/// came from another router in a backup names one. A fresh list: a label that
/// was just written can be missing from the core's.
pub async fn foreign(core: &Core, id: &str) -> Result<bool, CoreError> {
    let all = core.ndms_interfaces(true).await?;
    Ok(all.iter().any(|iface| iface.id == id && !labelled(iface)))
}

/// The interfaces that carry this module's label, as the core's list has them.
pub async fn find(core: &Core) -> Result<Vec<Iface>, CoreError> {
    Ok(core
        .ndms_interfaces(false)
        .await?
        .into_iter()
        .filter(labelled)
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
        description: "AWG Manager Shoes".to_owned(),
    };
    let (id, kernel) = core.ndms_ensure_iface(&request).await?;
    Ok(Iface {
        kernel: kernel.unwrap_or_else(|| id.to_ascii_lowercase()),
        id,
    })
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

/// What the core says of an answer that it cannot read, said of one that the module cannot.
pub fn unread(message: String) -> CoreError {
    CoreError::Api {
        status: Code::Internal.status(),
        body: ErrorBody::new(Code::Internal, message),
    }
}

/// A list of the router's configuration. A refusal inside an answer of 200 and a
/// form that is not known are errors: taken for an empty list they would hide what
/// the router has.
pub fn list<'a>(path: &str, answer: &'a Value) -> Result<&'a [Value], CoreError> {
    listed(answer).map_err(|why| unread(format!("{path} was not read: {why}")))
}

/// The router's configuration of the interface; a refusal inside the answer is an
/// error, not an interface without settings.
pub async fn settings_of(core: &Core, id: &str) -> Result<Value, CoreError> {
    let path = format!("show/rc/interface/{id}");
    let settings = core.ndms_rci(&path).await?;
    accepted(&settings).map_err(|why| unread(format!("{path} was not read: {why}")))?;
    Ok(settings)
}

/// Whether the router's configuration of the interface has `acl` bound for
/// IPv4 and for IPv6. What cannot be read counts as not bound.
async fn bound(core: &Core, id: &str, acl: &str) -> (bool, bool) {
    let Ok(config) = settings_of(core, id).await else {
        return (false, false);
    };
    let has = |family: &str| {
        listed(&config[family]["access-group"]).is_ok_and(|all| all.iter().any(|e| e["acl"] == acl))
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
pub const COMMENT: &str = "awgm shoes";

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
        let ours = list(tree, &answer)?
            .iter()
            .filter(|e| e["interface"] == id && e["comment"] == COMMENT);
        found.extend(ours.filter_map(destination).map(|n| n.to_string()));
    }
    Ok(found)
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
    for (destinations, add, tolerate) in [(remove, false, GONE), (add, true, &[])] {
        for batch in destinations.chunks(ROUTE_BATCH) {
            let nets = batch.iter().filter_map(|d| Net::parse(d));
            let cmds = nets.map(|net| route_command(id, net, add)).collect();
            write(core, cmds, tolerate).await?;
        }
    }
    Ok(())
}

fn route_command(id: &str, net: Net, add: bool) -> Value {
    if add {
        // By the comment the module knows its routes again (B51). 2.x comments
        // IPv4 routes only; its stand has NDMS keeping one on IPv6 too.
        route_add(id, net, COMMENT, REJECT)
    } else {
        route_no(id, net)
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
pub(crate) mod tests {
    use super::*;
    use awgm_devkit::TmpDir;
    use awgm_proto::testkit::FakeCore;

    pub(crate) async fn core() -> (TmpDir, FakeCore, Core) {
        let dir = TmpDir::new("tun");
        let socket = dir.join("c.sock");
        let fake = FakeCore::start(&socket).await;
        fake.rule("POST", "/ndms/write", 200, json!({"replies": []}));
        let core = Core::new(socket, "shoes".parse().expect("a name"));
        (dir, fake, core)
    }

    // B51: the routes of the configuration, in the forms of 2.x
    // (`StaticRouteEntry`): only those to the interface with the comment.
    #[tokio::test]
    async fn b51_the_routes_of_the_router_are_read_by_their_comment() {
        let (_dir, fake, core) = core().await;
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
        assert_eq!(
            routes_of(&core, "OpkgTun0").await.expect("read"),
            ["203.0.113.0/24", "192.0.2.7/32", "2001:db8::/32"]
        );
    }

    // B50: firmware without IPv6 ACLs is tolerated for the IPv6 commands only,
    // and a list that is bound already gets no rule again.
    #[tokio::test]
    async fn b50_the_access_lists_of_the_two_families() {
        let (_dir, fake, core) = core().await;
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
        let (_dir, fake, core) = core().await;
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
