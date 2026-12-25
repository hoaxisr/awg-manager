use std::error::Error;
use std::fmt::{self, Write as _};
use std::net::IpAddr;
use std::path::{Path, PathBuf};

/// Seconds a UDP flow through the TUN may stay silent.
///
/// AWG Manager's value for sing-box is `5m0s`
/// (`internal/singbox/router/service_lifecycle.go`); shoes' own default is 120.
const UDP_IDLE_TIMEOUT_SECS: u32 = 300;

/// Rule source group that limits Fake DNS to names the rules send somewhere.
const FAKE_DNS_GROUP: &str = "awgm-fake";

/// Names that hold a synthetic address at a time; shoes' own default.
const FAKE_DNS_ENTRIES: u64 = 65_536;

/// A reserved name that no client asks for, always present in the group.
///
/// shoes refuses a group without domain conditions, and the module cannot tell
/// whether a rule-set file lists names or only addresses.
const FAKE_DNS_PLACEHOLDER: &str = "awgm-fake.invalid";

/// Name of the TUN entry in the controller. Tags have no dot, so it cannot
/// collide with one; the name shoes would generate, `tun-<n>`, could.
const TUN_NAME: &str = "awgm.tun";

/// Start of the name of the group around each tunnel. Tags have no dot.
pub(crate) const GROUP_PREFIX: &str = "via.";

/// The check of url-test and fallback groups, as `DefaultURLTestConfig` of AWG
/// Manager 2.x has it (`internal/singbox/subscription/types.go`).
pub(crate) const GROUP_CHECK_URL: &str = "https://www.gstatic.com/generate_204";
const GROUP_CHECK_INTERVAL_SECS: u32 = 60;
const URL_TEST_TOLERANCE_MS: u16 = 50;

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

/// Names the controller keeps for itself.
const RESERVED_TAGS: [&str; 3] = ["DIRECT", "REJECT", "GLOBAL"];

/// Everything the module wants shoes to do, in the module's own terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineConfig {
    pub tun: Tun,
    pub controller: Controller,
    pub dns: Dns,
    pub tunnels: Vec<Tunnel>,
    pub groups: Vec<Group>,
    /// Ordered: the first matching rule decides, as in sing-box.
    pub rules: Vec<Rule>,
    /// Where a flow goes when no rule matches.
    pub fallback: Target,
    /// Where shoes keeps copies of remote rule sets; `None` unless the user set
    /// a directory, and then they are in memory only.
    pub rule_cache_dir: Option<PathBuf>,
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

/// An outbound through a tunnel interface that already exists in the system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tunnel {
    /// The tunnel's tag; it is the client's name in the Clash controller.
    pub tag: String,
    /// Kernel interface to bind outgoing sockets to, e.g. `opkgtun3`.
    pub interface: String,
}

/// A group of tunnels under one tag, which shares the namespace of tunnel tags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub tag: String,
    pub kind: GroupKind,
    /// Tags of tunnels, in the user's order. In the controller each is
    /// `via.<tag>`.
    pub members: Vec<String>,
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
}

/// Why a configuration cannot be rendered. `rule` is a zero-based index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    InvalidInterface {
        value: String,
    },
    InvalidPath {
        path: PathBuf,
    },
    InvalidSecret,
    NoDnsServers,
    InvalidDnsServer {
        value: String,
    },
    /// shoes takes the name for TLS from the URL, brackets included, and refuses
    /// it at every query (`src/dns/parsed.rs`, B67).
    EncryptedDnsByIpv6 {
        value: String,
    },
    InvalidRewritePattern {
        pattern: String,
    },
    RewriteWithoutAddresses {
        pattern: String,
    },
    /// The later pattern would win in shoes although the earlier one is first.
    RewriteOrder {
        earlier: String,
        later: String,
    },
    InvalidFakeRange {
        value: String,
    },
    InvalidTunnelTag {
        tag: String,
    },
    DuplicateTunnelTag {
        tag: String,
    },
    EmptyGroup {
        tag: String,
    },
    DuplicateGroupMember {
        group: String,
        tag: String,
    },
    UnknownGroup {
        tag: String,
    },
    EmptyRule {
        rule: usize,
    },
    UnknownTunnel {
        tag: String,
    },
    InvalidCidr {
        rule: usize,
        value: String,
    },
    InvalidDomain {
        rule: usize,
        value: String,
    },
    /// The URL is not repeated: it can hold a token.
    InvalidRuleSetUrl {
        rule: usize,
    },
    UnsupportedDownloadRoute {
        rule: usize,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInterface { value } => write!(f, "{value:?} is not an interface name"),
            Self::InvalidPath { path } => {
                write!(f, "{} is not an absolute UTF-8 path", path.display())
            }
            Self::InvalidSecret => {
                write!(f, "the controller secret is not printable ASCII text")
            }
            Self::NoDnsServers => write!(f, "no DNS server is set"),
            Self::InvalidDnsServer { value } => write!(f, "{value:?} is not a DNS server URL"),
            Self::EncryptedDnsByIpv6 { value } => write!(
                f,
                "{value:?}: shoes cannot use an encrypted DNS server given by an IPv6 address"
            ),
            Self::InvalidRewritePattern { pattern } => {
                write!(f, "{pattern:?} is not a name or a pattern with one *")
            }
            Self::RewriteWithoutAddresses { pattern } => {
                write!(f, "the rewrite of {pattern:?} has no address")
            }
            Self::RewriteOrder { earlier, later } => write!(
                f,
                "rewrites {earlier:?} and {later:?} overlap and shoes would prefer the later one"
            ),
            Self::InvalidFakeRange { value } => write!(f, "{value:?} is not a Fake DNS range"),
            Self::InvalidTunnelTag { tag } => write!(f, "{tag:?} is not a tunnel tag"),
            Self::DuplicateTunnelTag { tag } => write!(f, "tunnel tag {tag:?} is used twice"),
            Self::EmptyGroup { tag } => write!(f, "group {tag:?} has no member"),
            Self::DuplicateGroupMember { group, tag } => {
                write!(f, "group {group:?} has tunnel {tag:?} twice")
            }
            Self::UnknownGroup { tag } => write!(f, "there is no group {tag:?}"),
            Self::EmptyRule { rule } => write!(f, "rule {rule} has no condition"),
            Self::UnknownTunnel { tag } => write!(f, "there is no tunnel {tag:?}"),
            Self::InvalidCidr { rule, value } => {
                write!(f, "rule {rule}: {value:?} is not an address or a CIDR")
            }
            Self::InvalidDomain { rule, value } => {
                write!(f, "rule {rule}: {value:?} is not a domain name")
            }
            Self::InvalidRuleSetUrl { rule } => {
                write!(f, "rule {rule}: a rule set URL is not an HTTP(S) URL")
            }
            Self::UnsupportedDownloadRoute { rule } => write!(
                f,
                "rule {rule}: a rule set can be downloaded only directly or through a tunnel"
            ),
        }
    }
}

impl Error for ConfigError {}

/// A [`ConfigError`] with the part of the model it is about, in the words of
/// the API: rules, groups and rewrites have the same indices there.
#[derive(Debug)]
pub(crate) struct Refused {
    /// `None`: the module gave the value, not the user.
    pub(crate) field: Option<String>,
    pub(crate) error: ConfigError,
}

impl From<ConfigError> for Refused {
    fn from(error: ConfigError) -> Self {
        Self { field: None, error }
    }
}

