//! A proxy as the API answers it. No field here holds a secret, and none can:
//! [`Secret`](crate::config::Secret) does not serialize.

use super::engine_proxy::usable;
use super::*;
use crate::link::{Note, Unsupported, scheme_of};
use crate::sub::{Entry, Item, Key, Rule, Usage};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyView {
    pub id: String,
    pub title: String,
    pub icon: Option<String>,
    pub enabled: bool,
    pub pick: PickModel,
    pub uplink: Option<Exit>,
    /// The key of the node the user chose, while it is there.
    pub chosen: Option<String>,
    pub sources: Vec<SourceView>,
    pub nodes: Vec<NodeView>,
    /// The keys the user put first; `nodes` are already in that order.
    pub node_order: Vec<String>,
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
    /// Whether it has headers of its own; never their names or values.
    pub has_headers: bool,
    #[serde(flatten)]
    pub seen: SourceSeen,
}

/// What the last download of a subscription told. In memory only (P6).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SourceSeen {
    /// The code of the refusal; `usage`, `skipped` and the time are then of the
    /// last one that was not refused.
    pub error: Option<String>,
    pub usage: Option<Usage>,
    /// Lines and entries of the body that are no server.
    pub skipped: usize,
    /// The file has an older time as long as the servers stay the same.
    #[serde(skip)]
    pub fetched_at: Option<u64>,
}

pub type Seen = BTreeMap<Key, SourceSeen>;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NodeView {
    pub key: String,
    /// The id of the source.
    pub source: String,
    pub enabled: bool,
    #[serde(flatten)]
    pub shown: NodeShown,
}

/// What is shown of a server, kept or not.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NodeShown {
    pub name: String,
    /// The scheme of its link or the type of its Clash entry.
    pub protocol: Option<String>,
    /// The host alone; none for a node that cannot be used.
    pub server: Option<String>,
    /// Why shoes does not get it.
    pub unsupported: Option<Reason>,
    /// What of it is not applied.
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Reason {
    Unsupported(Unsupported),
    /// `bad_link`, or `fake_range`: its address is one of Fake DNS.
    Broken(&'static str),
}

pub fn view(model: &Model, proxy: &ProxyModel, seen: &Seen) -> ProxyView {
    let sources = proxy.sources.iter();
    let fake = model.fake_ip.ranges();
    let nodes: Vec<NodeView> = proxy
        .ordered()
        .into_iter()
        .map(|(source, entry, key)| NodeView {
            enabled: !proxy.disabled.contains(&key),
            key,
            source: source.to_owned(),
            shown: shown(entry, &fake),
        })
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
                subscription: source.subscription.as_ref().map(|s| {
                    let seen = seen.get(&(proxy.id.clone(), source.id.clone())).cloned().unwrap_or_default();
                    SubscriptionView {
                        host: s.host(),
                        profile: s.profile,
                        keep: s.keep.clone(),
                        drop: s.drop.clone(),
                        refresh_hours: s.refresh_hours,
                        fetched_at: seen.fetched_at.or(s.fetched_at),
                        has_headers: !s.headers.is_empty(),
                        seen,
                    }
                }),
            })
            .collect(),
        nodes,
        node_order: proxy.order.clone(),
        used_in: used_in(model, &proxy.id),
    }
}

/// `fake` are the ranges of Fake DNS.
pub fn shown(entry: &Entry, fake: &[Net]) -> NodeShown {
    let protocol = match &entry.item {
        Item::Link(link) => scheme_of(link).map(|(scheme, _)| scheme.to_owned()),
        Item::Clash(clash) => clash["type"].as_str().map(str::to_ascii_lowercase),
    };
    let (server, unsupported, notes) = match usable(entry, fake) {
        Ok(spec) => (Some(spec.host), None, spec.notes),
        Err(reason) => (None, Some(reason), Vec::new()),
    };
    NodeShown {
        name: entry.name.clone(),
        protocol: protocol.map(|p| match p.as_str() {
            "hy2" => "hysteria2".to_owned(),
            "naive+https" | "naive+quic" => "naive".to_owned(),
            _ => p,
        }),
        server,
        unsupported,
        notes,
    }
}
