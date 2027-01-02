//! The engine configuration a model gives.

use super::*;
use crate::config::{
    Check, Controller, Dns, EngineConfig, FakeIp, Group, GroupKind, GroupMember, Rewrite, Rule, RuleSet,
    RuleSetFormat, Secret, Target, Tun, Tunnel, render_placed, valid_tag, valid_url,
};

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

impl Model {
    /// The configuration shoes gets with what is `beside` the model. `links` are the devices
    /// of what can be bound to.
    pub fn engine_config(
        &self,
        beside: &Beside,
        links: &BTreeMap<Exit, String>,
        device: &str,
        run_dir: &Path,
        data_dir: &Path,
        secret: &Secret,
    ) -> Result<EngineConfig, Invalid> {
        self.check_autolist()?;
        let mut sets = BTreeMap::new();
        for (index, set) in self.rule_sets.iter().enumerate() {
            let field = || format!("ruleSets[{index}]");
            if !valid_tag(&set.tag) {
                return Err(Invalid::at(
                    field(),
                    "a tag is 1-32 of A-Z, a-z, 0-9, - and _",
                ));
            }
            check_title(set.title.as_deref(), format!("{}.title", field()))?;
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
                    Some(exit) => Target::Tunnel(exit.to_string()),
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
            let of = format!("groups[{index}]");
            check_title(group.title.as_deref(), format!("{of}.title"))?;
            check_icon(group.icon.as_deref(), format!("{of}.icon"))?;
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
            TargetModel::Iface(id) => Target::Tunnel(id.tag()),
            TargetModel::Group(tag) => Target::Group(tag.clone()),
            TargetModel::Proxy(id) => Target::Proxy(id.clone()),
        };
        let mut rules = Vec::new();
        for (index, rule) in self.rules.iter().enumerate() {
            check_title(rule.title.as_deref(), format!("rules[{index}].title"))?;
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
                domain_suffixes: rule.suffixes(beside.autolist),
                ip_cidrs: rule.ip_cidrs.clone(),
                rule_sets,
                quic: rule.quic,
                target: target(&rule.target),
            });
        }
        // Said here: shoes is not told of a `rest` that is switched off.
        if let TargetModel::Group(tag) = &self.policy.rest
            && !self.groups.iter().any(|group| group.tag == *tag)
        {
            return Err(Invalid::at(Place::Rest.to_string(), format!("there is no group {tag:?}")));
        }
        let member = |member: &Member| match member {
            Member::Tunnel(_) | Member::Iface(_) => GroupMember::Tunnel(member.to_string()),
            Member::Proxy(id) => GroupMember::Proxy(id.clone()),
        };
        let fake = self.fake_ip.ranges();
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
                .exits()
                .into_iter()
                .map(|exit| Tunnel {
                    interface: links.get(&exit).map_or(NO_LINK, String::as_str).to_owned(),
                    tag: exit.to_string(),
                })
                .collect(),
            proxies: beside.proxies.iter().map(|proxy| proxy.engine_group(links, &fake)).collect(),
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
                    members: group.members.iter().map(member).collect(),
                })
                .collect(),
            rules,
            rest: target(self.policy.target()),
            rule_cache_dir,
            check: self.autolist_exit().map(|exit| Check { port: beside.check_port, target: target(exit) }),
        };
        render_placed(&config).map_err(|refused| Invalid {
            field: refused.field,
            message: refused.error.to_string(),
        })?;
        Ok(config)
    }
}
