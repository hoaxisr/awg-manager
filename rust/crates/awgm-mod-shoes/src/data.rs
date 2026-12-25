//! The data file (`MODULES.md` §5) and the routing model in it, with what the
//! model gives: the engine configuration and the routes into the TUN.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};

use awgm_proto::tunnel::TunnelId;
use serde::{Deserialize, Deserializer, Serialize};

use crate::config::{
    Controller, Dns, EngineConfig, FakeIp, Group, GroupKind, PRIVATE_RANGES, Rewrite, Rule,
    RuleSet, RuleSetFormat, Secret, Target, Tun, Tunnel, render_placed, valid_url,
};
use crate::lists::Lists;

/// Version of the data file; the `schema` of the manifest.
pub const SCHEMA: u32 = 1;

/// The device of a tunnel without a link. It does not exist, so what is sent
/// there fails instead of going direct (B47).
pub const NO_LINK: &str = "awgm.nolink";

/// MTU of the TUN, as `DefaultFakeIPTunParams` of 2.x has it.
pub const TUN_MTU: u16 = 1500;

/// Where copies of the rule lists are kept unless the model says otherwise: a
/// directory of the module beside its data file (B56).
pub const RULE_CACHE_DIR: &str = "shoes-rules";

/// Routes into the TUN that the rule lists may add, counted after their ranges
/// are merged (B62). Decided, Q23.
pub const LIST_ROUTE_LIMIT: usize = 2000;

/// The shortest `updateInterval` of a list while lists are kept on disk, in
/// seconds (B56): every refresh writes the whole list to flash, changed or not.
pub const MIN_CACHED_INTERVAL: u64 = 6 * 3600;

/// Seconds of an `updateInterval` in the form shoes takes. Another form is
/// refused by `shoes check`.
fn seconds(interval: &str) -> Option<u64> {
    let (number, unit) = interval.split_at_checked(interval.len().checked_sub(1)?)?;
    let factor = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => return None,
    };
    number.parse::<u64>().ok()?.checked_mul(factor)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Data {
    /// Checked by `awgm_store::load`.
    schema: u32,
    pub model: Model,
    pub owned: Owned,
    /// The member the user chose in a selector, by the tags of the group and of
    /// the tunnel (B34). One whose group or member is gone stays.
    #[serde(default)]
    pub choices: BTreeMap<String, TunnelId>,
}

impl Default for Data {
    fn default() -> Data {
        Data {
            schema: SCHEMA,
            model: Model::default(),
            owned: Owned::default(),
            choices: BTreeMap::new(),
        }
    }
}

/// The objects this module made in the system.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Owned {
    /// NDMS id of the TUN interface.
    pub tun: Option<String>,
    /// Destinations routed to it; written before the route is asked for.
    pub routes: Vec<String>,
    /// Time servers added to the router (B68), written before they are asked
    /// for.
    #[serde(default)]
    pub ntp: Vec<String>,
    /// The adding of them did not come to its end.
    #[serde(
        default,
        rename = "ntpUnfinished",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub ntp_unfinished: bool,
}

/// What the user sets up. `PUT model` replaces it whole.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Model {
    pub rules: Vec<RuleModel>,
    pub groups: Vec<GroupModel>,
    pub rule_sets: Vec<RuleSetModel>,
    pub rewrites: Vec<RewriteModel>,
    pub dns_servers: Vec<String>,
    pub fake_ip: Pools,
    /// "Suppress HTTPS" (Q15): every `HTTPS` and `SVCB` query is answered
    /// empty.
    #[serde(default)]
    pub suppress_https: bool,
    pub fallback: TargetModel,
    /// Where shoes keeps copies of the rule lists (B56): a path, one relative
    /// to the directory of the data file, or `null`, the default, for none.
    #[serde(default)]
    pub rule_cache_dir: Option<String>,
}

impl Default for Model {
    fn default() -> Model {
        Model {
            rules: Vec::new(),
            groups: Vec::new(),
            rule_sets: Vec::new(),
            rewrites: Vec::new(),
            // Encrypted: a provider can answer plain DNS itself, and a site it
            // blocks then does not open through a tunnel either. By address, so
            // that no name has to be looked up first. shoes takes the first
            // answer of the two.
            dns_servers: vec![
                "https://1.1.1.1/dns-query".to_owned(),
                "https://8.8.8.8/dns-query".to_owned(),
            ],
            fake_ip: Pools {
                enabled: true,
                ipv4_range: "198.18.0.0/15".to_owned(),
                ipv6_range: Some("fc00::/18".to_owned()),
            },
            suppress_https: false,
            fallback: TargetModel::Direct,
            rule_cache_dir: None,
        }
    }
}

