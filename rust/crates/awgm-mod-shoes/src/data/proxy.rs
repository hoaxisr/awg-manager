//! Proxies as they are kept: what the user set up and the servers their
//! sources gave. Secrets are [`Secret`], which has no `Serialize`: they are
//! written by the fields marked for it here and nowhere else.

use super::*;
use crate::config::Secret;
use crate::link::node_key;
use crate::link::uri::parse_host_port;
use crate::sub::{Entry, Rule, select};

/// Hours between two downloads of a subscription, unless the user says
/// otherwise (P55).
const REFRESH_HOURS: u32 = 24;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProxyModel {
    /// Given by the module; it is in the names shoes gets, so it is a tag.
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub enabled: bool,
    pub pick: PickModel,
    /// The tunnel its servers are reached through; `None` is as the router goes.
    pub uplink: Option<Exit>,
    pub sources: Vec<SourceModel>,
    /// Keys of the nodes that are switched off (`link::node_key`).
    pub disabled: BTreeSet<String>,
    /// The key of the node the user chose. Here and not in [`Data::choices`],
    /// whose keys are tags of groups: an id may be the same word.
    pub chosen: Option<String>,
    /// The keys of the nodes the user put first, in their order. A key of a
    /// server a download no longer has stays, so that it comes back to its
    /// place.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
}

/// Which node a proxy uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PickModel {
    Manual,
    /// The one with the least delay.
    Fastest,
    /// The first in order that works.
    First,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceModel {
    /// Unique within its proxy. The keys of the nodes are made of it (P49).
    pub id: String,
    /// `None`: the links were pasted.
    pub subscription: Option<Subscription>,
    /// As they came: a later version of the module may read more of them (P4).
    /// Of a subscription those its conditions took, in their order (P51, P54).
    pub nodes: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Subscription {
    #[serde(with = "secret")]
    pub url: Secret,
    pub profile: Profile,
    /// Sent beside those of the profile, over them when the name is the same.
    pub headers: Vec<HeaderModel>,
    /// The device the panel counts, made once and kept when the profile
    /// changes.
    #[serde(with = "secret_if_any")]
    pub hwid: Option<Secret>,
    pub keep: Vec<Rule>,
    pub drop: Vec<Rule>,
    /// 0: only when the user asks.
    pub refresh_hours: u32,
    /// Unix seconds of the last download that gave nodes.
    pub fetched_at: Option<u64>,
}

/// The application the subscription is asked for as (P56).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Profile {
    /// mihomo.
    Clash,
    V2rayN,
    Happ,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeaderModel {
    pub name: String,
    #[serde(with = "secret")]
    pub value: Secret,
}

impl Subscription {
    /// A subscription nobody changed anything of. Panels end an address with
    /// `#name`; that part is never sent.
    pub fn new(url: &str) -> Subscription {
        Subscription {
            url: Secret::new(url.split('#').next().unwrap_or_default().trim()),
            profile: Profile::Clash,
            headers: Vec::new(),
            hwid: None,
            keep: Vec::new(),
            drop: Vec::new(),
            refresh_hours: REFRESH_HOURS,
            fetched_at: None,
        }
    }

    /// The server of the subscription, alone: it is shown, the rest of the
    /// address is a secret.
    pub fn host(&self) -> Option<String> {
        let rest = self.url.expose().strip_prefix("https://")?;
        let authority = rest.split(['/', '?']).next()?;
        parse_host_port(authority, 443).ok().map(|(host, _)| host)
    }

    /// What decides the answer of the server. A download of another request is
    /// not one of this subscription.
    pub fn request(&self) -> impl PartialEq + '_ {
        (&self.url, self.profile, &self.headers, &self.hwid)
    }

    /// The servers of a body to keep (P50, P51).
    pub fn take(&self, entries: &[Entry]) -> Vec<Entry> {
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        let order = select(&names, &self.keep, &self.drop).order;
        order.into_iter().map(|place| entries[place].clone()).collect()
    }
}

impl Data {
    /// The id and the chosen node of every proxy whose node the user chooses.
    pub fn chosen_nodes(&self) -> impl Iterator<Item = (&str, &str)> {
        let manual = self.proxies.iter().filter(|proxy| proxy.pick == PickModel::Manual);
        manual.filter_map(|proxy| Some((proxy.id.as_str(), proxy.chosen.as_deref()?)))
    }
}

impl ProxyModel {
    /// The nodes it has by their keys.
    pub fn nodes_by_key(&self) -> BTreeMap<String, &Entry> {
        let sources = self.sources.iter();
        sources
            .flat_map(|source| source.nodes.iter().map(|node| (node_key(&source.id, &node.name), node)))
            .collect()
    }

    /// The keys of the nodes it has.
    pub fn node_keys(&self) -> BTreeSet<String> {
        self.nodes_by_key().into_keys().collect()
    }

    /// Every node with the id of its source and its key, in the order of the
    /// proxy: those of `order` first, the others as they came. The one order
    /// for shoes and for the panel.
    pub fn ordered(&self) -> Vec<(&str, &Entry, String)> {
        let sources = self.sources.iter();
        let mut nodes: Vec<(&str, &Entry, String)> = sources
            .flat_map(|source| {
                let nodes = source.nodes.iter();
                nodes.map(|node| (source.id.as_str(), node, node_key(&source.id, &node.name)))
            })
            .collect();
        nodes.sort_by_key(|(_, _, key)| self.order.iter().position(|k| k == key).unwrap_or(usize::MAX));
        nodes
    }

    /// Takes the order the user made. A key is of a node the proxy has, or was
    /// in the order before; those it has no node of now are dropped, or the
    /// list would only grow.
    pub fn pin(&mut self, order: Vec<String>) -> Result<(), Invalid> {
        let there = self.node_keys();
        let mut seen = BTreeSet::new();
        for (index, key) in order.iter().enumerate() {
            if !seen.insert(key) || !(there.contains(key) || self.order.contains(key)) {
                let message = "a key of a node of the proxy, used once";
                return Err(Invalid::at(format!("nodeOrder[{index}]"), message));
            }
        }
        self.order = order.into_iter().filter(|key| there.contains(key)).collect();
        Ok(())
    }

    /// Forgets the switch and the choice of the nodes that are gone (P20).
    pub fn forget_gone(&mut self) {
        let there = self.node_keys();
        self.disabled.retain(|key| there.contains(key));
        self.chosen = self.chosen.take().filter(|key| there.contains(key));
    }
}

mod secret {
    use super::*;

    pub fn serialize<S: serde::Serializer>(secret: &Secret, to: S) -> Result<S::Ok, S::Error> {
        secret.expose().serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Secret, D::Error> {
        String::deserialize(from).map(Secret::new)
    }
}

mod secret_if_any {
    use super::*;

    pub fn serialize<S: serde::Serializer>(secret: &Option<Secret>, to: S) -> Result<S::Ok, S::Error> {
        secret.as_ref().map(Secret::expose).serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Secret>, D::Error> {
        Ok(Option::<String>::deserialize(from)?.map(Secret::new))
    }
}