fn at(field: impl Into<String>) -> impl Fn(ConfigError) -> Refused {
    let field = field.into();
    move |error| Refused {
        field: Some(field.clone()),
        error,
    }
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

/// Checks the configuration and renders it as shoes YAML.
///
/// The result holds the controller secret: write it only to a 0600 file in the
/// module's run directory ([`crate::ConfigFile`]) and never log it.
pub fn render(config: &EngineConfig) -> Result<String, ConfigError> {
    render_placed(config).map_err(|refused| refused.error)
}

/// [`render`], with the place of what is refused.
pub(crate) fn render_placed(config: &EngineConfig) -> Result<String, Refused> {
    let device = interface(&config.tun.device)?;
    let socket = absolute(&config.controller.socket)?;
    let selections = absolute(&config.controller.selection_file)?;
    let secret = config.controller.secret.expose();
    // It has to survive the Authorization header, which shoes reads as ASCII
    // and HTTP trims.
    let printable = secret.bytes().all(|byte| matches!(byte, b' '..=b'~'));
    if secret.is_empty() || !printable || secret.trim() != secret {
        return Err(ConfigError::InvalidSecret.into());
    }
    let mut tags: Vec<&str> = Vec::new();
    let mut groups = String::new();
    for tunnel in &config.tunnels {
        let tag = tunnel.tag.as_str();
        new_tag(tag, &tags)?;
        tags.push(tag);
        // A client and its group share one controller namespace, so the
        // group cannot carry the tag itself. A tag has no dot: no collision.
        write!(
            groups,
            "- client_group: {group}\n  client_chains:\n    - chain:\n        - name: {name}\n          bind_interface: {bind}\n          protocol: {{type: direct}}\n\n",
            group = quoted(&group_name(tag)),
            name = quoted(tag),
            bind = quoted(interface(&tunnel.interface)?),
        )
        .expect("writing to a String");
    }

    let mut group_tags: Vec<&str> = Vec::new();
    for (index, group) in config.groups.iter().enumerate() {
        let tag = group.tag.as_str();
        let rendered = new_tag(tag, &tags)
            .and_then(|()| new_tag(tag, &group_tags))
            .and_then(|()| client_group(group, &tags));
        groups.push_str(&rendered.map_err(at(format!("groups[{index}]")))?);
        group_tags.push(tag);
    }

    let mut rules = String::new();
    let mut fake_names: Vec<String> = Vec::new();
    // Ahead of the user's rules, as AWG Manager 2.x has it.
    policy(
        &mut rules,
        &leaf("ip_cidr", &PRIVATE_RANGES.map(str::to_owned)),
        &Target::Direct,
        &tags,
        &group_tags,
    )?;
    rules.push_str("      no_resolve: true\n");
    for (index, rule) in config.rules.iter().enumerate() {
        let names = name_leaves(index, rule, &config.tunnels)?;
        let mut destination = names.clone();
        let place = |of: &str| at(format!("rules[{index}]{of}"));
        if !rule.ip_cidrs.is_empty() {
            let ranges = cidrs(index, &rule.ip_cidrs).map_err(place(".ipCidrs"))?;
            destination.push(leaf("ip_cidr", &ranges));
        }
        let mut all = Vec::new();
        if !rule.sources.is_empty() {
            let clients = cidrs(index, &rule.sources).map_err(place(".sources"))?;
            all.push(leaf("source_ip_cidr", &clients));
        }
        if !destination.is_empty() {
            all.push(combined("any", destination));
        }
        if rule.quic {
            all.push("{protocol: quic}".to_owned());
        }
        if all.is_empty() {
            return Err(place("")(ConfigError::EmptyRule { rule: index }));
        }
        policy(
            &mut rules,
            &combined("all", all),
            &rule.target,
            &tags,
            &group_tags,
        )
        .map_err(place(".target"))?;
        // sing-box does not resolve a name to try it against addresses; shoes
        // does, and a failed lookup would drop the flow.
        if !rule.ip_cidrs.is_empty() || !rule.rule_sets.is_empty() {
            rules.push_str("      no_resolve: true\n");
        }
        // A name that goes direct needs no synthetic address: it resolves to
        // its real one and the host forwards it without the TUN.
        if rule.target != Target::Direct {
            for name in names {
                if !fake_names.contains(&name) {
                    fake_names.push(name);
                }
            }
        }
    }
    policy(
        &mut rules,
        "{any_destination: true}",
        &config.fallback,
        &tags,
        &group_tags,
    )
    .map_err(at("fallback"))?;

    let dns = dns(&config.dns)?;

    let mut out = String::new();
    // shoes takes a single `global_settings` entry.
    let mut global = String::new();
    if let Some(directory) = &config.rule_cache_dir {
        writeln!(
            global,
            "    rule_cache_dir: {}",
            quoted(absolute(directory)?)
        )
        .expect("writing to a String");
    }
    if config.dns.suppress_https {
        global.push_str("    dns_https_records: suppress\n");
    }
    if !global.is_empty() {
        writeln!(out, "- global_settings:\n{global}").expect("writing to a String");
    }
    write!(
        out,
        "- clash_api_path: {}\n  secret: {}\n\n- cache_file_path: {}\n\n{groups}",
        quoted(socket),
        quoted(secret),
        quoted(selections)
    )
    .expect("writing to a String");
    if config.dns.fake_ip.is_some() {
        writeln!(
            out,
            "- rule_source_group: {FAKE_DNS_GROUP}\n  rules:\n    - {}",
            leaf("domain", &[FAKE_DNS_PLACEHOLDER.to_owned()])
        )
        .expect("String");
        for name in &fake_names {
            writeln!(out, "    - {name}").expect("String");
        }
        out.push('\n');
    }
    write!(
        out,
        "- device_name: {}\n  name: {TUN_NAME}\n  external_configuration: true\n  mtu: {}\n  udp_idle_timeout_secs: {UDP_IDLE_TIMEOUT_SECS}\n  sniff: true\n  dns_hijack: true\n{dns}  rules:\n{rules}",
        quoted(device),
        config.tun.mtu,
    )
    .expect("writing to a String");
    Ok(out)
}

fn group_name(tag: &str) -> String {
    format!("{GROUP_PREFIX}{tag}")
}

/// A tag of a tunnel or a group that none of `taken` has yet.
fn new_tag(tag: &str, taken: &[&str]) -> Result<(), ConfigError> {
    let valid = (1..=32).contains(&tag.len())
        && tag
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        && !RESERVED_TAGS.contains(&tag);
    if !valid {
        return Err(ConfigError::InvalidTunnelTag {
            tag: tag.to_owned(),
        });
    }
    if taken.contains(&tag) {
        return Err(ConfigError::DuplicateTunnelTag {
            tag: tag.to_owned(),
        });
    }
    Ok(())
}

/// The shoes group of a user's group: the `via.<tag>` groups of its members.
fn client_group(group: &Group, tunnels: &[&str]) -> Result<String, ConfigError> {
    let tag = || group.tag.clone();
    let check = format!(
        "  url: {}\n  interval: {GROUP_CHECK_INTERVAL_SECS}\n",
        quoted(GROUP_CHECK_URL)
    );
    // A lazy group stops checking when it is quiet and would learn that an
    // earlier member is back only with the next connection.
    let kind = match group.kind {
        GroupKind::Selector => "selector\n".to_owned(),
        GroupKind::UrlTest => {
            format!("url-test\n{check}  tolerance: {URL_TEST_TOLERANCE_MS}\n  lazy: false\n")
        }
        // Q11: the connections of a member that failed close; returning to a
        // recovered one closes nothing.
        GroupKind::Fallback => {
            format!("fallback\n{check}  lazy: false\n  close_on_failure: true\n")
        }
    };
    if group.members.is_empty() {
        return Err(ConfigError::EmptyGroup { tag: tag() });
    }
    let mut members = String::new();
    for (index, member) in group.members.iter().enumerate() {
        if !tunnels.contains(&member.as_str()) {
            return Err(ConfigError::UnknownTunnel {
                tag: member.clone(),
            });
        }
        if group.members[..index].contains(member) {
            return Err(ConfigError::DuplicateGroupMember {
                group: tag(),
                tag: member.clone(),
            });
        }
        writeln!(members, "    - chain: {}", quoted(&group_name(member))).expect("String");
    }
    Ok(format!(
        "- client_group: {}\n  type: {kind}  client_chains:\n{members}\n",
        quoted(&group.tag)
    ))
}

/// Appends one policy: a condition and where its flows go.
fn policy(
    out: &mut String,
    conditions: &str,
    target: &Target,
    tags: &[&str],
    groups: &[&str],
) -> Result<(), ConfigError> {
    writeln!(out, "    - conditions: {conditions}").expect("writing to a String");
    match target {
        Target::Direct => out.push_str("      client_chain: {protocol: {type: direct}}\n"),
        Target::Block => out.push_str("      action: block\n"),
        Target::Tunnel(tag) => {
            if !tags.contains(&tag.as_str()) {
                return Err(ConfigError::UnknownTunnel { tag: tag.clone() });
            }
            writeln!(out, "      client_chain: {}", quoted(&group_name(tag))).expect("String");
        }
        Target::Group(tag) => {
            if !groups.contains(&tag.as_str()) {
                return Err(ConfigError::UnknownGroup { tag: tag.clone() });
            }
            writeln!(out, "      client_chain: {}", quoted(tag)).expect("String");
        }
    }
    Ok(())
}

/// The rule's conditions on the destination name, one flow mapping each.
fn name_leaves(index: usize, rule: &Rule, tunnels: &[Tunnel]) -> Result<Vec<String>, Refused> {
    let mut leaves = Vec::new();
    for (key, field, values) in [
        ("domain", "domains", &rule.domains),
        ("domain_suffix", "domainSuffixes", &rule.domain_suffixes),
    ] {
        if values.is_empty() {
            continue;
        }
        let names = values
            .iter()
            .map(|value| {
                domain(value).ok_or_else(|| ConfigError::InvalidDomain {
                    rule: index,
                    value: value.clone(),
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(at(format!("rules[{index}].{field}")))?;
        leaves.push(leaf(key, &names));
    }
    for set in &rule.rule_sets {
        let set = rule_set(index, set, tunnels);
        leaves.push(set.map_err(at(format!("rules[{index}].ruleSets")))?);
    }
    Ok(leaves)
}

fn rule_set(index: usize, set: &RuleSet, tunnels: &[Tunnel]) -> Result<String, ConfigError> {
    let name = |format: &RuleSetFormat| match format {
        RuleSetFormat::Binary => "srs",
        RuleSetFormat::Source => "singbox_json",
    };
    match set {
        RuleSet::Remote {
            name: label,
            url,
            format,
            update_interval,
            via,
        } => {
            if !valid_url(url) {
                return Err(ConfigError::InvalidRuleSetUrl { rule: index });
            }
            let interface = match via {
                Target::Direct => String::new(),
                Target::Tunnel(tag) => {
                    let tunnel = tunnels
                        .iter()
                        .find(|tunnel| tunnel.tag == *tag)
                        .ok_or_else(|| ConfigError::UnknownTunnel { tag: tag.clone() })?;
                    format!("bind_interface: {}, ", quoted(&tunnel.interface))
                }
                Target::Block | Target::Group(_) => {
                    return Err(ConfigError::UnsupportedDownloadRoute { rule: index });
                }
            };
            let interval = update_interval
                .as_ref()
                .map(|interval| format!("update_interval: {}, ", quoted(interval)))
                .unwrap_or_default();
            Ok(format!(
                "{{name: {}, url: {}, format: {}, {interval}download: {{client_chain: {{{interface}protocol: {{type: direct}}}}, bootstrap_url: system}}}}",
                quoted(label),
                quoted(url),
                name(format)
            ))
        }
    }
}

/// An HTTP(S) URL that shoes takes for a rule set.
pub(crate) fn valid_url(url: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| {
        url.strip_prefix(scheme)
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_graphic()))
    })
}

fn cidrs(index: usize, values: &[String]) -> Result<Vec<String>, ConfigError> {
    values
        .iter()
        .map(|value| {
            cidr(value).ok_or_else(|| ConfigError::InvalidCidr {
                rule: index,
                value: value.clone(),
            })
        })
        .collect()
}

/// `{key: ["a", "b"]}`.
fn leaf(key: &str, values: &[String]) -> String {
    let values: Vec<String> = values.iter().map(|value| quoted(value)).collect();
    format!("{{{key}: [{}]}}", values.join(", "))
}

/// One expression as is; several under `all` or `any`.
fn combined(operator: &str, mut parts: Vec<String>) -> String {
    if parts.len() == 1 {
        parts.remove(0)
    } else {
        format!("{{{operator}: [{}]}}", parts.join(", "))
    }
}

/// The TUN entry's `dns` block.
fn dns(dns: &Dns) -> Result<String, Refused> {
    if dns.servers.is_empty() {
        return Err(at("dnsServers")(ConfigError::NoDnsServers));
    }
    let mut servers = Vec::new();
    for server in &dns.servers {
        let valid = ["udp://", "tcp://", "tls://", "https://", "h3://"]
            .iter()
            .any(|scheme| {
                server.strip_prefix(scheme).is_some_and(|rest| {
                    !rest.is_empty()
                        && rest
                            .chars()
                            .all(|c| !c.is_control() && !c.is_whitespace() && c != '"')
                })
            });
        if !valid {
            return Err(at("dnsServers")(ConfigError::InvalidDnsServer {
                value: server.clone(),
            }));
        }
        let encrypted = ["tls://", "https://", "h3://"]
            .iter()
            .find_map(|scheme| server.strip_prefix(scheme));
        let authority = encrypted.and_then(|rest| rest.split(['/', '?', '#']).next());
        if authority.is_some_and(|authority| authority.contains('[')) {
            return Err(at("dnsServers")(ConfigError::EncryptedDnsByIpv6 {
                value: server.clone(),
            }));
        }
        servers.push(quoted(server));
    }
    let mut out = format!("  dns:\n    servers: [{}]\n", servers.join(", "));

    let hosts = hosts(&dns.rewrites)?;
    if !hosts.is_empty() {
        out.push_str("    hosts:\n");
        for (name, addresses) in hosts {
            let addresses: Vec<String> = addresses
                .iter()
                .map(|address| quoted(&address.to_string()))
                .collect();
            writeln!(out, "      {}: [{}]", quoted(&name), addresses.join(", ")).expect("String");
        }
    }

    if let Some(fake) = &dns.fake_ip {
        let range = |value: &str, v4: bool| match cidr(value) {
            Some(range) if range.contains(':') != v4 => Ok(range),
            _ => Err(ConfigError::InvalidFakeRange {
                value: value.to_owned(),
            }),
        };
        let place = at("fakeIp.ipv4Range");
        let ipv4 = range(&fake.ipv4_range, true).map_err(&place)?;
        // shoes refuses more names than the pool has addresses, less the two
        // lowest and the broadcast one.
        let entries = ipv4
            .rsplit_once('/')
            .and_then(|(_, prefix)| prefix.parse::<u32>().ok())
            .map(|prefix| {
                (1u64 << (32 - prefix))
                    .saturating_sub(3)
                    .min(FAKE_DNS_ENTRIES)
            })
            .filter(|entries| *entries > 0)
            .ok_or_else(|| ConfigError::InvalidFakeRange {
                value: fake.ipv4_range.clone(),
            })
            .map_err(place)?;
        let ipv6 = fake
            .ipv6_range
            .as_deref()
            .map(|value| range(value, false))
            .transpose()
            .map_err(at("fakeIp.ipv6Range"))?;
        writeln!(out, "    fake_ip:\n      ipv4_range: {}", quoted(&ipv4)).expect("String");
        if let Some(ipv6) = ipv6 {
            writeln!(out, "      ipv6_range: {}", quoted(&ipv6)).expect("String");
        }
        writeln!(
            out,
            "      state_file: {}",
            quoted(absolute(&fake.state_file)?)
        )
        .expect("String");
        // Forwarding the family without a pool, or HTTPS and SVCB records with
        // their address hints, would hand out the real address and let the
        // client go around the tunnel.
        writeln!(
            out,
            "      max_entries: {entries}\n      missing_family: nodata\n      https_records: suppress\n      only_rule_source_group: {FAKE_DNS_GROUP}"
        )
        .expect("String");
    }
    Ok(out)
}

enum Pattern {
    Exact(String),
    /// `*.suffix`: the suffix and everything below it.
    Subtree(String),
    /// One `*` inside a label, kept as written.
    InLabel(String),
}

impl Pattern {
    fn parse(value: &str) -> Option<Self> {
        if let Some(suffix) = value.strip_prefix("*.") {
            return domain(suffix).map(Self::Subtree);
        }
        let Some((before, after)) = value.split_once('*') else {
            return domain(value).map(Self::Exact);
        };
        // A letter in place of the `*` leaves the rest to the name rules; a
        // second `*` is not a letter. The last label has to be literal.
        let name = domain(&format!("{before}a{after}"))?;
        let after = after.strip_suffix('.').unwrap_or(after);
        after.contains('.').then(|| {
            Self::InLabel(format!(
                "{}*{}",
                &name[..before.len()],
                &name[before.len() + 1..]
            ))
        })
    }

    /// The key of the wildcard in a shoes `hosts` map.
    fn key(&self) -> String {
        match self {
            Self::Exact(text) | Self::InLabel(text) => text.clone(),
            Self::Subtree(suffix) => format!("*.{suffix}"),
        }
    }

    /// True when every name `later` matches is matched by `self` too.
    fn covers(&self, later: &Self) -> bool {
        match (self, later) {
            (Self::Exact(own), Self::Exact(name)) => own == name,
            (Self::Subtree(suffix), Self::Exact(name) | Self::Subtree(name)) => {
                within(name, suffix)
            }
            // The labels after the one with `*` are the literal ones.
            (Self::Subtree(suffix), Self::InLabel(text)) => text
                .split_once('*')
                .and_then(|(_, after)| after.split_once('.'))
                .is_some_and(|(_, tail)| within(tail, suffix)),
            // `*` stands for any characters but a dot, another `*` included.
            (Self::InLabel(own), Self::Exact(text) | Self::InLabel(text)) => own
                .split_once('*')
                .and_then(|(before, after)| text.strip_prefix(before)?.strip_suffix(after))
                .is_some_and(|rest| !rest.contains('.')),
            (Self::Exact(_), _) | (Self::InLabel(_), Self::Subtree(_)) => false,
        }
    }

    /// True when some name is matched by both wildcards. The bare name of a
    /// subtree does not count: it has a key of its own.
    fn overlaps(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Subtree(a), Self::Subtree(b)) => within(a, b) || within(b, a),
            (Self::Subtree(suffix), Self::InLabel(text))
            | (Self::InLabel(text), Self::Subtree(suffix)) => {
                text.split('.').count() > suffix.split('.').count() && labels_meet(text, suffix)
            }
            (Self::InLabel(a), Self::InLabel(b)) => {
                a.split('.').count() == b.split('.').count() && labels_meet(a, b)
            }
            (Self::Exact(_), _) | (_, Self::Exact(_)) => false,
        }
    }
}

