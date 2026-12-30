//! The destinations a model has the router send into the TUN.

use super::*;
use crate::config::PRIVATE_RANGES;

/// The address of a resolver given by one; `None` when it is given by name.
pub(crate) fn server_address(server: &str) -> Option<IpAddr> {
    let host = server.split_once("://").map_or("", |(_, rest)| rest);
    let host = host.split('/').next().unwrap_or_default();
    host.parse::<std::net::SocketAddr>()
        .map(|a| a.ip())
        .ok()
        .or_else(|| host.trim_matches(['[', ']']).parse().ok())
}

impl Model {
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
            direct.extend(server_address(server).map(|a| (Net::host(a), Why::Server(a))));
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
                .any(|w| w.contains(net))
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
                .any(|w| w.contains(net))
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
}
