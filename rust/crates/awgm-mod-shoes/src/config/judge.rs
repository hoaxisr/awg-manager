//! What the DNS proxy asks shoes (B93): the judging group, the entries on the two
//! sockets, and the values of the model the judging pools must not hold.

use std::fmt::Write as _;
use std::net::IpAddr;
use std::path::Path;

use super::dns::{Pool, settings};
use super::*;
use crate::data::{Net, server_address};
use crate::dnsproxy::ask::{FAKE, JUDGE};

/// The pools of the judging group, which nobody routes (B93).
const JUDGE_POOL_V4: &str = "240.0.0.0/8";
const JUDGE_POOL_V6: &str = "100::/64";

/// Whether `net` holds an address of the judging pools.
fn in_judge_pools(net: &Net) -> bool {
    [JUDGE_POOL_V4, JUDGE_POOL_V6]
        .iter()
        .any(|pool| Net::parse(pool).is_some_and(|pool| pool.overlaps(net)))
}

/// The DNS group of the TUN and of `fake.sock`: one named group, one pool.
pub(super) const DNS_GROUP: &str = "awgm-dns";
const JUDGE_GROUP: &str = "awgm-judge";

/// The resolver of the router, which answers what no rule names: over UDP, and
/// over TCP when that answer is truncated or does not come. The two timeouts
/// have to differ: shoes pools servers with equal settings into one resolver,
/// which asks both of them for every query. Their sum is the 5 s shoes gives a
/// single server, within the 6 s of the proxy.
const ROUTER: &str = r#"{url: "udp://127.0.0.1:53", timeout_secs: 3}, {url: "tcp://127.0.0.1:53", timeout_secs: 2}"#;

/// Names the judging pool holds at a time: its addresses go to nobody.
const JUDGE_ENTRIES: u64 = 256;

/// The longest path of a unix socket, `SUN_LEN` without its final zero:
/// `shoes check` takes a longer one, and shoes then fails to start.
const SOCKET_PATH: usize = 107;

/// Refuses a model whose pools, rewrites or resolvers touch the judging pools:
/// shoes does not notice two pools that overlap, and the proxy would take a
/// real address for a judging one.
pub(super) fn outside_pools(dns: &Dns, fake: &FakeIp) -> Result<(), Refused> {
    let refuse = |field: String, value: &str, net: Option<Net>| match net {
        Some(net) if in_judge_pools(&net) => Err(at(field)(ConfigError::InJudgingPool {
            value: value.to_owned(),
        })),
        _ => Ok(()),
    };
    let ranges = [
        ("fakeIp.ipv4Range", Some(&fake.ipv4_range)),
        ("fakeIp.ipv6Range", fake.ipv6_range.as_ref()),
    ];
    for (field, range) in ranges {
        let Some(range) = range else { continue };
        refuse(field.to_owned(), range, Net::parse(range))?;
    }
    for (index, rewrite) in dns.rewrites.iter().enumerate() {
        for address in rewrite.addresses.iter().map(IpAddr::to_canonical) {
            let field = format!("rewrites[{index}]");
            refuse(field, &address.to_string(), Some(Net::host(address)))?;
        }
    }
    for server in &dns.servers {
        let net = server_address(server).map(Net::host);
        refuse("dnsServers".to_owned(), server, net)?;
    }
    Ok(())
}

/// The judging group and the two entries, whose sockets lie in `run_dir`.
pub(super) fn entries(run_dir: &Path, hosts: &str, ipv6: bool) -> Result<String, Refused> {
    let pool = Pool {
        ipv4: JUDGE_POOL_V4,
        ipv6: ipv6.then_some(JUDGE_POOL_V6),
        state_file: None,
        entries: JUDGE_ENTRIES,
    };
    let mut out = format!(
        "- dns_group: {JUDGE_GROUP}\n{}\n",
        settings("  ", "dns_servers", ROUTER, hosts, Some(&pool))
    );
    for (name, group) in [(JUDGE, JUDGE_GROUP), (FAKE, DNS_GROUP)] {
        let path = run_dir.join(name);
        let text = absolute(&path)?;
        if text.len() > SOCKET_PATH {
            return Err(ConfigError::SocketPathTooLong { path }.into());
        }
        // The target is never dialled: a port 53 with a `dns` block is answered
        // by shoes itself, and so no rule of the entry is ever used.
        writeln!(
            out,
            "- path: {}\n  protocol: {{type: portforward, targets: \"192.0.2.1:53\"}}\n  dns: {{servers: {group}}}\n  rules: allow-all-direct\n",
            quoted(text)
        )
        .expect("String");
    }
    Ok(out)
}
