//! What the panel calls the way a connection of shoes went (B27).

use std::collections::BTreeMap;

use awgm_proto::card::{Text, l10n};
use serde::Serialize;

use crate::config::{node_name, proxy_name};
use crate::data::{Data, ProxyModel};
use crate::exits::Exits;
use crate::sub::Entry;

#[derive(Debug, PartialEq, Serialize)]
pub(super) struct Way {
    /// The tunnel, the connection of the router or the node; "Direct" for none.
    name: Text,
    /// The titles of what chose it, the nearest first: its proxy, a group.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    groups: Vec<String>,
}

pub(super) struct Names<'a> {
    data: &'a Data,
    /// None: the core did not tell them, and the tunnels have no names.
    exits: Option<Exits>,
    /// By the name of the node in shoes.
    nodes: BTreeMap<String, (&'a ProxyModel, &'a Entry)>,
}

impl<'a> Names<'a> {
    pub(super) fn new(data: &'a Data, exits: Option<Exits>) -> Names<'a> {
        let of = |proxy: &'a ProxyModel| {
            let group = proxy_name(&proxy.id);
            proxy.nodes_by_key().into_iter().map(move |(key, entry)| (node_name(&group, &key), (proxy, entry)))
        };
        Names { data, exits, nodes: data.proxies.iter().flat_map(of).collect() }
    }

    /// The way of `chain`, what shoes calls the exit and then the groups it was
    /// chosen through. `None`: the exit is not of the module any more.
    pub(super) fn way(&self, chain: &[String]) -> Option<Way> {
        let (exit, through) = chain.split_first()?;
        let name = self.exit(exit)?;
        let mut groups: Vec<String> = through.iter().filter_map(|group| self.group(group)).map(str::to_owned).collect();
        groups.retain(|group| name != group.as_str().into());
        Some(Way { name, groups })
    }

    fn exit(&self, name: &str) -> Option<Text> {
        if name == "DIRECT" {
            return Some(l10n("Напрямую", "Direct").into());
        }
        if let Some((proxy, entry)) = self.nodes.get(name) {
            // A nameless node is called by its address, which is not told.
            let addressed = entry.item.node().is_ok_and(|node| entry.name.contains(&node.host));
            return Some(if addressed { &proxy.title } else { &entry.name }.as_str().into());
        }
        self.exits.as_ref()?.name(&name.parse().ok()?).map(Text::from)
    }

    /// The group shoes has around each tunnel is not one of the user.
    fn group(&self, name: &str) -> Option<&str> {
        let proxy = self.data.proxies.iter().find(|proxy| proxy_name(&proxy.id) == name);
        proxy.map(|proxy| proxy.title.as_str()).or_else(|| self.data.model.group_title(name))
    }
}