/// True when `name` is `suffix` or lies below it.
fn within(name: &str, suffix: &str) -> bool {
    name.strip_suffix(suffix)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// Compares labels from the right, as many as both have.
fn labels_meet(a: &str, b: &str) -> bool {
    a.rsplit('.')
        .zip(b.rsplit('.'))
        .all(|(a, b)| match (a.split_once('*'), b.split_once('*')) {
            (None, None) => a == b,
            (Some(pattern), None) => label_matches(pattern, b),
            (None, Some(pattern)) => label_matches(pattern, a),
            (Some((before, after)), Some((other_before, other_after))) => {
                (before.starts_with(other_before) || other_before.starts_with(before))
                    && (after.ends_with(other_after) || other_after.ends_with(after))
            }
        })
}

fn label_matches((before, after): (&str, &str), label: &str) -> bool {
    label
        .strip_prefix(before)
        .is_some_and(|rest| rest.ends_with(after))
}

/// Translates ordered first-match rewrites into a shoes `hosts` map.
///
/// Two differences from sing-box are bridged here. A sing-box `*.x` also
/// answers for `x`, a shoes `*.x` does not, so both keys are written. And
/// sing-box takes the first matching entry while shoes prefers an exact name,
/// then the longest wildcard, then the one that sorts first. An entry that an
/// earlier one covers entirely is left out: sing-box would never reach it. When
/// two wildcards only share some names and shoes would prefer the later one,
/// the map cannot express the order and the rewrites are refused.
fn hosts(rewrites: &[Rewrite]) -> Result<Vec<(String, Vec<IpAddr>)>, Refused> {
    let mut earlier: Vec<Pattern> = Vec::new();
    let mut out: Vec<(String, Vec<IpAddr>)> = Vec::new();
    for (index, rewrite) in rewrites.iter().enumerate() {
        let place = at(format!("rewrites[{index}]"));
        let pattern = rewrite.pattern.clone();
        let Some(parsed) = Pattern::parse(&pattern) else {
            return Err(place(ConfigError::InvalidRewritePattern { pattern }));
        };
        if rewrite.addresses.is_empty() {
            return Err(place(ConfigError::RewriteWithoutAddresses { pattern }));
        }
        let addresses: Vec<IpAddr> = rewrite.addresses.iter().map(IpAddr::to_canonical).collect();
        if earlier.iter().any(|entry| entry.covers(&parsed)) {
            continue;
        }
        let key = parsed.key();
        for entry in &earlier {
            let own = entry.key();
            let first = own.len() > key.len() || (own.len() == key.len() && own < key);
            if entry.overlaps(&parsed) && !first {
                return Err(place(ConfigError::RewriteOrder {
                    earlier: own,
                    later: key,
                }));
            }
        }
        if let Pattern::Subtree(suffix) = &parsed {
            let bare = Pattern::Exact(suffix.clone());
            if !earlier.iter().any(|entry| entry.covers(&bare)) {
                out.push((suffix.clone(), addresses.clone()));
            }
        }
        out.push((key, addresses));
        earlier.push(parsed);
    }
    Ok(out)
}

/// A kernel interface name: 1 to 15 bytes (`IFNAMSIZ` less the NUL).
fn interface(value: &str) -> Result<&str, ConfigError> {
    let valid = (1..=15).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if valid {
        Ok(value)
    } else {
        Err(ConfigError::InvalidInterface {
            value: value.to_owned(),
        })
    }
}

fn absolute(path: &Path) -> Result<&str, ConfigError> {
    path.to_str()
        .filter(|_| path.is_absolute())
        .ok_or_else(|| ConfigError::InvalidPath {
            path: path.to_path_buf(),
        })
}

/// Lowercases a domain name and drops one root dot; `None` when it is not a
/// name shoes accepts (ASCII labels of 1 to 63 bytes, 253 in total).
fn domain(value: &str) -> Option<String> {
    let name = value
        .strip_suffix('.')
        .unwrap_or(value)
        .to_ascii_lowercase();
    let valid = (1..=253).contains(&name.len())
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        });
    valid.then_some(name)
}

