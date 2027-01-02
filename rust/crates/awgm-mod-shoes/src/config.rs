//! The module's model of what shoes is to do, and how a change reaches it.
//! [`render`] turns it into the shoes YAML.

use std::fmt;
use std::net::IpAddr;
use std::path::PathBuf;

mod check;
mod conditions;
mod dns;
mod groups;
mod hosts;
mod judge;
mod proxy;
mod refusal;
mod render;
mod values;

use conditions::{cidrs, combined, leaf, name_leaves, policy};
use dns::{FAKE_DNS_GROUP, dns};
pub(crate) use groups::{node_name, proxy_name, valid_tag};
use groups::{DIRECT, Known, client, client_group, client_group_of, group_name, new_exit, new_tag};
use hosts::hosts;
pub(crate) use judge::{DNS_GROUP, JUDGE_GROUP};
use proxy::proxies;
use refusal::at;
use values::{absolute, cidr, interface, list, quoted};

pub use check::Check;
pub(crate) use conditions::valid_url;
pub use proxy::{ProxyGroup, ProxyNode};
pub use refusal::ConfigError;
pub(crate) use refusal::Refused;
pub use render::render;
pub(crate) use render::{TUN_NAME, render_placed};
pub(crate) use values::domain;

/// Start of the name of the group around each tunnel. Tags have no dot.
pub(crate) const GROUP_PREFIX: &str = "via.";

/// Start of the name of the group of a proxy (P8).
pub(crate) const PROXY_PREFIX: &str = "px.";

/// The check of url-test and fallback groups, as `DefaultURLTestConfig` of AWG
/// Manager 2.x has it (`internal/singbox/subscription/types.go`).
pub(crate) const GROUP_CHECK_URL: &str = "https://www.gstatic.com/generate_204";

/// Destinations that always go direct: what sing-box `ip_is_private` matches,
/// `!N.IsPublicAddr` of `hoaxisr/sing` `v0.9.7-awgm.4`
/// (`common/network/addr.go`), the version `hoaxisr/awgm-box` uses.
pub(crate) const PRIVATE_RANGES: [&str; 12] = [
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "127.0.0.0/8",
    "169.254.0.0/16",
    "224.0.0.0/4",
    "0.0.0.0/32",
    "fc00::/7",
    "::1/128",
    "fe80::/10",
    "ff00::/8",
    "::/128",
];

/// Everything the module wants shoes to do, in the module's own terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineConfig {
    pub tun: Tun,
    pub controller: Controller,
    pub dns: Dns,
    pub tunnels: Vec<Tunnel>,
    pub proxies: Vec<ProxyGroup>,
    pub groups: Vec<Group>,
    /// Ordered: the first matching rule decides, as in sing-box.
    pub rules: Vec<Rule>,
    /// Where goes what no rule matches (B15).
    pub rest: Target,
    /// Where shoes keeps copies of remote rule sets; `None` unless the user set
    /// a directory, and then they are in memory only.
    pub rule_cache_dir: Option<PathBuf>,
    pub check: Option<Check>,
}

/// The capture device. The host (NDMS `OpkgTunN`) owns its address, MTU and
/// link state; shoes only opens it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tun {
    /// Kernel interface name, e.g. `opkgtun0`.
    pub device: String,
    /// The MTU the host gave the interface.
    pub mtu: u16,
}

/// The Clash controller, on a unix socket in the module's run directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Controller {
    pub socket: PathBuf,
    pub secret: Secret,
    /// Where shoes keeps the member chosen in each selector group:
    /// [`crate::ConfigFile::selections`].
    pub selection_file: PathBuf,
}

/// The controller secret. It has no `Display`, and `Debug` does not show it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The value, for the `Authorization: Bearer` header and the config file.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dns {
    /// Real upstream resolvers: `udp://`, `tcp://`, `tls://`, `https://`, `h3://`.
    pub servers: Vec<String>,
    /// Ordered: the first matching rewrite answers, as in sing-box.
    pub rewrites: Vec<Rewrite>,
    pub fake_ip: Option<FakeIp>,
    /// Answer every `HTTPS` and `SVCB` query empty, for all names.
    pub suppress_https: bool,
}

/// A static answer for a name: an exact name, `*.suffix` for the suffix itself
/// and everything below it, or one `*` inside a label (`node*.example.com`) for
/// any characters of that label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewrite {
    pub pattern: String,
    pub addresses: Vec<IpAddr>,
}

/// Synthetic address pools. The host routes exactly these ranges to the TUN.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeIp {
    pub ipv4_range: String,
    pub ipv6_range: Option<String>,
    /// Where shoes keeps the addresses it gave out:
    /// [`crate::ConfigFile::fake_dns_state`].
    pub state_file: PathBuf,
}