/// Fake DNS.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Pools {
    pub enabled: bool,
    pub ipv4_range: String,
    pub ipv6_range: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum TargetModel {
    Direct,
    Block,
    Tunnel(TunnelId),
    Group(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleModel {
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub domain_suffixes: Vec<String>,
    #[serde(default)]
    pub ip_cidrs: Vec<String>,
    /// Tags of [`Model::rule_sets`].
    #[serde(default)]
    pub rule_sets: Vec<String>,
    #[serde(default)]
    pub quic: bool,
    pub target: TargetModel,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GroupKindModel {
    Selector,
    UrlTest,
    Fallback,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupModel {
    pub tag: String,
    /// The name the user reads; shoes gets the tag only.
    #[serde(
        default,
        deserialize_with = "trimmed",
        skip_serializing_if = "Option::is_none"
    )]
    pub title: Option<String>,
    pub kind: GroupKindModel,
    pub members: Vec<TunnelId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ListFormat {
    Srs,
    Json,
}

/// A remote rule list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleSetModel {
    pub tag: String,
    /// As [`GroupModel::title`].
    #[serde(
        default,
        deserialize_with = "trimmed",
        skip_serializing_if = "Option::is_none"
    )]
    pub title: Option<String>,
    pub url: String,
    pub format: ListFormat,
    pub update_interval: Option<String>,
    /// The tunnel the list is downloaded through; `None` is direct.
    pub via: Option<TunnelId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RewriteModel {
    pub pattern: String,
    /// IP addresses.
    pub addresses: Vec<String>,
}

/// A title without the spaces around it.
fn trimmed<'de, D: Deserializer<'de>>(from: D) -> Result<Option<String>, D::Error> {
    let title = Option::<String>::deserialize(from)?;
    Ok(title.map(|t| t.trim().to_owned()))
}

/// The name shoes gets for `set`, which is how it reports the list: the first
/// tag, in byte order, of the lists with this URL, because shoes refuses one
/// source with two names and a source is its URL whatever the format. A tag is
/// a valid name as it is.
fn list_name<'a>(sets: &'a [RuleSetModel], set: &'a RuleSetModel) -> &'a str {
    sets.iter()
        .filter(|other| other.url == set.url)
        .map(|other| other.tag.as_str())
        .min()
        .unwrap_or(&set.tag)
}

/// Why a model cannot be used, and where in it.
#[derive(Debug, PartialEq)]
pub struct Invalid {
    pub field: Option<String>,
    pub message: String,
}

impl Invalid {
    fn at(field: impl Into<String>, message: impl Into<String>) -> Invalid {
        Invalid {
            field: Some(field.into()),
            message: message.into(),
        }
    }
}

/// The title of `of`, a place in the model.
fn check_title(title: Option<&str>, of: &str) -> Result<(), Invalid> {
    let valid = |t: &str| (1..=64).contains(&t.chars().count()) && !t.chars().any(char::is_control);
    if title.is_none_or(valid) {
        return Ok(());
    }
    Err(Invalid::at(
        format!("{of}.title"),
        "a title is 1-64 characters, none of them a control one",
    ))
}

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.field {
            Some(field) => write!(f, "{field}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl Model {
    /// Where shoes keeps the copies of the rule lists (B56); a relative path
    /// is inside the directory of the data file.
    pub fn cache_dir(&self, data_dir: &Path) -> Result<Option<PathBuf>, Invalid> {
        let Some(dir) = &self.rule_cache_dir else {
            return Ok(None);
        };
        let dir = Path::new(dir);
        let inside = dir.components().all(|c| matches!(c, Component::Normal(_)));
        if dir.is_absolute() {
            Ok(Some(dir.to_owned()))
        } else if inside && dir.components().next().is_some() {
            Ok(Some(data_dir.join(dir)))
        } else {
            Err(Invalid::at("ruleCacheDir", "not a directory path"))
        }
    }

    /// Every tunnel the model names, with the places that name it.
    pub fn named_tunnels(&self) -> Vec<(String, &TunnelId)> {
        let mut named = Vec::new();
        for (index, rule) in self.rules.iter().enumerate() {
            if let TargetModel::Tunnel(id) = &rule.target {
                named.push((format!("rules[{index}].target"), id));
            }
        }
        if let TargetModel::Tunnel(id) = &self.fallback {
            named.push(("fallback".to_owned(), id));
        }
        for (index, group) in self.groups.iter().enumerate() {
            let place = || format!("groups[{index}].members");
            named.extend(group.members.iter().map(|id| (place(), id)));
        }
        for (index, set) in self.rule_sets.iter().enumerate() {
            let via = set.via.iter();
            named.extend(via.map(|id| (format!("ruleSets[{index}].via"), id)));
        }
        named
    }

    /// Every tunnel the model names.
    pub fn tunnels(&self) -> BTreeSet<TunnelId> {
        let named = self.named_tunnels();
        named.into_iter().map(|(_, id)| id.clone()).collect()
    }

    /// The member each selector uses (B34): the one the user chose while the
    /// group has it, else the first, as shoes takes them.
    pub fn choices(&self, chosen: &BTreeMap<String, TunnelId>) -> BTreeMap<String, TunnelId> {
        let selectors = self
            .groups
            .iter()
            .filter(|group| group.kind == GroupKindModel::Selector);
        selectors
            .filter_map(|group| {
                let kept = chosen.get(&group.tag);
                let used = kept
                    .filter(|id| group.members.contains(id))
                    .or(group.members.first())?;
                Some((group.tag.clone(), used.clone()))
            })
            .collect()
    }

    /// The configuration shoes gets. `links` has the kernel name of every
    /// tunnel that has one.
    pub fn engine_config(
        &self,
        links: &BTreeMap<TunnelId, String>,
        device: &str,
        run_dir: &Path,
        data_dir: &Path,
        secret: &Secret,
    ) -> Result<EngineConfig, Invalid> {
        let mut sets = BTreeMap::new();
        for (index, set) in self.rule_sets.iter().enumerate() {
            let field = || format!("ruleSets[{index}]");
            let tag_ok = (1..=32).contains(&set.tag.len())
                && set
                    .tag
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
            if !tag_ok {
                return Err(Invalid::at(
                    field(),
                    "a tag is 1-32 of A-Z, a-z, 0-9, - and _",
                ));
            }
            check_title(set.title.as_deref(), &field())?;
            if !valid_url(&set.url) {
                return Err(Invalid::at(field(), "the URL is not an HTTP(S) URL"));
            }
            // shoes keeps one copy for a URL and a format, and refuses two
            // ways to fetch it (`conflicting remote sources`). Said here: a
            // list no rule uses yet, or without a ready shoes, is not checked
            // there.
            let clash = self.rule_sets[..index].iter().find(|other| {
                other.url == set.url
                    && other.format == set.format
                    && (other.update_interval != set.update_interval || other.via != set.via)
            });
            if let Some(other) = clash {
                return Err(Invalid::at(
                    field(),
                    format!(
                        "the lists {:?} and {:?} have one URL and format and differ in \
                         `updateInterval` or `via`",
                        other.tag, set.tag
                    ),
                ));
            }
            let often = set.update_interval.as_deref().and_then(seconds);
            if self.rule_cache_dir.is_some() && often.is_some_and(|s| s < MIN_CACHED_INTERVAL) {
                return Err(Invalid::at(
                    format!("ruleSets[{index}].updateInterval"),
                    "at least 6h while lists are kept on disk (ruleCacheDir)",
                ));
            }
            let engine = RuleSet::Remote {
                name: list_name(&self.rule_sets, set).to_owned(),
                url: set.url.clone(),
                format: match set.format {
                    ListFormat::Srs => RuleSetFormat::Binary,
                    ListFormat::Json => RuleSetFormat::Source,
                },
                update_interval: set.update_interval.clone(),
                via: match &set.via {
                    Some(id) => Target::Tunnel(id.to_string()),
                    None => Target::Direct,
                },
            };
            if sets.insert(set.tag.as_str(), engine).is_some() {
                return Err(Invalid::at(
                    field(),
                    format!("tag {:?} is used twice", set.tag),
                ));
            }
        }
        for (index, group) in self.groups.iter().enumerate() {
            check_title(group.title.as_deref(), &format!("groups[{index}]"))?;
        }
        let mut rewrites = Vec::new();
        for (index, rewrite) in self.rewrites.iter().enumerate() {
            let address = |text: &String| {
                text.parse::<IpAddr>().map_err(|_| {
                    Invalid::at(
                        format!("rewrites[{index}].addresses"),
                        format!("{text:?} is not an IP address"),
                    )
                })
            };
            rewrites.push(Rewrite {
                pattern: rewrite.pattern.clone(),
                addresses: rewrite.addresses.iter().map(address).collect::<Result<_, _>>()?,
            });
        }
        let target = |target: &TargetModel| match target {
            TargetModel::Direct => Target::Direct,
            TargetModel::Block => Target::Block,
            TargetModel::Tunnel(id) => Target::Tunnel(id.to_string()),
            TargetModel::Group(tag) => Target::Group(tag.clone()),
        };
        let mut rules = Vec::new();
        for (index, rule) in self.rules.iter().enumerate() {
            let rule_sets = rule
                .rule_sets
                .iter()
                .map(|tag| {
                    sets.get(tag.as_str()).cloned().ok_or_else(|| {
                        Invalid::at(
                            format!("rules[{index}].ruleSets"),
                            format!("there is no rule set {tag:?}"),
                        )
                    })
                })
                .collect::<Result<_, _>>()?;
            rules.push(Rule {
                sources: rule.sources.clone(),
                domains: rule.domains.clone(),
                domain_suffixes: rule.domain_suffixes.clone(),
                ip_cidrs: rule.ip_cidrs.clone(),
                rule_sets,
                quic: rule.quic,
                target: target(&rule.target),
            });
        }
        let rule_cache_dir = self.cache_dir(data_dir)?;
        let config = EngineConfig {
            tun: Tun {
                device: device.to_owned(),
                mtu: TUN_MTU,
            },
            controller: Controller {
                socket: run_dir.join("clash.sock"),
                secret: secret.clone(),
                selection_file: crate::process::ConfigFile::in_dir(run_dir).selections(),
            },
            dns: Dns {
                servers: self.dns_servers.clone(),
                rewrites,
                fake_ip: self.fake_ip.enabled.then(|| FakeIp {
                    ipv4_range: self.fake_ip.ipv4_range.clone(),
                    ipv6_range: self.fake_ip.ipv6_range.clone(),
                    state_file: crate::process::ConfigFile::in_dir(run_dir).fake_dns_state(),
                }),
                suppress_https: self.suppress_https,
            },
            tunnels: self
                .tunnels()
                .into_iter()
                .map(|id| Tunnel {
                    interface: links.get(&id).map_or(NO_LINK, String::as_str).to_owned(),
                    tag: id.to_string(),
                })
                .collect(),
            groups: self
                .groups
                .iter()
                .map(|group| Group {
                    tag: group.tag.clone(),
                    kind: match group.kind {
                        GroupKindModel::Selector => GroupKind::Selector,
                        GroupKindModel::UrlTest => GroupKind::UrlTest,
                        GroupKindModel::Fallback => GroupKind::Fallback,
                    },
                    members: group.members.iter().map(TunnelId::to_string).collect(),
                })
                .collect(),
            rules,
            fallback: target(&self.fallback),
            rule_cache_dir,
        };
        render_placed(&config).map_err(|refused| Invalid {
            field: refused.field,
            message: refused.error.to_string(),
        })?;
        Ok(config)
    }

    /// The destinations the router has to send into the TUN (B51, B60, B62),
    /// with what became of each list that was to give some, and the addresses
    /// of rules that get no route (B65). The model has passed
    /// [`Self::engine_config`].
    pub fn routes(&self, lists: &Lists) -> (BTreeSet<String>, Vec<ListState>, Vec<Unrouted>) {
        // The pools and the written addresses: no list takes a route from them.
        let mut routes = BTreeSet::new();
        if self.fake_ip.enabled {
            routes.insert(self.fake_ip.ipv4_range.clone());
            routes.extend(self.fake_ip.ipv6_range.clone());
        }
        // What shoes dials direct must not come back to it, and why.
        let mut direct: Vec<(Net, Why)> = PRIVATE_RANGES
            .iter()
            .filter_map(|r| Some((Net::parse(r)?, Why::Private)))
            .collect();
        for server in &self.dns_servers {
            let host = server.split_once("://").map_or("", |(_, rest)| rest);
            let host = host.split('/').next().unwrap_or_default();
            let address = host
                .parse::<std::net::SocketAddr>()
                .map(|a| a.ip())
                .or_else(|_| host.trim_matches(['[', ']']).parse::<IpAddr>());
            direct.extend(address.map(|a| (Net::host(a), Why::Server(a))));
        }
        // The lists of rules that send somewhere, and what of each is routed.
        let mut used: BTreeMap<&str, BTreeSet<Net>> = BTreeMap::new();
        // Those that can get routes, in the order of their rules.
        let mut order: Vec<&str> = Vec::new();
        // The direct rule after which nothing is safe.
        let mut closed: Option<usize> = None;
        let mut unrouted: Vec<Unrouted> = Vec::new();
        for (index, rule) in self.rules.iter().enumerate() {
            let sets = rule.rule_sets.iter().filter_map(|tag| {
                let set = self.rule_sets.iter().find(|s| &s.tag == tag)?;
                Some((tag.as_str(), list_name(&self.rule_sets, set)))
            });
            if rule.target == TargetModel::Direct {
                let by_address = rule.ip_cidrs.iter().filter_map(|c| Net::parse(c));
                direct.extend(by_address.map(|net| (net, Why::Direct(index))));
                // A list may hold addresses, and a rule without a destination
                // takes any: nothing after it is safe to route.
                let any = rule.domains.is_empty()
                    && rule.domain_suffixes.is_empty()
                    && rule.ip_cidrs.is_empty();
                if (any || !rule.rule_sets.is_empty()) && closed.is_none() {
                    closed = Some(index);
                }
                continue;
            }
            // Why no range of this rule can have a route.
            let barred = if !rule.sources.is_empty() {
                Some(Reason::new(
                    UnroutedCode::Source,
                    "the rule has a source condition, which a route cannot carry",
                ))
            } else if rule.quic {
                Some(Reason::new(
                    UnroutedCode::Quic,
                    "the rule has a QUIC condition, which a route cannot carry",
                ))
            } else {
                closed.map(|by| {
                    let text = format!(
                        "the rule comes after direct rule {by}, which may take any address: \
                         it has a rule list or no destination"
                    );
                    Reason::new(UnroutedCode::AfterDirect, text).by(by)
                })
            };
            let excluded = |net: &Net| {
                if net.prefix == 0 {
                    return Some(Reason::new(
                        UnroutedCode::DefaultRoute,
                        "a default route is never made",
                    ));
                }
                let (held, why) = direct.iter().find(|(d, _)| d.overlaps(net))?;
                Some(match why {
                    Why::Private => Reason::new(
                        UnroutedCode::Private,
                        format!("it overlaps the private range {held} (B32)"),
                    ),
                    Why::Server(address) => Reason::new(
                        UnroutedCode::DnsServer,
                        format!("it holds the DNS server {address}, which shoes dials direct"),
                    ),
                    Why::Direct(by) => Reason::new(
                        UnroutedCode::DirectOverlap,
                        format!("it overlaps {held} of direct rule {by}"),
                    )
                    .by(*by),
                })
            };
            let refusal = |net: &Net| barred.clone().or_else(|| excluded(net));
            for net in rule.ip_cidrs.iter().filter_map(|c| Net::parse(c)) {
                match refusal(&net) {
                    None => {
                        routes.insert(net.to_string());
                    }
                    Some(reason) => Unrouted::add(&mut unrouted, index, None, net, reason),
                }
            }
            for (tag, name) in sets {
                let of_list = used.entry(tag).or_default();
                let Some(list) = lists.get(name) else {
                    continue;
                };
                for net in &list.ranges {
                    match refusal(net) {
                        None => {
                            of_list.insert(*net);
                        }
                        Some(reason) => {
                            Unrouted::add(&mut unrouted, index, Some(tag), *net, reason)
                        }
                    }
                }
                if barred.is_none() && !order.contains(&tag) {
                    order.push(tag);
                }
            }
        }
        let written: Vec<Net> = routes.iter().filter_map(|r| Net::parse(r)).collect();
        // What the routes do not cover yet.
        let new = |net: &&Net| {
            !written
                .iter()
                .any(|w| w.prefix <= net.prefix && w.overlaps(net))
        };
        let unordered: Vec<&str> = used
            .keys()
            .copied()
            .filter(|t| !order.contains(t))
            .collect();
        order.extend(unordered);
        let mut of_lists: Vec<Net> = Vec::new();
        let mut report = Vec::new();
        for tag in order {
            let of_list = &used[tag];
            let own = merged(of_list.iter().filter(new).copied().collect());
            // A list is routed whole or not at all.
            let with = merged(of_lists.iter().chain(&own).copied().collect());
            let over_limit = with.len() > LIST_ROUTE_LIMIT;
            if !over_limit {
                of_lists = with;
            }
            let list = self
                .rule_sets
                .iter()
                .find(|s| s.tag == tag)
                .and_then(|set| lists.get(list_name(&self.rule_sets, set)));
            if let Some(list) = list {
                let all: BTreeSet<&Net> = list.ranges.iter().collect();
                report.push(ListState {
                    tag: tag.to_owned(),
                    ranges: all.len(),
                    unrouted: all.len() - of_list.len(),
                    omitted: list.omitted,
                    routes: own.len(),
                    over_limit,
                });
            }
        }
        report.sort_by(|a, b| a.tag.cmp(&b.tag));
        routes.extend(of_lists.iter().map(Net::to_string));
        // What another rule routes all the same is not missing.
        let there: Vec<Net> = routes.iter().filter_map(|r| Net::parse(r)).collect();
        let covered = |net: &Net| {
            there
                .iter()
                .any(|w| w.prefix <= net.prefix && w.overlaps(net))
        };
        for entry in &mut unrouted {
            entry.nets.retain(|net| !covered(net));
            entry.count = entry.nets.len();
            // A list can hold thousands: a few of them say which.
            let shown = if entry.rule_set.is_some() {
                UNROUTED_SHOWN
            } else {
                entry.count
            };
            entry.ranges = entry.nets.iter().take(shown).map(Net::to_string).collect();
        }
        unrouted.retain(|entry| entry.count > 0);
        (routes, report, unrouted)
    }

    /// Whether some rule sends what a list holds somewhere.
    pub fn routes_by_lists(&self) -> bool {
        self.rules
            .iter()
            .any(|r| r.target != TargetModel::Direct && !r.rule_sets.is_empty())
    }
}

/// The fewest prefixes that cover exactly what `nets` cover. None is `/0`: the
/// whole of a family stays two halves, not a default route.
fn merged(mut nets: Vec<Net>) -> Vec<Net> {
    nets.sort_unstable();
    let width = |address: IpAddr| if address.is_ipv4() { 32 } else { 128 };
    let number = |address: IpAddr| match address {
        IpAddr::V4(a) => u128::from(u32::from(a)),
        IpAddr::V6(a) => u128::from(a),
    };
    // Spans of addresses, `(first, last)`, one family at a time.
    let mut spans: Vec<(u32, u128, u128)> = Vec::new();
    for net in nets {
        let bits = width(net.address);
        let first = number(net.address);
        let host = bits - u32::from(net.prefix);
        let last = first | u128::MAX.checked_shr(128 - host).unwrap_or(0);
        match spans.last_mut() {
            Some((b, _, end)) if *b == bits && first <= end.saturating_add(1) => {
                *end = last.max(*end);
            }
            _ => spans.push((bits, first, last)),
        }
    }
    let mut out = Vec::new();
    for (bits, mut first, last) in spans {
        loop {
            let aligned = first.trailing_zeros().min(bits - 1);
            let fits = (last - first).checked_add(1).map_or(128, u128::ilog2);
            let host = aligned.min(fits);
            let address = match bits {
                32 => IpAddr::V4((first as u32).into()),
                _ => IpAddr::V6(first.into()),
            };
            out.push(Net {
                address,
                prefix: (bits - host) as u8,
            });
            let end = first | u128::MAX.checked_shr(128 - host).unwrap_or(0);
            if end >= last {
                break;
            }
            first = end + 1;
        }
    }
    out
}

/// Ranges of one list the state names for one reason.
const UNROUTED_SHOWN: usize = 10;

/// Why an address goes direct whatever a later rule says.
enum Why {
    Private,
    Server(IpAddr),
    /// The number of the direct rule.
    Direct(usize),
}

/// Why a range has no route, for the page to say in its own words (B65).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UnroutedCode {
    DefaultRoute,
    Private,
    DnsServer,
    /// An earlier direct rule has addresses of the range.
    DirectOverlap,
    /// An earlier direct rule may take any address.
    AfterDirect,
    Source,
    Quic,
}

#[derive(Clone)]
struct Reason {
    code: UnroutedCode,
    by: Option<usize>,
    text: String,
}

impl Reason {
    fn new(code: UnroutedCode, text: impl Into<String>) -> Reason {
        Reason {
            code,
            by: None,
            text: text.into(),
        }
    }

    fn by(self, rule: usize) -> Reason {
        Reason {
            by: Some(rule),
            ..self
        }
    }
}

/// Addresses of one rule that get no route, for one reason (B65): the router
/// sends them by its own routes, past the tunnel or the block of the rule.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unrouted {
    /// Index of the rule in `rules` of the model.
    pub rule: usize,
    /// The tag of the list the ranges come from; `None` for those written in
    /// the rule.
    pub rule_set: Option<String>,
    /// The written ones all, of a list the first few.
    pub ranges: Vec<String>,
    /// How many there are.
    pub count: usize,
    pub code: UnroutedCode,
    /// Index of the direct rule that is the reason, for the two codes of one.
    pub by: Option<usize>,
    pub reason: String,
    #[serde(skip)]
    nets: Vec<Net>,
}

