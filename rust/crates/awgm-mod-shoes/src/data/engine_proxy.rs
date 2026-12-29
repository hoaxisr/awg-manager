//! The proxies of the data file as shoes gets them (B71).

use super::proxy_view::Reason;
use super::*;
use crate::config::{GroupKind, ProxyGroup, ProxyNode};
use crate::link::{LinkError, NodeSpec, node_key};
use crate::sub::Entry;

/// The node of `entry`, or why shoes does not get it. `fake` are the ranges of
/// Fake DNS.
pub(super) fn usable(entry: &Entry, fake: &[Net]) -> Result<NodeSpec, Reason> {
    let node = entry.item.node().map_err(|error| match error {
        LinkError::Unsupported(what) => Reason::Unsupported(what),
        LinkError::Bad(_) | LinkError::UnknownScheme => Reason::Broken("bad_link"),
    })?;
    // For one such server shoes refuses the whole file, an IPv4 address written
    // as an IPv6 one included (`src/config/fake_dns.rs`).
    let faked = |ip: IpAddr| {
        let hosts = [ip, ip.to_canonical()].map(Net::host);
        fake.iter().any(|range| hosts.iter().any(|host| range.overlaps(host)))
    };
    if node.host.parse().is_ok_and(faked) {
        return Err(Reason::Broken("fake_range"));
    }
    Ok(node)
}

impl ProxyModel {
    /// Its group. One that is off, has no usable node or has an uplink without
    /// a link is a group without nodes, which leads nowhere (B47): with such an
    /// uplink the nodes cannot stay, as shoes opens the socket of a QUIC node
    /// when it reads the file and refuses all of it without the device.
    pub(super) fn engine_group(&self, links: &BTreeMap<TunnelId, String>, fake: &[Net]) -> ProxyGroup {
        let uplink = self.uplink.as_ref().map(|id| links.get(id));
        let nodes = if self.enabled && uplink != Some(None) { self.engine_nodes(fake) } else { Vec::new() };
        let id = self.id.clone();
        if nodes.is_empty() {
            // In one form, so that its other settings reload nothing.
            return ProxyGroup { id, kind: GroupKind::Selector, uplink: None, nodes };
        }
        let kind = match self.pick {
            PickModel::Manual => GroupKind::Selector,
            PickModel::Fastest => GroupKind::UrlTest,
            PickModel::First => GroupKind::Fallback,
        };
        ProxyGroup { id, kind, uplink: uplink.flatten().cloned(), nodes }
    }

    /// The keys of the nodes that are on and can be used (B71).
    pub fn usable_keys(&self, model: &Model) -> BTreeSet<String> {
        self.engine_nodes(&model.fake_ip.ranges()).into_iter().map(|node| node.key).collect()
    }

    fn engine_nodes(&self, fake: &[Net]) -> Vec<ProxyNode> {
        let mut nodes: Vec<ProxyNode> = Vec::new();
        for source in &self.sources {
            for entry in &source.nodes {
                let key = node_key(&source.id, &entry.name);
                // Two nodes of one name are not made by the module, and shoes
                // refuses the whole file for them.
                if self.disabled.contains(&key) || nodes.iter().any(|node| node.key == key) {
                    continue;
                }
                if let Ok(NodeSpec { host, port, proto, .. }) = usable(entry, fake) {
                    nodes.push(ProxyNode { key, host, port, proto });
                }
            }
        }
        nodes
    }
}