/// Normalizes an address or a CIDR to `address/prefix`. `None` also for an
/// IPv4-mapped IPv6 address: shoes compares those as IPv4 and refuses the
/// mapped spelling.
fn cidr(value: &str) -> Option<String> {
    let (address, prefix) = match value.split_once('/') {
        Some((address, prefix)) => (address, Some(prefix)),
        None => (value, None),
    };
    let address: IpAddr = address.parse().ok()?;
    if address.to_canonical() != address {
        return None;
    }
    let width = if address.is_ipv4() { 32 } else { 128 };
    let prefix = match prefix {
        Some(prefix) if prefix.bytes().all(|byte| byte.is_ascii_digit()) => prefix
            .parse::<u8>()
            .ok()
            .filter(|prefix| *prefix <= width)?,
        Some(_) => return None,
        None => width,
    };
    Some(format!("{address}/{prefix}"))
}

/// A YAML double-quoted scalar.
fn quoted(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => write!(out, "\\u{:04x}", c as u32).expect("String"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn addresses(values: &[&str]) -> Vec<IpAddr> {
        values
            .iter()
            .map(|value| value.parse().expect("an address"))
            .collect()
    }

    fn rewrite(pattern: &str, to: &[&str]) -> Rewrite {
        Rewrite {
            pattern: pattern.to_owned(),
            addresses: addresses(to),
        }
    }

    /// The smallest configuration that renders.
    fn minimal() -> EngineConfig {
        EngineConfig {
            tun: Tun {
                device: "opkgtun0".to_owned(),
                mtu: 1500,
            },
            controller: Controller {
                socket: PathBuf::from("/var/run/awgm-core/mod-shoes/clash.sock"),
                selection_file: PathBuf::from("/var/run/awgm-core/mod-shoes/selections.json"),
                secret: Secret::new("controller-secret"),
            },
            dns: Dns {
                servers: strings(&["udp://192.168.1.1"]),
                rewrites: Vec::new(),
                fake_ip: None,
                suppress_https: false,
            },
            tunnels: Vec::new(),
            groups: Vec::new(),
            rules: Vec::new(),
            fallback: Target::Direct,
            rule_cache_dir: None,
        }
    }

    /// A configuration that uses every part of the model. `dir` holds the
    /// rule-set file and the controller socket.
    pub(crate) fn full(dir: &Path) -> EngineConfig {
        let mut config = minimal();
        config.controller.socket = dir.join("clash.sock");
        config.controller.selection_file = dir.join("selections.json");
        config.dns.rewrites = vec![
            rewrite("*.lan.example", &["192.168.1.1", "fd00::1"]),
            rewrite("nas.example", &["192.168.1.10"]),
            rewrite("node*.example", &["192.168.1.11"]),
        ];
        config.dns.fake_ip = Some(FakeIp {
            ipv4_range: "198.18.0.0/15".to_owned(),
            ipv6_range: Some("fc00::/18".to_owned()),
            state_file: dir.join("fake-ip.json"),
        });
        config.tunnels = vec![
            Tunnel {
                tag: "t-7f3k2q".to_owned(),
                interface: "opkgtun3".to_owned(),
            },
            Tunnel {
                tag: "t-work".to_owned(),
                interface: "nwg2".to_owned(),
            },
        ];
        config.rules = vec![
            Rule {
                quic: true,
                target: Target::Block,
                ..Rule::default()
            },
            Rule {
                domains: strings(&["Direct.Example."]),
                target: Target::Direct,
                ..Rule::default()
            },
            Rule {
                sources: strings(&["192.168.1.50", "192.168.1.64/26"]),
                domain_suffixes: strings(&["example.com"]),
                ip_cidrs: strings(&["203.0.113.0/24", "2001:db8::/32"]),
                rule_sets: vec![RuleSet::Remote {
                    name: "set".to_owned(),
                    url: "https://lists.example/set.json".to_owned(),
                    format: RuleSetFormat::Source,
                    update_interval: None,
                    via: Target::Direct,
                }],
                target: Target::Tunnel("t-7f3k2q".to_owned()),
                ..Rule::default()
            },
            Rule {
                domain_suffixes: strings(&["example.com", "example.org"]),
                target: Target::Tunnel("t-work".to_owned()),
                ..Rule::default()
            },
        ];
        config
    }

    fn error(config: &EngineConfig) -> ConfigError {
        render(config).expect_err("the configuration is refused")
    }

    // B13, B18: the minimal file is the controller entry and the TUN entry;
    // the host owns the device, UDP flows idle for 300 s, names are sniffed.
    #[test]
    fn b13_b18_minimal_file() {
        assert_eq!(
            render(&minimal()).expect("renders"),
            "- clash_api_path: \"/var/run/awgm-core/mod-shoes/clash.sock\"\n\
             \x20 secret: \"controller-secret\"\n\
             \n\
             - cache_file_path: \"/var/run/awgm-core/mod-shoes/selections.json\"\n\
             \n\
             - device_name: \"opkgtun0\"\n\
             \x20 name: awgm.tun\n\
             \x20 external_configuration: true\n\
             \x20 mtu: 1500\n\
             \x20 udp_idle_timeout_secs: 300\n\
             \x20 sniff: true\n\
             \x20 dns_hijack: true\n\
             \x20 dns:\n\
             \x20   servers: [\"udp://192.168.1.1\"]\n\
             \x20 rules:\n\
             \x20   - conditions: {ip_cidr: [\"10.0.0.0/8\", \"172.16.0.0/12\", \"192.168.0.0/16\", \"127.0.0.0/8\", \"169.254.0.0/16\", \"224.0.0.0/4\", \"0.0.0.0/32\", \"fc00::/7\", \"::1/128\", \"fe80::/10\", \"ff00::/8\", \"::/128\"]}\n\
             \x20     client_chain: {protocol: {type: direct}}\n\
             \x20     no_resolve: true\n\
             \x20   - conditions: {any_destination: true}\n\
             \x20     client_chain: {protocol: {type: direct}}\n"
        );
    }

    // B14-B17: the whole model in one file, byte for byte.
    #[test]
    fn b14_b17_full_file() {
        let expected = r#"- global_settings:
    dns_https_records: suppress

- clash_api_path: "/run/x/clash.sock"
  secret: "controller-secret"

- cache_file_path: "/run/x/selections.json"

- client_group: "via.t-7f3k2q"
  client_chains:
    - chain:
        - name: "t-7f3k2q"
          bind_interface: "opkgtun3"
          protocol: {type: direct}

- client_group: "via.t-work"
  client_chains:
    - chain:
        - name: "t-work"
          bind_interface: "nwg2"
          protocol: {type: direct}

- client_group: "spare"
  type: fallback
  url: "https://www.gstatic.com/generate_204"
  interval: 60
  lazy: false
  close_on_failure: true
  client_chains:
    - chain: "via.t-work"
    - chain: "via.t-7f3k2q"

- rule_source_group: awgm-fake
  rules:
    - {domain: ["awgm-fake.invalid"]}
    - {domain_suffix: ["example.com"]}
    - {name: "set", url: "https://lists.example/set.json", format: singbox_json, download: {client_chain: {protocol: {type: direct}}, bootstrap_url: system}}
    - {domain_suffix: ["example.com", "example.org"]}

- device_name: "opkgtun0"
  name: awgm.tun
  external_configuration: true
  mtu: 1500
  udp_idle_timeout_secs: 300
  sniff: true
  dns_hijack: true
  dns:
    servers: ["udp://192.168.1.1"]
    hosts:
      "lan.example": ["192.168.1.1", "fd00::1"]
      "*.lan.example": ["192.168.1.1", "fd00::1"]
      "nas.example": ["192.168.1.10"]
      "node*.example": ["192.168.1.11"]
    fake_ip:
      ipv4_range: "198.18.0.0/15"
      ipv6_range: "fc00::/18"
      state_file: "/run/x/fake-ip.json"
      max_entries: 65536
      missing_family: nodata
      https_records: suppress
      only_rule_source_group: awgm-fake
  rules:
    - conditions: {ip_cidr: ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "127.0.0.0/8", "169.254.0.0/16", "224.0.0.0/4", "0.0.0.0/32", "fc00::/7", "::1/128", "fe80::/10", "ff00::/8", "::/128"]}
      client_chain: {protocol: {type: direct}}
      no_resolve: true
    - conditions: {protocol: quic}
      action: block
    - conditions: {domain: ["direct.example"]}
      client_chain: {protocol: {type: direct}}
    - conditions: {all: [{source_ip_cidr: ["192.168.1.50/32", "192.168.1.64/26"]}, {any: [{domain_suffix: ["example.com"]}, {name: "set", url: "https://lists.example/set.json", format: singbox_json, download: {client_chain: {protocol: {type: direct}}, bootstrap_url: system}}, {ip_cidr: ["203.0.113.0/24", "2001:db8::/32"]}]}]}
      client_chain: "via.t-7f3k2q"
      no_resolve: true
    - conditions: {domain_suffix: ["example.com", "example.org"]}
      client_chain: "via.t-work"
    - conditions: {any_destination: true}
      client_chain: {protocol: {type: direct}}
"#;
        let mut config = full(Path::new("/run/x"));
        config.dns.suppress_https = true;
        config.groups = vec![group("spare", GroupKind::Fallback, &["t-work", "t-7f3k2q"])];
        assert_eq!(render(&config).expect("renders"), expected);
    }

    // B15: the fallback target is the last policy, whatever it is.
    #[test]
    fn b15_fallback_block_and_tunnel() {
        let mut config = minimal();
        config.fallback = Target::Block;
        let yaml = render(&config).expect("renders");
        assert!(yaml.ends_with("    - conditions: {any_destination: true}\n      action: block\n"));

        config.tunnels = vec![Tunnel {
            tag: "t1".to_owned(),
            interface: "nwg0".to_owned(),
        }];
        config.fallback = Target::Tunnel("t1".to_owned());
        let yaml = render(&config).expect("renders");
        assert!(yaml.ends_with(
            "    - conditions: {any_destination: true}\n      client_chain: \"via.t1\"\n"
        ));
    }

    // B16: only names that a rule sends somewhere other than direct get a
    // synthetic address; the group is valid without any, and neither a family
    // without a pool nor an HTTPS record gives a real address.
    #[test]
    fn b16_fake_dns_covers_only_diverted_names() {
        let mut config = minimal();
        config.dns.fake_ip = Some(FakeIp {
            ipv4_range: "198.18.0.0/15".to_owned(),
            ipv6_range: None,
            state_file: PathBuf::from("/run/x/fake-ip.json"),
        });
        config.rules = vec![Rule {
            domains: strings(&["direct.example"]),
            ..Rule::default()
        }];
        let yaml = render(&config).expect("renders");
        assert!(yaml.contains(
            "- rule_source_group: awgm-fake\n  rules:\n    - {domain: [\"awgm-fake.invalid\"]}\n\n"
        ));
        assert!(yaml.contains(
            "    fake_ip:\n      ipv4_range: \"198.18.0.0/15\"\n      state_file: \"/run/x/fake-ip.json\"\n      max_entries: 65536\n      missing_family: nodata\n      https_records: suppress\n      only_rule_source_group: awgm-fake\n"
        ));

        config.rules[0].target = Target::Block;
        let yaml = render(&config).expect("renders");
        assert!(yaml.contains(
            "    - {domain: [\"awgm-fake.invalid\"]}\n    - {domain: [\"direct.example\"]}\n\n"
        ));

        config.dns.fake_ip = None;
        let yaml = render(&config).expect("renders");
        assert!(!yaml.contains("fake"), "{yaml}");
        assert!(yaml.contains("  dns_hijack: true\n"), "{yaml}");
    }

    // B16: the number of names fits a small pool; a pool without room for one
    // is refused.
    #[test]
    fn b16_fake_dns_entries_fit_the_pool() {
        let with = |range: &str| {
            let mut config = minimal();
            config.dns.fake_ip = Some(FakeIp {
                ipv4_range: range.to_owned(),
                ipv6_range: None,
                state_file: PathBuf::from("/run/x/fake-ip.json"),
            });
            render(&config)
        };
        for (range, entries) in [
            ("10.128.0.0/9", 65_536),
            ("198.20.0.0/16", 65_533),
            ("198.51.100.0/24", 253),
            ("198.51.100.0/30", 1),
        ] {
            let yaml = with(range).expect("renders");
            assert!(
                yaml.contains(&format!("      max_entries: {entries}\n")),
                "{yaml}"
            );
        }
        for range in ["198.51.100.0/31", "198.51.100.1"] {
            assert_eq!(
                with(range),
                Err(ConfigError::InvalidFakeRange {
                    value: range.to_owned()
                })
            );
        }
    }

    fn remote(url: &str, update_interval: Option<&str>, via: Target) -> RuleSet {
        RuleSet::Remote {
            name: "ads".to_owned(),
            url: url.to_owned(),
            format: RuleSetFormat::Binary,
            update_interval: update_interval.map(str::to_owned),
            via,
        }
    }

    fn with_remote(set: RuleSet) -> EngineConfig {
        let mut config = minimal();
        config.tunnels = vec![Tunnel {
            tag: "t1".to_owned(),
            interface: "nwg0".to_owned(),
        }];
        config.rules = vec![Rule {
            rule_sets: vec![set],
            target: Target::Block,
            ..Rule::default()
        }];
        config
    }

    // B35: shoes is told to download the list, over the chosen route; a cache
    // directory appears only when the user set one.
    #[test]
    fn b35_remote_rule_sets_are_downloaded_by_shoes() {
        let url = "https://lists.example/a.srs?k=1";
        let mut config = with_remote(remote(url, None, Target::Direct));
        let yaml = render(&config).expect("renders");
        assert!(
            yaml.contains(
                "    - conditions: {name: \"ads\", url: \"https://lists.example/a.srs?k=1\", format: srs, \
                 download: {client_chain: {protocol: {type: direct}}, bootstrap_url: system}}\n      \
                 action: block\n      no_resolve: true\n"
            ),
            "{yaml}"
        );
        assert!(!yaml.contains("global_settings"), "{yaml}");

        config = with_remote(remote(url, Some("1d"), Target::Tunnel("t1".to_owned())));
        config.rule_cache_dir = Some(PathBuf::from("/opt/var/rules"));
        let yaml = render(&config).expect("renders");
        assert!(
            yaml.starts_with("- global_settings:\n    rule_cache_dir: \"/opt/var/rules\"\n\n"),
            "{yaml}"
        );
        assert!(
            yaml.contains(
                "format: srs, update_interval: \"1d\", download: {client_chain: \
                 {bind_interface: \"nwg0\", protocol: {type: direct}}, bootstrap_url: system}}"
            ),
            "{yaml}"
        );
    }

    // B35: a URL or a route shoes cannot use refuses the configuration, and
    // the refusal does not repeat the URL.
    #[test]
    fn b35_refused_remote_rule_sets() {
        for url in [
            "",
            "https://",
            "ftp://lists.example/a.srs",
            "https://lists.example/a b?token",
        ] {
            let refused = error(&with_remote(remote(url, None, Target::Direct)));
            assert_eq!(refused, ConfigError::InvalidRuleSetUrl { rule: 0 });
            assert!(!refused.to_string().contains("token"));
        }
        let url = "https://lists.example/a.srs";
        assert_eq!(
            error(&with_remote(remote(url, None, Target::Block))),
            ConfigError::UnsupportedDownloadRoute { rule: 0 }
        );
        assert_eq!(
            error(&with_remote(remote(
                url,
                None,
                Target::Tunnel("gone".to_owned())
            ))),
            ConfigError::UnknownTunnel {
                tag: "gone".to_owned()
            }
        );
        let mut config = minimal();
        config.rule_cache_dir = Some(PathBuf::from("rules"));
        assert_eq!(
            error(&config),
            ConfigError::InvalidPath {
                path: PathBuf::from("rules")
            }
        );
    }

    // B32: private destinations go direct before any rule of the user, even
    // one that blocks everything they match, and without resolving names.
    #[test]
    fn b32_private_destinations_go_direct_first() {
        let mut config = minimal();
        config.fallback = Target::Block;
        config.rules = vec![Rule {
            ip_cidrs: strings(&["0.0.0.0/0"]),
            target: Target::Block,
            ..Rule::default()
        }];
        let yaml = render(&config).expect("renders");
        let (_, rules) = yaml.split_once("  rules:\n").expect("rules");
        assert!(
            rules.starts_with(
                "    - conditions: {ip_cidr: [\"10.0.0.0/8\", \"172.16.0.0/12\", \
                 \"192.168.0.0/16\", \"127.0.0.0/8\", \"169.254.0.0/16\", \"224.0.0.0/4\", \
                 \"0.0.0.0/32\", \"fc00::/7\", \"::1/128\", \"fe80::/10\", \"ff00::/8\", \
                 \"::/128\"]}\n      client_chain: {protocol: {type: direct}}\n      \
                 no_resolve: true\n    - conditions: {ip_cidr: [\"0.0.0.0/0\"]}\n"
            ),
            "{rules}"
        );
    }

    // B15: a rule that looks at addresses does not make shoes resolve names.
    #[test]
    fn b15_address_rules_do_not_resolve() {
        let mut config = minimal();
        config.rules = vec![Rule {
            ip_cidrs: strings(&["203.0.113.7"]),
            target: Target::Block,
            ..Rule::default()
        }];
        let yaml = render(&config).expect("renders");
        assert!(yaml.contains(
            "    - conditions: {ip_cidr: [\"203.0.113.7/32\"]}\n      action: block\n      no_resolve: true\n"
        ));
    }

    fn hosts_of(rewrites: Vec<Rewrite>) -> Vec<(String, Vec<IpAddr>)> {
        hosts(&rewrites).expect("the rewrites translate")
    }

    fn host(name: &str, to: &[&str]) -> (String, Vec<IpAddr>) {
        (name.to_owned(), addresses(to))
    }

    // B17: `*.x` answers for `x` too in sing-box, so both keys are written.
    #[test]
    fn b17_subtree_pattern_covers_the_bare_name() {
        assert_eq!(
            hosts_of(vec![rewrite("*.Example.com.", &["192.0.2.1"])]),
            [
                host("example.com", &["192.0.2.1"]),
                host("*.example.com", &["192.0.2.1"])
            ]
        );
    }

    // B17: the first matching rewrite wins. shoes prefers an exact name and
    // then the longest wildcard, so an entry hidden by an earlier one is left
    // out, and an earlier exact name keeps its own answer.
    #[test]
    fn b17_first_match_order_is_kept() {
        assert_eq!(
            hosts_of(vec![
                rewrite("a.example.com", &["192.0.2.1"]),
                rewrite("*.example.com", &["192.0.2.2"]),
                // Hidden by `*.example.com`: exact, the suffix itself, a subtree.
                rewrite("b.example.com", &["192.0.2.3"]),
                rewrite("example.com", &["192.0.2.4"]),
                rewrite("*.c.example.com", &["192.0.2.5"]),
                // Hidden by the first entry.
                rewrite("a.example.com", &["192.0.2.6"]),
                // Not hidden: another tree whose name only ends the same way.
                rewrite("notexample.com", &["192.0.2.7"]),
                // An exact name first, then its subtree: the name keeps its answer.
                rewrite("d.example.net", &["192.0.2.8"]),
                rewrite("*.d.example.net", &["192.0.2.9"]),
            ]),
            [
                host("a.example.com", &["192.0.2.1"]),
                host("example.com", &["192.0.2.2"]),
                host("*.example.com", &["192.0.2.2"]),
                host("notexample.com", &["192.0.2.7"]),
                host("d.example.net", &["192.0.2.8"]),
                host("*.d.example.net", &["192.0.2.9"]),
            ]
        );
    }

    // B17: a narrower subtree before a wider one stays: shoes picks the longer
    // wildcard, which is the earlier entry.
    #[test]
    fn b17_narrow_subtree_before_wide_one() {
        assert_eq!(
            hosts_of(vec![
                rewrite("*.a.example.com", &["192.0.2.1"]),
                rewrite("*.example.com", &["192.0.2.2"]),
            ]),
            [
                host("a.example.com", &["192.0.2.1"]),
                host("*.a.example.com", &["192.0.2.1"]),
                host("example.com", &["192.0.2.2"]),
                host("*.example.com", &["192.0.2.2"]),
            ]
        );
    }

    // B17: `*` inside a label is passed on as is and takes part in the order.
    #[test]
    fn b17_star_inside_a_label() {
        assert_eq!(
            hosts_of(vec![
                rewrite("Node*.example.com.", &["192.0.2.1"]),
                // Hidden: matched by the first entry.
                rewrite("node7.example.com", &["192.0.2.2"]),
                rewrite("node1*.example.com", &["192.0.2.3"]),
                // Not hidden: `*` does not span labels.
                rewrite("a.node7.example.com", &["192.0.2.4"]),
                // The bare name belongs to the first entry, the rest does not.
                rewrite("*.node8.example.com", &["192.0.2.5"]),
                rewrite("*.example.com", &["192.0.2.6"]),
                // Hidden by the subtree before it.
                rewrite("*x.example.com", &["192.0.2.7"]),
            ]),
            [
                host("node*.example.com", &["192.0.2.1"]),
                host("a.node7.example.com", &["192.0.2.4"]),
                host("*.node8.example.com", &["192.0.2.5"]),
                host("example.com", &["192.0.2.6"]),
                host("*.example.com", &["192.0.2.6"]),
            ]
        );
    }

    // B17: when shoes would answer from the later of two overlapping wildcards,
    // the rewrites are refused; the other order and disjoint ones are fine.
    #[test]
    fn b17_order_shoes_cannot_keep_is_refused() {
        let translate = |first: &str, second: &str| {
            hosts(&[
                rewrite(first, &["192.0.2.1"]),
                rewrite(second, &["192.0.2.2"]),
            ])
        };
        for (first, second) in [
            ("a*.example.com", "*bcd.example.com"),
            ("x.*.example.com", "*.long.example.com"),
            // Equal length: shoes takes the one that sorts first.
            ("b*.example.com", "*c.example.com"),
        ] {
            assert_eq!(
                translate(first, second).map_err(|refused| refused.error),
                Err(ConfigError::RewriteOrder {
                    earlier: first.to_owned(),
                    later: second.to_owned(),
                })
            );
            assert!(translate(second, first).is_ok(), "{second} {first}");
        }
        for (first, second) in [
            ("a*.example.com", "bcd*.example.com"),
            ("a*.example.com", "*.bcd.example.com"),
            ("a*.example.com", "*bcd.example.net"),
        ] {
            assert!(translate(first, second).is_ok(), "{first} {second}");
        }
    }

    // B17: an IPv4-mapped address answers A queries, as in the Go module.
    #[test]
    fn b17_mapped_address_becomes_ipv4() {
        assert_eq!(
            hosts_of(vec![rewrite("x.example", &["::ffff:192.0.2.1"])]),
            [host("x.example", &["192.0.2.1"])]
        );
    }

    // B17: rewrites shoes cannot express are refused, not altered.
    #[test]
    fn b17_refused_rewrites() {
        let with = |rewrite: Rewrite| {
            let mut config = minimal();
            config.dns.rewrites = vec![rewrite];
            error(&config)
        };
        for pattern in [
            "", "*", "*.", "node*", "a*.b*.c", "*.b*.c", ".nas.lan", "a b.c",
        ] {
            assert_eq!(
                with(rewrite(pattern, &["192.0.2.1"])),
                ConfigError::InvalidRewritePattern {
                    pattern: pattern.to_owned()
                }
            );
        }
        assert_eq!(
            with(rewrite("example.com", &[])),
            ConfigError::RewriteWithoutAddresses {
                pattern: "example.com".to_owned()
            }
        );
    }

    // B17: an unspecified address is the answer as written.
    #[test]
    fn b17_unspecified_address_is_an_answer() {
        assert_eq!(
            hosts_of(vec![rewrite("ads.example", &["0.0.0.0", "::"])]),
            [host("ads.example", &["0.0.0.0", "::"])]
        );
    }

    // B19: every invalid part refuses the whole configuration and names itself.
    #[test]
    fn b19_invalid_parts_are_refused() {
        let edit = |change: fn(&mut EngineConfig)| {
            let mut config = full(Path::new("/run/x"));
            change(&mut config);
            error(&config)
        };
        let invalid_interface = |value: &str| ConfigError::InvalidInterface {
            value: value.to_owned(),
        };

        assert_eq!(edit(|c| c.tun.device.clear()), invalid_interface(""));
        assert_eq!(
            edit(|c| c.tun.device = "sixteen-chars-xx".to_owned()),
            invalid_interface("sixteen-chars-xx")
        );
        assert_eq!(
            edit(|c| c.tunnels[0].interface = "a b".to_owned()),
            invalid_interface("a b")
        );
        assert_eq!(
            edit(|c| c.controller.socket = PathBuf::from("clash.sock")),
            ConfigError::InvalidPath {
                path: PathBuf::from("clash.sock")
            }
        );
        assert_eq!(
            edit(|c| c.controller.secret = Secret::new("")),
            ConfigError::InvalidSecret
        );
        for secret in ["a\nb", "a ", "\u{e9}"] {
            let mut config = minimal();
            config.controller.secret = Secret::new(secret);
            assert_eq!(error(&config), ConfigError::InvalidSecret);
        }
        assert_eq!(edit(|c| c.dns.servers.clear()), ConfigError::NoDnsServers);
        for server in ["192.168.1.1", "udp://", "system", "tls://a b"] {
            let mut config = minimal();
            config.dns.servers = strings(&[server]);
            assert_eq!(
                error(&config),
                ConfigError::InvalidDnsServer {
                    value: server.to_owned()
                }
            );
        }
        for server in [
            "https://[2001:db8::53]/dns-query",
            "tls://[2001:db8::53]:853",
            "h3://[2001:db8::53]/dns-query",
        ] {
            let mut config = minimal();
            config.dns.servers = strings(&["https://1.1.1.1/dns-query", server]);
            assert_eq!(
                error(&config),
                ConfigError::EncryptedDnsByIpv6 {
                    value: server.to_owned()
                }
            );
        }
        let mut config = minimal();
        config.dns.servers = strings(&[
            "udp://[2001:db8::53]",
            "tcp://[2001:db8::53]:53",
            "https://dns.example/[a]",
        ]);
        render(&config).expect("renders");
        assert_eq!(
            edit(|c| c.dns.fake_ip.as_mut().expect("set").ipv4_range = "fc00::/18".to_owned()),
            ConfigError::InvalidFakeRange {
                value: "fc00::/18".to_owned()
            }
        );
        assert_eq!(
            edit(|c| c.dns.fake_ip.as_mut().expect("set").ipv6_range =
                Some("198.18.0.0/15".to_owned())),
            ConfigError::InvalidFakeRange {
                value: "198.18.0.0/15".to_owned()
            }
        );
        assert_eq!(
            edit(|c| c.tunnels[1].tag = "has.dot".to_owned()),
            ConfigError::InvalidTunnelTag {
                tag: "has.dot".to_owned()
            }
        );
        assert_eq!(
            edit(|c| c.tunnels[1].tag = "DIRECT".to_owned()),
            ConfigError::InvalidTunnelTag {
                tag: "DIRECT".to_owned()
            }
        );
        assert_eq!(
            edit(|c| c.rules[2].sources[0] = "::ffff:192.0.2.1".to_owned()),
            ConfigError::InvalidCidr {
                rule: 2,
                value: "::ffff:192.0.2.1".to_owned()
            }
        );
        assert_eq!(
            edit(|c| c.tunnels[1].tag = "t-7f3k2q".to_owned()),
            ConfigError::DuplicateTunnelTag {
                tag: "t-7f3k2q".to_owned()
            }
        );
        assert_eq!(
            edit(|c| c.rules[1] = Rule::default()),
            ConfigError::EmptyRule { rule: 1 }
        );
        assert_eq!(
            edit(|c| c.rules[3].target = Target::Tunnel("gone".to_owned())),
            ConfigError::UnknownTunnel {
                tag: "gone".to_owned()
            }
        );
        assert_eq!(
            edit(|c| c.fallback = Target::Tunnel("gone".to_owned())),
            ConfigError::UnknownTunnel {
                tag: "gone".to_owned()
            }
        );
        assert_eq!(
            edit(|c| c.rules[2].sources[1] = "192.168.1.64/33".to_owned()),
            ConfigError::InvalidCidr {
                rule: 2,
                value: "192.168.1.64/33".to_owned()
            }
        );
        assert_eq!(
            edit(|c| c.rules[2].ip_cidrs[0] = "example.com".to_owned()),
            ConfigError::InvalidCidr {
                rule: 2,
                value: "example.com".to_owned()
            }
        );
        for name in ["*.example.com", ".example.com", "a..b", "exa mple.com", ""] {
            let mut config = full(Path::new("/run/x"));
            config.rules[3].domain_suffixes[0] = name.to_owned();
            assert_eq!(
                error(&config),
                ConfigError::InvalidDomain {
                    rule: 3,
                    value: name.to_owned()
                }
            );
        }
    }

    // B18: a secret with YAML metacharacters stays one scalar.
    #[test]
    fn b18_secret_is_quoted() {
        let mut config = minimal();
        config.controller.secret = Secret::new(r#"a"b\c: #d"#);
        let yaml = render(&config).expect("renders");
        assert!(yaml.contains("  secret: \"a\\\"b\\\\c: #d\"\n"), "{yaml}");
    }

    // B20: the secret does not show in Debug output of the model.
    #[test]
    fn b20_debug_hides_the_secret() {
        let debug = format!("{:?}", minimal());
        assert!(!debug.contains("controller-secret"), "{debug}");
        assert!(debug.contains("Secret(***)"), "{debug}");
    }

    // B10: equal configurations need nothing; the controller, the Fake DNS
    // pools and the device need a restart, anything else a reload.
    #[test]
    fn b10_apply_kind() {
        let running = full(Path::new("/run/x"));
        assert_eq!(apply_kind(&running, &running.clone()), Apply::Unchanged);

        let mut wanted = running.clone();
        wanted.rules.pop();
        assert_eq!(apply_kind(&running, &wanted), Apply::Reload);
        wanted = running.clone();
        wanted.tun.mtu = 1400;
        assert_eq!(apply_kind(&running, &wanted), Apply::Reload);

        wanted = running.clone();
        wanted.controller.secret = Secret::new("another");
        assert_eq!(apply_kind(&running, &wanted), Apply::Restart);
        wanted.rules.pop();
        assert_eq!(apply_kind(&running, &wanted), Apply::Restart);

        wanted = running.clone();
        wanted.dns.fake_ip = None;
        assert_eq!(apply_kind(&running, &wanted), Apply::Restart);
        wanted = running.clone();
        wanted.tun.device = "opkgtun1".to_owned();
        assert_eq!(apply_kind(&running, &wanted), Apply::Restart);
        wanted = running.clone();
        wanted.rule_cache_dir = Some(PathBuf::from("/opt/var/rules"));
        assert_eq!(apply_kind(&running, &wanted), Apply::Restart);
    }

    fn group(tag: &str, kind: GroupKind, members: &[&str]) -> Group {
        Group {
            tag: tag.to_owned(),
            kind,
            members: strings(members),
        }
    }

    fn with_groups(groups: Vec<Group>) -> EngineConfig {
        let mut config = full(Path::new("/run/x"));
        config.groups = groups;
        config
    }

    // B34: the three kinds of 2.x with its check address, interval and
    // tolerance, never lazy; rules and the fallback target reach them.
    #[test]
    fn b34_groups_are_written_as_2x_has_them() {
        let members = ["t-work", "t-7f3k2q"];
        let mut config = with_groups(vec![
            group("pick", GroupKind::Selector, &members),
            group("fast", GroupKind::UrlTest, &members),
            group("spare", GroupKind::Fallback, &members),
        ]);
        config.rules[3].target = Target::Group("fast".to_owned());
        config.fallback = Target::Group("spare".to_owned());
        let yaml = render(&config).expect("renders");
        let chains =
            "  client_chains:\n    - chain: \"via.t-work\"\n    - chain: \"via.t-7f3k2q\"\n\n";
        let check = "  url: \"https://www.gstatic.com/generate_204\"\n  interval: 60\n";
        assert!(
            yaml.contains(&format!(
                "- client_group: \"pick\"\n  type: selector\n{chains}\
                 - client_group: \"fast\"\n  type: url-test\n{check}  tolerance: 50\n  lazy: false\n{chains}\
                 - client_group: \"spare\"\n  type: fallback\n{check}  lazy: false\n  close_on_failure: true\n{chains}"
            )),
            "{yaml}"
        );
        assert!(
            yaml.contains(
                "{domain_suffix: [\"example.com\", \"example.org\"]}\n      client_chain: \"fast\"\n"
            ),
            "{yaml}"
        );
        assert!(
            yaml.ends_with("{any_destination: true}\n      client_chain: \"spare\"\n"),
            "{yaml}"
        );
    }

    // B34: the choice in a selector goes to a file in the run directory, so it
    // survives a restart of shoes and not a reboot of the router.
    #[test]
    fn b34_selector_choices_are_kept_in_the_run_directory() {
        let run = Path::new("/run/x");
        let mut config = minimal();
        config.controller.selection_file = crate::process::ConfigFile::in_dir(run).selections();
        let yaml = render(&config).expect("renders");
        assert!(
            yaml.contains("\n- cache_file_path: \"/run/x/selections.json\"\n"),
            "{yaml}"
        );
        config.controller.selection_file = PathBuf::from("selections.json");
        assert_eq!(
            error(&config),
            ConfigError::InvalidPath {
                path: PathBuf::from("selections.json")
            }
        );
    }

    // B34: a group shoes could not run as meant refuses the configuration.
    #[test]
    fn b34_refused_groups() {
        let refused = |groups| error(&with_groups(groups));
        let one = |tag: &str, kind, members: &[&str]| refused(vec![group(tag, kind, members)]);
        let selector = GroupKind::Selector;
        assert_eq!(
            one("g", selector, &[]),
            ConfigError::EmptyGroup {
                tag: "g".to_owned()
            }
        );
        assert_eq!(
            one("g", selector, &["gone"]),
            ConfigError::UnknownTunnel {
                tag: "gone".to_owned()
            }
        );
        assert_eq!(
            one("g", selector, &["t-work", "t-work"]),
            ConfigError::DuplicateGroupMember {
                group: "g".to_owned(),
                tag: "t-work".to_owned()
            }
        );
        assert_eq!(
            one("has.dot", selector, &["t-work"]),
            ConfigError::InvalidTunnelTag {
                tag: "has.dot".to_owned()
            }
        );
        let taken = |tag: &str| ConfigError::DuplicateTunnelTag {
            tag: tag.to_owned(),
        };
        assert_eq!(one("t-work", selector, &["t-work"]), taken("t-work"));
        let twice = group("g", selector, &["t-work"]);
        assert_eq!(refused(vec![twice.clone(), twice]), taken("g"));

        let mut config = minimal();
        config.fallback = Target::Group("gone".to_owned());
        assert_eq!(
            error(&config),
            ConfigError::UnknownGroup {
                tag: "gone".to_owned()
            }
        );
        let url = "https://lists.example/a.srs";
        let through_a_group = remote(url, None, Target::Group("g".to_owned()));
        assert_eq!(
            error(&with_remote(through_a_group)),
            ConfigError::UnsupportedDownloadRoute { rule: 0 }
        );
    }
}