impl Unrouted {
    fn add(all: &mut Vec<Unrouted>, rule: usize, set: Option<&str>, net: Net, reason: Reason) {
        let same = all
            .iter_mut()
            .find(|e| e.rule == rule && e.rule_set.as_deref() == set && e.reason == reason.text);
        match same {
            Some(entry) => entry.nets.push(net),
            None => all.push(Unrouted {
                rule,
                rule_set: set.map(str::to_owned),
                ranges: Vec::new(),
                count: 0,
                code: reason.code,
                by: reason.by,
                reason: reason.text,
                nets: vec![net],
            }),
        }
    }
}

/// What shoes read out of one list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ListRanges {
    pub ranges: Vec<Net>,
    /// Entries that are not plain ranges and have no route.
    pub omitted: u64,
}

/// What became of the addresses of one list.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListState {
    pub tag: String,
    /// Ranges the list holds.
    pub ranges: usize,
    /// Those of them that get no route because of the exclusions of B51.
    pub unrouted: usize,
    pub omitted: u64,
    /// The routes the list needs: its ranges without those excluded or routed
    /// for a written address, merged.
    pub routes: usize,
    /// The list has none of them: they do not fit in [`LIST_ROUTE_LIMIT`]
    /// (B62).
    pub over_limit: bool,
}

