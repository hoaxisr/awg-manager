//! A proxy as the API answers it. No field here holds a secret, and none can:
//! [`Secret`](crate::config::Secret) does not serialize.

use super::*;
use crate::link::{LinkError, Note, Unsupported, node_key, scheme_of};
use crate::sub::{Entry, Item, Rule, Usage};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyView {
    pub id: String,
    pub title: String,
    pub icon: Option<String>,
    pub enabled: bool,
    pub pick: PickModel,
    pub uplink: Option<TunnelId>,
    /// The key of the node the user chose, while it is there.
    pub chosen: Option<String>,
    pub sources: Vec<SourceView>,
    pub nodes: Vec<NodeView>,
    pub used_in: UsedIn,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourceView {
    pub id: String,
    /// `subscription` or `links`.
    pub kind: &'static str,
    /// How many.
    pub nodes: usize,
    #[serde(flatten)]
    pub subscription: Option<SubscriptionView>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionView {
    pub host: Option<String>,
    pub profile: Profile,
    pub keep: Vec<Rule>,
    pub drop: Vec<Rule>,
    pub refresh_hours: u32,
    pub fetched_at: Option<u64>,
    #[serde(flatten)]
    pub seen: SourceSeen,
}

/// What the last download of a subscription told. In memory only (P6).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SourceSeen {
    /// The code of the refusal.
    pub error: Option<&'static str>,
    pub usage: Option<Usage>,
    /// Lines and entries of the body that are no server.
    pub skipped: usize,
}

/// By the ids of the proxy and of the source.
pub type Seen = BTreeMap<(String, String), SourceSeen>;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NodeView {
    pub key: String,
    /// The id of the source.
    pub source: String,
    pub name: String,
    /// The scheme of its link or the type of its Clash entry.
    pub protocol: Option<String>,
    /// The host alone; none for a node that cannot be used.
    pub server: Option<String>,
    pub enabled: bool,
    /// Why shoes does not get it.
    pub unsupported: Option<Reason>,
    /// What of it is not applied.
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Reason {
    Unsupported(Unsupported),
    /// `bad_link`.
    Broken(&'static str),
}

pub fn view(model: &Model, proxy: &ProxyModel, seen: &Seen) -> ProxyView {
    let sources = proxy.sources.iter();
    let nodes: Vec<NodeView> = sources
        .clone()
        .flat_map(|source| source.nodes.iter().map(|entry| node(proxy, &source.id, entry)))
        .collect();
    ProxyView {
        id: proxy.id.clone(),
        title: proxy.title.clone(),
        icon: proxy.icon.clone(),
        enabled: proxy.enabled,
        pick: proxy.pick,
        uplink: proxy.uplink.clone(),
        chosen: proxy.chosen.clone().filter(|key| nodes.iter().any(|node| node.key == *key)),
        sources: sources
            .map(|source| SourceView {
                id: source.id.clone(),
                kind: if source.subscription.is_some() { "subscription" } else { "links" },
                nodes: source.nodes.len(),
                subscription: source.subscription.as_ref().map(|s| SubscriptionView {
                    host: s.host(),
                    profile: s.profile,
                    keep: s.keep.clone(),
                    drop: s.drop.clone(),
                    refresh_hours: s.refresh_hours,
                    fetched_at: s.fetched_at,
                    seen: seen.get(&(proxy.id.clone(), source.id.clone())).cloned().unwrap_or_default(),
                }),
            })
            .collect(),
        nodes,
        used_in: used_in(model, &proxy.id),
    }
}

fn node(proxy: &ProxyModel, source: &str, entry: &Entry) -> NodeView {
    let key = node_key(source, &entry.name);
    let protocol = match &entry.item {
        Item::Link(link) => scheme_of(link).map(|(scheme, _)| scheme.to_owned()),
        Item::Clash(clash) => clash["type"].as_str().map(str::to_ascii_lowercase),
    };
    let (server, unsupported, notes) = match entry.item.node() {
        Ok(spec) => (Some(spec.host), None, spec.notes),
        Err(LinkError::Unsupported(what)) => (None, Some(Reason::Unsupported(what)), Vec::new()),
        Err(LinkError::Bad(_) | LinkError::UnknownScheme) => (None, Some(Reason::Broken("bad_link")), Vec::new()),
    };
    NodeView {
        enabled: !proxy.disabled.contains(&key),
        key,
        source: source.to_owned(),
        name: entry.name.clone(),
        protocol: protocol.map(|p| if p == "hy2" { "hysteria2".to_owned() } else { p }),
        server,
        unsupported,
        notes,
    }
}
