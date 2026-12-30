//! The lines of `iptables -t nat` that stand for the redirect (B92, B95). The
//! module runs them, and the hook script runs them again from the run directory.

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;

use awgm_proto::ndms::IfaceOut;

/// The chain that is ours: its name is the whole proof of ownership.
pub const CHAIN: &str = "AWGM_SHOES_DNS";

/// The port the module listens on at each LAN address.
pub type Ports = BTreeMap<Ipv4Addr, u16>;

/// The LAN addresses of the router: the IPv4 addresses of its bridges. One with
/// `ip global` is a way to the internet, over a VLAN of the provider for instance.
/// A bridge without an address can have `0.0.0.0`, which would be every address,
/// that of WAN too.
pub fn addresses(ifaces: &[IfaceOut]) -> BTreeSet<Ipv4Addr> {
    let bridges = ifaces.iter().filter(|i| i.r#type == "Bridge" && !i.global);
    bridges.filter_map(|i| i.address.parse().ok()).filter(|a: &Ipv4Addr| !a.is_unspecified()).collect()
}

/// The two lines of each address. The address stays the router's own, only the
/// port changes, whatever the interface the query came by.
fn rules(ports: &Ports) -> impl Iterator<Item = String> {
    ports.iter().flat_map(|(address, port)| {
        ["udp", "tcp"].map(|p| format!("-p {p} -d {address} --dport 53 -j DNAT --to-destination :{port}"))
    })
}

/// The way into the chain, as `-S` shows it.
pub fn jump() -> String {
    format!("-A PREROUTING -j {CHAIN}")
}

fn append(rule: String) -> String {
    format!("-A {CHAIN} {rule}")
}

/// Everything from nothing, or over what is left: the chain anew, then the jump
/// to it as the first line of `PREROUTING`, above the redirects of the
/// firmware. A chain that is there and a rule to delete that is not are no failure.
pub fn setup(ports: &Ports) -> Vec<String> {
    let mut lines = vec![format!("-N {CHAIN}"), format!("-F {CHAIN}")];
    lines.extend(rules(ports).map(append));
    lines.push(format!("-D PREROUTING -j {CHAIN}"));
    lines.push(format!("-I PREROUTING 1 -j {CHAIN}"));
    lines
}

/// From what stands to what is wanted: the new lines first, so that there is no
/// moment without a rule (B95).
pub fn changes(was: &Ports, now: &Ports) -> Vec<String> {
    let (old, new): (BTreeSet<_>, BTreeSet<_>) = (rules(was).collect(), rules(now).collect());
    let added = new.difference(&old).cloned().map(append);
    let gone = old.difference(&new).map(|rule| format!("-D {CHAIN} {rule}"));
    added.chain(gone).collect()
}

/// What takes the chain and every way into it out of `table`, the output of `-S`.
/// Nothing, when it has none of ours.
pub fn removal(table: &str) -> Vec<String> {
    let there = |line: &str| table.lines().any(|l| l == line);
    let mut lines = Vec::new();
    if there(&jump()) {
        lines.push(format!("-D PREROUTING -j {CHAIN}"));
    }
    if there(&format!("-N {CHAIN}")) {
        lines.extend([format!("-F {CHAIN}"), format!("-X {CHAIN}")]);
    }
    lines
}