/// A list without routes for the limit, and how many it needs (B62).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OverLimit {
    pub tag: String,
    pub routes: usize,
}

/// An address range with its host bits cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Net {
    pub address: IpAddr,
    pub prefix: u8,
}

impl Net {
    pub fn parse(value: &str) -> Option<Net> {
        let (address, prefix) = match value.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix.parse().ok()?)),
            None => (value, None),
        };
        let address: IpAddr = address.parse().ok()?;
        let host = Net::host(address);
        let prefix = prefix.unwrap_or(host.prefix);
        (prefix <= host.prefix).then(|| Net {
            address: masked(address, prefix),
            prefix,
        })
    }

    fn host(address: IpAddr) -> Net {
        let prefix = if address.is_ipv4() { 32 } else { 128 };
        Net { address, prefix }
    }

    fn overlaps(&self, other: &Net) -> bool {
        let prefix = self.prefix.min(other.prefix);
        self.address.is_ipv4() == other.address.is_ipv4()
            && masked(self.address, prefix) == masked(other.address, prefix)
    }
}

impl std::fmt::Display for Net {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.address, self.prefix)
    }
}

/// `address` with everything after `prefix` bits cleared.
pub fn masked(address: IpAddr, prefix: u8) -> IpAddr {
    match address {
        IpAddr::V4(a) => {
            let mask = u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0);
            IpAddr::V4((u32::from(a) & mask).into())
        }
        IpAddr::V6(a) => {
            let mask = u128::MAX.checked_shl(128 - u32::from(prefix)).unwrap_or(0);
            IpAddr::V6((u128::from(a) & mask).into())
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::config::{Apply, apply_kind, render};
    use serde_json::{Value, json};

    fn model(changes: Value) -> Model {
        let mut value = serde_json::to_value(Model::default()).expect("serializes");
        for (key, change) in changes.as_object().expect("an object") {
            value[key] = change.clone();
        }
        serde_json::from_value(value).expect("a model")
    }

    fn build(model: &Model, links: &[(&str, &str)]) -> Result<EngineConfig, Invalid> {
        let links = links
            .iter()
            .map(|(id, kernel)| (id.parse().expect("an id"), (*kernel).to_owned()))
            .collect();
        let (run, data) = (Path::new("/run/s"), Path::new("/opt/etc/s"));
        model.engine_config(&links, "opkgtun0", run, data, &Secret::new("k"))
    }

    fn rich() -> Model {
        model(json!({
            "rules": [
                {"domainSuffixes": ["example.com"], "ruleSets": ["ads"], "target": "block"},
                {"ipCidrs": ["203.0.113.0/24"], "target": {"tunnel": "t-aaaaaa"}},
                {"sources": ["192.168.1.5"], "target": {"group": "auto"}}
            ],
            "groups": [{"tag": "auto", "kind": "fallback", "members": ["t-bbbbbb", "t-aaaaaa"]}],
            "ruleSets": [{"tag": "ads", "url": "https://example.com/a.srs", "format": "srs",
                          "updateInterval": "1d", "via": "t-cccccc"}],
            "fallback": {"tunnel": "t-dddddd"}
        }))
    }

    // B41, B67: the defaults and the shape of the file.
    #[test]
    fn b41_the_default_file() {
        assert_eq!(
            serde_json::to_value(Data::default()).expect("serializes"),
            json!({"schema": 1, "owned": {"tun": null, "routes": [], "ntp": []}, "choices": {}, "model": {
                "rules": [], "groups": [], "ruleSets": [], "rewrites": [],
                "dnsServers": ["https://1.1.1.1/dns-query", "https://8.8.8.8/dns-query"],
                "fakeIp": {"enabled": true, "ipv4Range": "198.18.0.0/15", "ipv6Range": "fc00::/18"},
                "suppressHttps": false, "fallback": "direct", "ruleCacheDir": null}})
        );
    }

    // B41: a title is optional and leaves no key behind when there is none.
    #[test]
    fn b41_title_is_kept_and_optional() {
        let bare = serde_json::to_value(rich()).expect("serializes");
        for place in ["/groups/0", "/ruleSets/0"] {
            assert_eq!(bare.pointer(place).expect(place).get("title"), None);
            let mut titled = bare.clone();
            titled.pointer_mut(place).expect(place)["title"] = json!("Для телевизора");
            let model: Model = serde_json::from_value(titled.clone()).expect("reads");
            assert_eq!(serde_json::to_value(model).expect("serializes"), titled);
        }
    }

    // B10, B41: shoes is told nothing of a title.
    #[test]
    fn b10_a_title_alone_changes_nothing_for_shoes() {
        let mut titled = serde_json::to_value(rich()).expect("serializes");
        titled["groups"][0]["title"] = json!("Для телевизора");
        titled["ruleSets"][0]["title"] = json!("Реклама");
        let titled: Model = serde_json::from_value(titled).expect("reads");
        assert_ne!(titled, rich());
        let (with, without) = (build(&titled, &[]), build(&rich(), &[]));
        assert_eq!(
            apply_kind(&without.expect("builds"), &with.expect("builds")),
            Apply::Unchanged
        );
    }

    // B41: a field nobody knows is refused at every level.
    #[test]
    fn b41_unknown_fields_are_refused() {
        let file = serde_json::to_value(Data {
            model: rich(),
            ..Data::default()
        })
        .expect("serializes");
        serde_json::from_value::<Data>(file.clone()).expect("reads back");
        for place in [
            "",
            "/owned",
            "/model",
            "/model/fakeIp",
            "/model/rules/0",
            "/model/groups/0",
            "/model/ruleSets/0",
        ] {
            let mut changed = file.clone();
            changed.pointer_mut(place).expect(place)["colour"] = json!(1);
            serde_json::from_value::<Data>(changed).expect_err(place);
        }
    }

    // B16, B41: "suppress HTTPS" is off unless the model says otherwise, and
    // switching it needs a reload only.
    #[test]
    fn b16_b41_suppress_https() {
        let mut file = serde_json::to_value(Data::default()).expect("serializes");
        file["model"]
            .as_object_mut()
            .expect("an object")
            .remove("suppressHttps");
        let model = serde_json::from_value::<Data>(file).expect("reads").model;
        assert!(!model.suppress_https);
        let off = build(&model, &[]).expect("builds");
        let yaml = render(&off).expect("renders");
        assert!(!yaml.contains("dns_https_records"), "{yaml}");
        let mut model = model;
        model.rule_cache_dir = None;
        let off = build(&model, &[]).expect("builds");
        model.suppress_https = true;
        let on = build(&model, &[]).expect("builds");
        let yaml = render(&on).expect("renders");
        assert!(
            yaml.starts_with("- global_settings:\n    dns_https_records: suppress\n\n"),
            "{yaml}"
        );
        assert_eq!(apply_kind(&off, &on), Apply::Reload);
        model.rule_cache_dir = Some("/opt/var/rules".to_owned());
        let yaml = render(&build(&model, &[]).expect("builds")).expect("renders");
        assert!(
            yaml.starts_with(
                "- global_settings:\n    rule_cache_dir: \"/opt/var/rules\"\n    dns_https_records: suppress\n\n"
            ),
            "{yaml}"
        );
        assert_eq!(yaml.matches("global_settings").count(), 1, "{yaml}");
    }

    // B56: lists are kept on disk only where the model says so.
    #[test]
    fn b56_the_rule_cache_is_off_by_default() {
        let mut file = serde_json::to_value(Data::default()).expect("serializes");
        let without = file["model"].as_object_mut().expect("an object");
        without.remove("ruleCacheDir");
        let model = serde_json::from_value::<Data>(file).expect("reads").model;
        let dir = |m: &Model| build(m, &[]).map(|c| c.rule_cache_dir);
        assert_eq!(dir(&model), Ok(None));
        for (set, got) in [
            (None, None),
            (Some("shoes-rules"), Some("/opt/etc/s/shoes-rules")),
            (Some("/opt/var/rules"), Some("/opt/var/rules")),
            (Some("lists"), Some("/opt/etc/s/lists")),
        ] {
            let mut model = model.clone();
            model.rule_cache_dir = set.map(str::to_owned);
            assert_eq!(dir(&model), Ok(got.map(PathBuf::from)), "{set:?}");
        }
        for bad in ["", "..", "../x", "./x"] {
            let mut model = model.clone();
            model.rule_cache_dir = Some(bad.to_owned());
            let error = dir(&model).expect_err(bad);
            assert_eq!(error.field.as_deref(), Some("ruleCacheDir"), "{bad}");
        }
    }

    // B56: with the cache a list is not refreshed more often than the bound;
    // without it any interval goes.
    #[test]
    fn b56_a_cached_list_has_a_shortest_interval() {
        let mut model = rich();
        model.groups.clear();
        model.rules.clear();
        model.fallback = TargetModel::Direct;
        model.rule_sets[0].via = None;
        let mut at = |cache: Option<&str>, interval: &str| {
            model.rule_cache_dir = cache.map(str::to_owned);
            model.rule_sets[0].update_interval = Some(interval.to_owned());
            build(&model, &[]).map(drop).map_err(|e| e.field)
        };
        assert_eq!(at(None, "1s"), Ok(()));
        let refused = Err(Some("ruleSets[0].updateInterval".to_owned()));
        for short in ["1s", "359m", "5h"] {
            assert_eq!(at(Some("lists"), short), refused, "{short}");
        }
        for long in ["6h", "360m", "21600s", "1d"] {
            assert_eq!(at(Some("lists"), long), Ok(()), "{long}");
        }
    }

    // B47: a tunnel with a link is bound to it, one without to a device that
    // does not exist; no rule changes its target.
    #[test]
    fn b47_a_tunnel_without_a_link_never_means_direct() {
        let all = [
            ("t-aaaaaa", "opkgtun1"),
            ("t-bbbbbb", "nwg0"),
            ("t-cccccc", "nwg1"),
            ("t-dddddd", "nwg2"),
        ];
        let linked = build(&rich(), &all).expect("builds");
        let bare = build(&rich(), &all[1..2]).expect("builds");
        let bound = |config: &EngineConfig| -> Vec<(String, String)> {
            config
                .tunnels
                .iter()
                .map(|t| (t.tag.clone(), t.interface.clone()))
                .collect()
        };
        let want = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
                .collect()
        };
        assert_eq!(bound(&linked), want(&all));
        assert_eq!(
            bound(&bare),
            want(&[
                ("t-aaaaaa", NO_LINK),
                ("t-bbbbbb", "nwg0"),
                ("t-cccccc", NO_LINK),
                ("t-dddddd", NO_LINK)
            ])
        );
        assert_eq!(bare.rules, linked.rules);
        assert_eq!(bare.groups, linked.groups);
        assert_eq!(bare.fallback, Target::Tunnel("t-dddddd".to_owned()));
        let yaml = render(&bare).expect("renders");
        assert!(
            yaml.contains(
                "bind_interface: \"awgm.nolink\", protocol: {type: direct}}, bootstrap_url"
            ),
            "{yaml}"
        );
    }

    // B42: references inside the model.
    #[test]
    fn b42_broken_references_are_named() {
        let cases = [
            (
                json!({"rules": [{"ruleSets": ["x"], "target": "block"}]}),
                Some("rules[0].ruleSets"),
            ),
            (
                json!({"ruleSets": [{"tag": "a b", "url": "https://e/a", "format": "srs"}]}),
                Some("ruleSets[0]"),
            ),
            (
                json!({"ruleSets": [{"tag": "a", "url": "file:///a", "format": "srs"}]}),
                Some("ruleSets[0]"),
            ),
            (
                json!({"ruleSets": [{"tag": "a", "url": "https://e/a", "format": "srs"},
                                  {"tag": "a", "url": "https://e/b", "format": "srs"}]}),
                Some("ruleSets[1]"),
            ),
            (
                json!({"rules": [{"domains": ["a.example"], "target": {"group": "none"}}]}),
                Some("rules[0].target"),
            ),
            (json!({"rules": [{"target": "block"}]}), Some("rules[0]")),
            (json!({"dnsServers": []}), Some("dnsServers")),
        ];
        for (changes, field) in cases {
            let error = build(&model(changes.clone()), &[]).expect_err(&changes.to_string());
            assert_eq!(error.field.as_deref(), field, "{changes}: {error}");
        }
    }

    // B48: every list has its tag for a name; lists with one URL share the
    // first of their tags, because shoes takes one name for one source.
    #[test]
    fn b48_the_name_of_a_list_is_a_tag_and_one_per_url() {
        let list =
            |tag: &str, url: &str, format: &str| json!({"tag": tag, "url": url, "format": format});
        let changes = json!({
            "ruleSets": [list("zeta", "https://e/a", "srs"), list("own", "https://e/b", "srs"),
                         list("beta", "https://e/a", "srs"), list("Raw", "https://e/c", "json"),
                         list("bin", "https://e/c", "srs")],
            "rules": [{"ruleSets": ["zeta", "own", "beta", "Raw", "bin"], "target": "block"}]
        });
        let yaml = render(&build(&model(changes), &[]).expect("builds")).expect("renders");
        // The rules of the inbound, after the group of names for Fake DNS.
        let (_, rules) = yaml.split_once("- device_name:").expect("the inbound");
        let named: Vec<&str> = rules
            .split("{name: \"")
            .skip(1)
            .map(|rest| rest.split_once('"').expect("closed").0)
            .collect();
        assert_eq!(named, ["beta", "own", "beta", "Raw", "Raw"], "{yaml}");
    }

    // B48: two tags for one URL and format are one list to shoes, which takes
    // one way to fetch it. Another format is another list.
    #[test]
    fn b48_two_tags_of_one_url_are_fetched_one_way() {
        let tunnel = json!("t-aaaaaa");
        let second = |format: &str, interval: Value, via: Value| {
            let changes = json!({"ruleSets": [
                {"tag": "a", "url": "https://e/a", "format": "srs"},
                {"tag": "b", "url": "https://e/a", "format": format,
                 "updateInterval": interval, "via": via}
            ]});
            build(&model(changes), &[]).map(drop).map_err(|e| e.field)
        };
        assert_eq!(second("srs", Value::Null, Value::Null), Ok(()));
        assert_eq!(second("json", json!("1d"), tunnel.clone()), Ok(()));
        let refused = Err(Some("ruleSets[1]".to_owned()));
        assert_eq!(second("srs", json!("1d"), Value::Null), refused);
        assert_eq!(second("srs", Value::Null, tunnel), refused);
    }

    fn list(ranges: &[&str], omitted: u64) -> ListRanges {
        ListRanges {
            ranges: ranges.iter().map(|r| Net::parse(r).expect(r)).collect(),
            omitted,
        }
    }

    // B60: the ranges of a list get routes under the exclusions of B51, and the
    // state counts those that do not.
    #[test]
    fn b60_lists_are_routed_like_written_addresses() {
        let tunnel = json!({"tunnel": "t-aaaaaa"});
        let set =
            |tag: &str| json!({"tag": tag, "url": format!("https://e/{tag}"), "format": "srs"});
        let changes = json!({
            "fakeIp": {"enabled": false, "ipv4Range": "198.18.0.0/15", "ipv6Range": null},
            "dnsServers": ["udp://9.9.9.9:53"],
            "ruleSets": [set("a"), set("b"), set("c"), set("d"), set("plain")],
            "rules": [
                {"ipCidrs": ["7.0.0.0/8"], "target": "direct"},
                {"ruleSets": ["a"], "target": tunnel},
                {"sources": ["192.168.1.2"], "ruleSets": ["b"], "target": tunnel},
                {"quic": true, "ruleSets": ["b"], "target": "block"},
                {"ruleSets": ["c"], "target": "block"},
                // `a` again, and after it nothing is safe.
                {"ruleSets": ["a", "plain"], "target": "direct"},
                {"ruleSets": ["d"], "ipCidrs": ["8.8.8.0/24"], "target": tunnel}
            ]
        });
        let lists = Lists::from([
            (
                "a".to_owned(),
                list(
                    &[
                        "10.1.0.0/16",
                        "0.0.0.0/0",
                        "9.9.9.0/24",
                        "7.1.0.0/16",
                        "5.0.0.0/24",
                        "2001:db9::/32",
                    ],
                    2,
                ),
            ),
            ("b".to_owned(), list(&["6.0.0.0/24"], 0)),
            ("c".to_owned(), list(&["5.0.1.0/24", "5.0.0.7/32"], 0)),
            ("d".to_owned(), list(&["4.0.0.0/24"], 0)),
            ("plain".to_owned(), list(&["3.0.0.0/24"], 0)),
        ]);
        let (routes, states, _) = model(changes).routes(&lists);
        assert_eq!(
            routes.into_iter().collect::<Vec<_>>(),
            ["2001:db9::/32", "5.0.0.0/23"]
        );
        let state = |tag: &str, ranges, unrouted, omitted, routes| ListState {
            tag: tag.to_owned(),
            ranges,
            unrouted,
            omitted,
            routes,
            over_limit: false,
        };
        assert_eq!(
            states,
            [
                state("a", 6, 4, 2, 2),
                state("b", 1, 1, 0, 0),
                state("c", 2, 0, 0, 2),
                state("d", 1, 1, 0, 0),
            ]
        );
    }

    /// What a model leaves without routes for each reason but a DNS server.
    fn unrouted_for_every_reason() -> Vec<Unrouted> {
        let tunnel = json!({"tunnel": "t-aaaaaa"});
        let changes = json!({
            // The default 8.8.8.8 would take 8.0.0.0/8 out of the routes.
            "dnsServers": ["https://1.1.1.1/dns-query"],
            "fakeIp": {"enabled": false, "ipv4Range": "198.18.0.0/15", "ipv6Range": null},
            "ruleSets": [{"tag": "a", "url": "https://e/a", "format": "srs"}],
            "rules": [
                {"ipCidrs": ["7.0.0.0/8"], "target": "direct"},
                {"ipCidrs": ["10.1.0.0/16", "0.0.0.0/0", "7.1.0.0/16", "8.0.0.0/8"],
                 "target": tunnel},
                {"sources": ["192.168.1.2"], "ipCidrs": ["5.0.0.0/8", "8.1.0.0/16"],
                 "target": tunnel},
                {"quic": true, "ipCidrs": ["6.0.0.0/8"], "target": "block"},
                {"ruleSets": ["a"], "target": tunnel},
                {"domains": [], "target": "direct"},
                {"ipCidrs": ["9.0.0.0/8"], "target": "block"}
            ]
        });
        let many: Vec<String> = (0..12).map(|i| format!("192.168.{i}.0/24")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let lists = Lists::from([("a".to_owned(), list(&many, 0))]);
        model(changes).routes(&lists).2
    }

    // B65: each reason has a code of its own, `dnsServer` in the test below;
    // the two about a direct rule name it.
    #[test]
    fn b65_every_unrouted_entry_has_a_code() {
        let said: Vec<Value> = unrouted_for_every_reason()
            .iter()
            .map(|e| {
                let e = serde_json::to_value(e).expect("serializes");
                json!([e["rule"], e["code"], e["by"]])
            })
            .collect();
        assert_eq!(
            said,
            [
                json!([1, "private", null]),
                json!([1, "defaultRoute", null]),
                json!([1, "directOverlap", 0]),
                json!([2, "source", null]),
                json!([3, "quic", null]),
                json!([4, "private", null]),
                json!([6, "afterDirect", 5]),
            ]
        );
    }

    // B65: every range of a rule that gets no route is named with its rule and
    // why. The first case is the one of the review.
    #[test]
    fn b65_ranges_without_a_route_are_named() {
        let tunnel = json!({"tunnel": "t-aaaaaa"});
        let off = json!({"enabled": false, "ipv4Range": "198.18.0.0/15", "ipv6Range": null});
        let one = model(json!({
            "fakeIp": off,
            "rules": [{"ipCidrs": ["1.0.0.0/8"], "target": tunnel}]
        }));
        let (routes, _, unrouted) = one.routes(&Lists::new());
        assert!(routes.is_empty());
        assert_eq!(
            serde_json::to_value(&unrouted).expect("serializes"),
            json!([{"rule": 0, "ruleSet": null, "ranges": ["1.0.0.0/8"], "count": 1,
                    "code": "dnsServer", "by": null,
                    "reason": "it holds the DNS server 1.1.1.1, which shoes dials direct"}])
        );

        let unrouted = unrouted_for_every_reason();
        let said: Vec<(usize, &str, usize, &str)> = unrouted
            .iter()
            .map(|e| (e.rule, e.ranges[0].as_str(), e.count, e.reason.as_str()))
            .collect();
        let source = "the rule has a source condition, which a route cannot carry";
        assert_eq!(
            said,
            [
                (
                    1,
                    "10.1.0.0/16",
                    1,
                    "it overlaps the private range 10.0.0.0/8 (B32)"
                ),
                (1, "0.0.0.0/0", 1, "a default route is never made"),
                (1, "7.1.0.0/16", 1, "it overlaps 7.0.0.0/8 of direct rule 0"),
                // 8.1.0.0/16 is routed by rule 1 all the same.
                (2, "5.0.0.0/8", 1, source),
                (
                    3,
                    "6.0.0.0/8",
                    1,
                    "the rule has a QUIC condition, which a route cannot carry"
                ),
                (
                    4,
                    "192.168.0.0/24",
                    12,
                    "it overlaps the private range 192.168.0.0/16 (B32)"
                ),
                (
                    6,
                    "9.0.0.0/8",
                    1,
                    "the rule comes after direct rule 5, which may take any address: \
                     it has a rule list or no destination"
                ),
            ]
        );
        assert_eq!(unrouted[5].ranges.len(), UNROUTED_SHOWN);
    }

    /// `count` single addresses from `first`, no two of which merge.
    fn scattered(first: u32, count: usize) -> ListRanges {
        let at = |i| Net::host(IpAddr::V4((first + 2 * i as u32).into()));
        ListRanges {
            ranges: (0..count).map(at).collect(),
            omitted: 0,
        }
    }

    // B62: lists are routed whole, in the order of the rules, as long as their
    // routes fit; a later smaller one may still fit. Pools and written
    // addresses do not count and keep their routes.
    #[test]
    fn b62_lists_beyond_the_limit_get_no_routes() {
        let set =
            |tag: &str| json!({"tag": tag, "url": format!("https://e/{tag}"), "format": "srs"});
        let tunnel = json!({"tunnel": "t-aaaaaa"});
        let changes = json!({
            "dnsServers": ["https://1.1.1.1/dns-query"],
            "ruleSets": [set("z-first"), set("big"), set("small"), set("merging")],
            "rules": [
                {"ruleSets": ["z-first"], "target": tunnel},
                {"ruleSets": ["big", "small", "merging"], "ipCidrs": ["8.0.0.0/8"], "target": tunnel}
            ]
        });
        let room = 10;
        let mut merging = scattered(0x0900_0000, 1);
        // Halves of one /24 and a written range: one route, and none.
        merging.ranges = ["9.0.0.0/25", "9.0.0.128/25", "8.1.0.0/16"]
            .iter()
            .map(|r| Net::parse(r).expect(r))
            .collect();
        let lists = Lists::from([
            (
                "z-first".to_owned(),
                scattered(0x0100_0000, LIST_ROUTE_LIMIT - room),
            ),
            ("big".to_owned(), scattered(0x0200_0000, room + 1)),
            ("small".to_owned(), scattered(0x0300_0000, room - 1)),
            ("merging".to_owned(), merging),
        ]);
        let (routes, states, _) = model(changes).routes(&lists);
        // The two pools and the written range, then the lists.
        assert_eq!(routes.len(), 3 + LIST_ROUTE_LIMIT);
        for route in [
            "198.18.0.0/15",
            "fc00::/18",
            "8.0.0.0/8",
            "9.0.0.0/24",
            "3.0.0.0/32",
        ] {
            assert!(routes.contains(route), "{route}");
        }
        assert!(!routes.contains("2.0.0.0/32"));
        let of = |tag: &str| states.iter().find(|s| s.tag == tag).expect(tag);
        for tag in ["z-first", "small", "merging"] {
            assert!(!of(tag).over_limit, "{tag}");
        }
        assert_eq!(of("merging").routes, 1);
        let big = of("big");
        assert_eq!((big.ranges, big.routes), (room + 1, room + 1));
        assert!(big.over_limit);
    }

    // B60: ranges are merged where the addresses stay the same, never into a
    // default route.
    #[test]
    fn b60_merged_ranges_cover_the_same_addresses() {
        let merge = |ranges: &[&str]| -> Vec<String> {
            merged(list(ranges, 0).ranges)
                .iter()
                .map(Net::to_string)
                .collect()
        };
        assert_eq!(
            merge(&[
                "1.0.1.0/24",
                "1.0.0.0/24",
                "1.0.0.128/25",
                "1.0.2.0/24",
                "1.0.0.0/24"
            ]),
            ["1.0.0.0/23", "1.0.2.0/24"]
        );
        // Neighbours that are not halves of one prefix stay apart.
        assert_eq!(
            merge(&["1.0.1.0/24", "1.0.2.0/24"]),
            ["1.0.1.0/24", "1.0.2.0/24"]
        );
        assert_eq!(
            merge(&["128.0.0.0/1", "0.0.0.0/1", "8000::/1", "::/1"]),
            ["0.0.0.0/1", "128.0.0.0/1", "::/1", "8000::/1"]
        );
        assert_eq!(
            merge(&["255.255.255.255", "255.255.255.254"]),
            ["255.255.255.254/31"]
        );
    }

    // B51: what is routed into the TUN, and what never is.
    #[test]
    fn b51_routes_are_the_pools_and_the_safe_addresses() {
        let tunnel = json!({"tunnel": "t-aaaaaa"});
        let changes = json!({
            "dnsServers": ["udp://9.9.9.9:53", "udp://[2001:db8::53]"],
            "rules": [
                {"ipCidrs": ["100.64.1.0/24"], "target": "direct"},
                {"ipCidrs": ["203.0.113.7/24", "2001:db9::/32", "198.51.100.1"], "target": tunnel},
                {"ipCidrs": ["192.0.2.0/24"], "target": "block"},
                // Private, everything, a resolver and a direct range.
                {"ipCidrs": ["10.1.0.0/16", "0.0.0.0/0", "9.9.9.0/24", "2001:db8::/32", "100.64.0.0/16"], "target": tunnel},
                {"sources": ["192.168.1.2"], "ipCidrs": ["5.0.0.0/8"], "target": tunnel},
                {"quic": true, "ipCidrs": ["6.0.0.0/8"], "target": tunnel},
                {"ipCidrs": ["7.0.0.0/8"], "target": "direct"},
                {"ipCidrs": ["8.0.0.0/8"], "target": tunnel}
            ]
        });
        let routes = |changes: &Value| {
            model(changes.clone())
                .routes(&Lists::new())
                .0
                .into_iter()
                .collect::<Vec<_>>()
        };
        assert_eq!(
            routes(&changes),
            [
                "192.0.2.0/24",
                "198.18.0.0/15",
                "198.51.100.1/32",
                "2001:db9::/32",
                "203.0.113.0/24",
                "8.0.0.0/8",
                "fc00::/18"
            ]
        );
        let off =
            json!({"fakeIp": {"enabled": false, "ipv4Range": "198.18.0.0/15", "ipv6Range": null}});
        assert_eq!(routes(&off), Vec::<String>::new());
        // A list that goes direct may hold any address.
        for earlier in [
            json!({"ruleSets": ["l"], "target": "direct"}),
            json!({"sources": ["192.168.1.2"], "target": "direct"}),
        ] {
            let changes = json!({"rules": [earlier, {"ipCidrs": ["8.0.0.0/8"], "target": tunnel}]});
            assert_eq!(routes(&changes), ["198.18.0.0/15", "fc00::/18"]);
        }
    }
}
