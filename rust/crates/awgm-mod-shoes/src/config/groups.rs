//! The client groups: one around each tunnel and those the user made.

use std::fmt::Write as _;

use super::*;
use crate::data::Exit;

const GROUP_CHECK_INTERVAL_SECS: u32 = 60;
const URL_TEST_TOLERANCE_MS: u16 = 50;

/// Names the controller keeps for itself.
const RESERVED_TAGS: [&str; 3] = ["DIRECT", "REJECT", "GLOBAL"];

pub(super) fn group_name(tag: &str) -> String {
    format!("{GROUP_PREFIX}{tag}")
}

pub(crate) fn proxy_name(id: &str) -> String {
    format!("{PROXY_PREFIX}{id}")
}

/// The name of a node in the controller: that of its proxy's group and its key.
pub(crate) fn node_name(group: &str, key: &str) -> String {
    format!("{group}.{key}")
}

/// What a rule or a group can name.
#[derive(Default)]
pub(super) struct Known<'a> {
    pub(super) tunnels: Vec<&'a str>,
    pub(super) proxies: Vec<&'a str>,
    pub(super) groups: Vec<&'a str>,
}

impl Known<'_> {
    /// The shoes group of a tunnel.
    pub(super) fn tunnel(&self, tag: &str) -> Result<String, ConfigError> {
        let known = self.tunnels.contains(&tag);
        known.then(|| group_name(tag)).ok_or_else(|| ConfigError::UnknownTunnel { tag: tag.to_owned() })
    }

    /// The shoes group of a proxy.
    pub(super) fn proxy(&self, id: &str) -> Result<String, ConfigError> {
        let known = self.proxies.contains(&id);
        known.then(|| proxy_name(id)).ok_or_else(|| ConfigError::UnknownProxy { id: id.to_owned() })
    }
}

/// 1-32 of `A-Z a-z 0-9 - _`: no dot, so that no name with a prefix is a tag.
pub(crate) fn valid_tag(tag: &str) -> bool {
    let known = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
    (1..=32).contains(&tag.len()) && tag.bytes().all(known)
}

/// A tag of a tunnel or a group that none of `taken` has yet.
pub(super) fn new_tag(tag: &str, taken: &[&str]) -> Result<(), ConfigError> {
    if !valid_tag(tag) || RESERVED_TAGS.contains(&tag) {
        return Err(ConfigError::InvalidTunnelTag {
            tag: tag.to_owned(),
        });
    }
    free_tag(tag, taken)
}

fn free_tag(tag: &str, taken: &[&str]) -> Result<(), ConfigError> {
    if taken.contains(&tag) {
        return Err(ConfigError::DuplicateTunnelTag {
            tag: tag.to_owned(),
        });
    }
    Ok(())
}

/// [`new_tag`] of what is bound to a device: a connection of the router has a
/// name of its own form, which is no tag (B89).
pub(super) fn new_exit(tag: &str, taken: &[&str]) -> Result<(), ConfigError> {
    match tag.parse() {
        Ok(Exit::Iface(_)) => free_tag(tag, taken),
        _ => new_tag(tag, taken),
    }
}

/// The shoes group of a user's group: the groups of its members.
pub(super) fn client_group(group: &Group, known: &Known) -> Result<String, ConfigError> {
    let tag = || group.tag.clone();
    if group.members.is_empty() {
        return Err(ConfigError::EmptyGroup { tag: tag() });
    }
    let mut members = String::new();
    for (index, member) in group.members.iter().enumerate() {
        let (name, own) = match member {
            GroupMember::Tunnel(tag) => (known.tunnel(tag)?, tag),
            GroupMember::Proxy(id) => (known.proxy(id)?, id),
        };
        if group.members[..index].contains(member) {
            return Err(ConfigError::DuplicateGroupMember {
                group: tag(),
                tag: own.clone(),
            });
        }
        writeln!(members, "    - chain: {}", quoted(&name)).expect("String");
    }
    Ok(client_group_of(&group.tag, Some(group.kind), &members))
}

/// A shoes group with its written members; without a kind it is of one member.
pub(super) fn client_group_of(name: &str, kind: Option<GroupKind>, members: &str) -> String {
    let check = format!(
        "  url: {}\n  interval: {GROUP_CHECK_INTERVAL_SECS}\n",
        quoted(GROUP_CHECK_URL)
    );
    // A lazy group stops checking when it is quiet and would learn that an
    // earlier member is back only with the next connection.
    let kind = match kind {
        None => String::new(),
        Some(GroupKind::Selector) => "  type: selector\n".to_owned(),
        Some(GroupKind::UrlTest) => {
            format!("  type: url-test\n{check}  tolerance: {URL_TEST_TOLERANCE_MS}\n  lazy: false\n")
        }
        // Q11: the connections of a member that failed close; returning to a
        // recovered one closes nothing.
        Some(GroupKind::Fallback) => {
            format!("  type: fallback\n{check}  lazy: false\n  close_on_failure: true\n")
        }
    };
    format!("- client_group: {}\n{kind}  client_chains:\n{members}\n", quoted(name))
}

/// The settings of a client that goes out as it is.
pub(super) const DIRECT: &str = "protocol: {type: direct}";

/// A member of a group that is a client, not another group. The name is the
/// client's own: shoes makes one up for a client without, and it could be a tag.
pub(super) fn client(name: &str, bind: Option<&str>, settings: &str) -> String {
    let bind = bind.map(|name| format!("bind_interface: {}\n          ", quoted(name))).unwrap_or_default();
    format!("    - chain:\n        - name: {}\n          {bind}{settings}\n", quoted(name))
}
