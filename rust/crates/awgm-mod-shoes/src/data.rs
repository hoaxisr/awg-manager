//! The data file (`MODULES.md` §5) and the routing model in it, with what the
//! model gives: the engine configuration and the routes into the TUN.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};

use awgm_proto::tunnel::TunnelId;
use serde::{Deserialize, Serialize};

use crate::config::{
    Controller, Dns, EngineConfig, FakeIp, Group, GroupKind, PRIVATE_RANGES, Rewrite, Rule,
    RuleSet, RuleSetFormat, Secret, Target, Tun, Tunnel, render, valid_url,
};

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

fn default_rule_cache_dir() -> Option<String> {
    Some(RULE_CACHE_DIR.to_owned())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Data {
    /// Checked by `awgm_store::load`.
    schema: u32,
    pub model: Model,
    pub owned: Owned,
}

impl Default for Data {
    fn default() -> Data {
        Data {
            schema: SCHEMA,
            model: Model::default(),
            owned: Owned::default(),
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
    /// to the directory of the data file, or `null` for none.
    #[serde(default = "default_rule_cache_dir")]
    pub rule_cache_dir: Option<String>,
}

impl Default for Model {
    fn default() -> Model {
        Model {
            rules: Vec::new(),
            groups: Vec::new(),
            rule_sets: Vec::new(),
            rewrites: Vec::new(),
            dns_servers: vec!["udp://1.1.1.1".to_owned()],
            fake_ip: Pools {
                enabled: true,
                ipv4_range: "198.18.0.0/15".to_owned(),
                ipv6_range: Some("fc00::/18".to_owned()),
            },
            suppress_https: false,
            fallback: TargetModel::Direct,
            rule_cache_dir: default_rule_cache_dir(),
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
    pub addresses: Vec<IpAddr>,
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

    /// Every tunnel the model names.
    pub fn tunnels(&self) -> BTreeSet<TunnelId> {
        let targets = self
            .rules
            .iter()
            .map(|rule| &rule.target)
            .chain([&self.fallback])
            .filter_map(|target| match target {
                TargetModel::Tunnel(id) => Some(id),
                _ => None,
            });
        targets
            .chain(self.groups.iter().flat_map(|group| &group.members))
            .chain(self.rule_sets.iter().filter_map(|set| set.via.as_ref()))
            .cloned()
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
            if !valid_url(&set.url) {
                return Err(Invalid::at(field(), "the URL is not an HTTP(S) URL"));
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
                rewrites: self
                    .rewrites
                    .iter()
                    .map(|rewrite| Rewrite {
                        pattern: rewrite.pattern.clone(),
                        addresses: rewrite.addresses.clone(),
                    })
                    .collect(),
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
        render(&config).map_err(|error| Invalid {
            field: None,
            message: error.to_string(),
        })?;
        Ok(config)
    }

    /// The destinations the router has to send into the TUN (B51). The model
    /// has passed [`Self::engine_config`].
    pub fn routes(&self) -> BTreeSet<String> {
        let mut routes = BTreeSet::new();
        if self.fake_ip.enabled {
            routes.insert(self.fake_ip.ipv4_range.clone());
            routes.extend(self.fake_ip.ipv6_range.clone());
        }
        // What shoes dials direct must not come back to it.
        let mut direct: Vec<Net> = PRIVATE_RANGES
            .iter()
            .filter_map(|r| Net::parse(r))
            .collect();
        for server in &self.dns_servers {
            let host = server.split_once("://").map_or("", |(_, rest)| rest);
            let host = host.split('/').next().unwrap_or_default();
            let address = host
                .parse::<std::net::SocketAddr>()
                .map(|a| a.ip())
                .or_else(|_| host.trim_matches(['[', ']']).parse::<IpAddr>());
            direct.extend(address.map(Net::host));
        }
        for rule in &self.rules {
            if rule.target == TargetModel::Direct {
                let by_address = rule.ip_cidrs.iter().filter_map(|c| Net::parse(c));
                direct.extend(by_address);
                // A list may hold addresses, and a rule without a destination
                // takes any: nothing after it is safe to route.
                let any = rule.domains.is_empty()
                    && rule.domain_suffixes.is_empty()
                    && rule.ip_cidrs.is_empty();
                if any || !rule.rule_sets.is_empty() {
                    break;
                }
            } else if rule.sources.is_empty() && !rule.quic {
                for net in rule.ip_cidrs.iter().filter_map(|c| Net::parse(c)) {
                    if net.prefix != 0 && !direct.iter().any(|d| d.overlaps(&net)) {
                        routes.insert(net.to_string());
                    }
                }
            }
        }
        routes
    }
}

/// An address range with its host bits cleared.
#[derive(Debug, Clone, Copy, PartialEq)]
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
    use crate::config::{Apply, apply_kind};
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

    // B41: the defaults and the shape of the file.
    #[test]
    fn b41_the_default_file() {
        assert_eq!(
            serde_json::to_value(Data::default()).expect("serializes"),
            json!({"schema": 1, "owned": {"tun": null, "routes": []}, "model": {
                "rules": [], "groups": [], "ruleSets": [], "rewrites": [],
                "dnsServers": ["udp://1.1.1.1"],
                "fakeIp": {"enabled": true, "ipv4Range": "198.18.0.0/15", "ipv6Range": "fc00::/18"},
                "suppressHttps": false, "fallback": "direct", "ruleCacheDir": "shoes-rules"}})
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

    // B56: the lists are kept beside the data file unless the model names
    // another directory or none.
    #[test]
    fn b56_the_rule_cache_is_on_by_default() {
        let mut file = serde_json::to_value(Data::default()).expect("serializes");
        let without = file["model"].as_object_mut().expect("an object");
        without.remove("ruleCacheDir");
        let model = serde_json::from_value::<Data>(file).expect("reads").model;
        let dir = |m: &Model| build(m, &[]).map(|c| c.rule_cache_dir);
        let beside = PathBuf::from("/opt/etc/s/shoes-rules");
        assert_eq!(dir(&model), Ok(Some(beside)));
        for (set, got) in [
            (None, None),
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
                None,
            ),
            (json!({"rules": [{"target": "block"}]}), None),
            (json!({"dnsServers": []}), None),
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
        let list = |tag: &str, url: &str, format: &str| {
            json!({"tag": tag, "url": url, "format": format})
        };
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

    // B51: what is routed into the TUN, and what never is.
    #[test]
    fn b51_routes_are_the_pools_and_the_safe_addresses() {
        let tunnel = json!({"tunnel": "t-aaaaaa"});
        let changes = json!({
            "dnsServers": ["udp://9.9.9.9:53", "https://[2001:db8::53]/dns-query"],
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
                .routes()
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