/// An outbound through an interface that already exists in the system: a tunnel or
/// a connection of the router (B89).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tunnel {
    /// The tunnel's tag; it is the client's name in the Clash controller.
    pub tag: String,
    /// Kernel interface to bind outgoing sockets to, e.g. `opkgtun3`.
    pub interface: String,
}

/// A group of tunnels and proxies under one tag, which shares the namespace of tunnel tags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub tag: String,
    pub kind: GroupKind,
    /// In the user's order.
    pub members: Vec<GroupMember>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupMember {
    /// By its tag. In the controller it is `via.<tag>`.
    Tunnel(String),
    /// By its id. In the controller it is `px.<id>`.
    Proxy(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupKind {
    Selector,
    UrlTest,
    /// The first member that works, in order.
    Fallback,
}

/// One routing rule. Filled kinds of condition must all hold (`sources`, the
/// destination, `quic`); inside the destination any entry is enough.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Rule {
    /// Client addresses, as CIDRs or single addresses.
    pub sources: Vec<String>,
    /// Exact destination names.
    pub domains: Vec<String>,
    /// Destination names with everything below them.
    pub domain_suffixes: Vec<String>,
    /// Destination addresses, as CIDRs or single addresses.
    pub ip_cidrs: Vec<String>,
    pub rule_sets: Vec<RuleSet>,
    /// Only QUIC flows (first datagram is a client Initial).
    pub quic: bool,
    pub target: Target,
}

/// A sing-box rule set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleSet {
    /// A list shoes downloads and refreshes itself.
    Remote {
        /// How shoes reports the list: 1-64 of `A-Z a-z 0-9 . _ -`. One name
        /// for one URL, whatever the format.
        name: String,
        /// `http://` or `https://`.
        url: String,
        format: RuleSetFormat,
        /// `<number><s|m|h|d>`; shoes takes 24h without one.
        update_interval: Option<String>,
        /// The route of the download: direct or a tunnel. shoes takes no group
        /// on the route it needs before it can start.
        via: Target,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleSetFormat {
    /// Binary `.srs`.
    Binary,
    /// Source `.json`.
    Source,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Target {
    /// Out through the host's own routing.
    #[default]
    Direct,
    Block,
    /// Out through the tunnel with this tag.
    Tunnel(String),
    /// Out through the member the group with this tag chooses.
    Group(String),
    /// Out through a node of the proxy with this id.
    Proxy(String),
}

/// How a new configuration reaches a running shoes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apply {
    /// Nothing differs: no write, no signal.
    Unchanged,
    /// Write the file and send SIGHUP.
    Reload,
    /// shoes cannot change this on reload: stop and start it.
    Restart,
}

/// Decides how to get from the running configuration to the wanted one.
///
/// shoes changes the controller, the Fake DNS pools and the rule cache directory
/// only on a restart, and a pool belongs to its TUN device by name. Everything else this module emits is
/// applied by a reload, during which the host-configured device stays open.
pub fn apply_kind(running: &EngineConfig, wanted: &EngineConfig) -> Apply {
    if running == wanted {
        Apply::Unchanged
    } else if running.controller != wanted.controller
        || running.dns.fake_ip != wanted.dns.fake_ip
        || running.tun.device != wanted.tun.device
        || running.rule_cache_dir != wanted.rule_cache_dir
    {
        Apply::Restart
    } else {
        Apply::Reload
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::Path;

    /// The two sockets of the proxy and the TUN entry up to its rules, sockets
    /// under `/run/x`: what the golden file and the judge test both expect.
    macro_rules! sockets_and_tun {
        () => {
            r#"- path: "/run/x/judge.sock"
  protocol: {type: portforward, targets: "192.0.2.1:53"}
  dns: {servers: awgm-judge}
  rules: allow-all-direct

- path: "/run/x/fake.sock"
  protocol: {type: portforward, targets: "192.0.2.1:53"}
  dns: {servers: awgm-dns}
  rules: allow-all-direct

- device_name: "opkgtun0"
  name: awgm.tun
  external_configuration: true
  mtu: 1500
  udp_idle_timeout_secs: 300
  resource_limits: {max_udp_destinations: 512}
  sniff: true
  dns_hijack: true
  dns: {servers: awgm-dns}
  rules:
"#
        };
    }

    mod fake_dns;
    mod groups;
    mod harness;
    mod judge;
    mod proxies;
    mod refusals;
    mod render_file;
    mod rewrites;
    mod rule_sets;

    use harness::*;
    pub(crate) use harness::full;
}
