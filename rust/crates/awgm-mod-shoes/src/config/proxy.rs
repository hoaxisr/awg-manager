//! Proxies: one client group each, its nodes the members.

use super::*;
use crate::data::NO_LINK;
use crate::link::check::bracketed;
use crate::link::*;

mod fields;
mod layers;
mod proto;

/// Start of the name of a proxy's group. Tags have no dot.
pub(crate) const PROXY_PREFIX: &str = "px.";

/// A proxy of the user under one name for rules and groups: `px.<id>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyGroup {
    pub id: String,
    /// How the node in use is found. The one the user chose is not here: like
    /// that of a [`Group`] it is told to the running engine, not reloaded.
    pub kind: GroupKind,
    /// Kernel interface to reach the nodes through; `None` leaves it to the
    /// router's own routing.
    pub uplink: Option<String>,
    /// In the order they are tried.
    pub nodes: Vec<ProxyNode>,
}

/// What a [`NodeSpec`] gives the engine. Its name and notes are for the screen,
/// and a change of them alone is no new configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyNode {
    /// [`node_key`] of the node; it is `px.<id>.<key>` in the controller.
    pub key: String,
    pub host: String,
    pub port: u16,
    pub proto: Proto,
}

/// The shoes groups of all proxies.
pub(super) fn proxies(list: &[ProxyGroup]) -> Result<String, Refused> {
    let mut out = String::new();
    let mut ids = Vec::new();
    for (index, group) in list.iter().enumerate() {
        let written = new_tag(&group.id, &ids).and_then(|()| proxy_group(group));
        out.push_str(&written.map_err(at(format!("proxies[{index}]")))?);
        ids.push(&group.id);
    }
    Ok(out)
}

fn proxy_group(group: &ProxyGroup) -> Result<String, ConfigError> {
    let name = format!("{PROXY_PREFIX}{}", group.id);
    if group.nodes.is_empty() {
        // Never direct, and shoes takes no group without a member (B47).
        let member = client(&format!("{name}.none"), Some(NO_LINK), DIRECT);
        return Ok(client_group_of(&name, None, &member));
    }
    let uplink = group.uplink.as_deref().map(interface).transpose()?;
    let mut members = String::new();
    let mut keys = Vec::new();
    for node in &group.nodes {
        new_tag(&node.key, &keys)?;
        keys.push(&node.key);
        members += &client(&format!("{name}.{}", node.key), uplink, &node.settings());
    }
    Ok(client_group_of(&name, Some(group.kind), &members))
}

impl ProxyNode {
    fn settings(&self) -> String {
        let address = quoted(&format!("{}:{}", bracketed(&self.host), self.port));
        let (protocol, quic) = proto::written(&self.proto);
        let quic = quic.map(|tls| format!("\n          quic_settings: {tls}")).unwrap_or_default();
        format!("address: {address}\n          protocol: {protocol}{quic}")
    }
}
