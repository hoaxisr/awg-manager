//! The connections shoes carries now: the site of each, its rule and its way out (B27).

use std::hash::{DefaultHasher, Hash, Hasher};
use std::net::SocketAddr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{Client, ControllerError};
use crate::config::TUN_NAME;

mod close;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Proto {
    Tcp,
    Udp,
}

/// What tells a connection from the others.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ends {
    proto: Proto,
    /// Where it came from into the TUN: after the address translation of the
    /// router, if there was one.
    src: SocketAddr,
    /// Where the client sent it; an address of Fake DNS for a name.
    dst: SocketAddr,
}

/// A connection as shoes has it.
#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Flow {
    #[serde(flatten)]
    ends: Ends,
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<Box<str>>,
    /// The number of the rule of the model; what no rule matches has the number
    /// after the last one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) rule: Option<usize>,
    /// The place of its chain in [`Flows::chains`].
    exit: usize,
}

pub(crate) struct Flows {
    pub(crate) list: Vec<Flow>,
    /// Each different one once, in the names of shoes: the exit, then the groups
    /// it was chosen through, from the nearest.
    pub(crate) chains: Vec<Vec<String>>,
}

/// An entry of `/connections`, which is some 700 bytes and up to 4 KiB more of
/// rule text: what is not kept is dropped before the next one is read.
#[derive(Deserialize)]
#[serde(from = "Entry")]
struct Read(Option<(Flow, u64, Chain)>);

/// The names of a chain, one a line: none has a line break. In one piece, for
/// there are thousands until the last is read.
type Chain = Box<str>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    metadata: Metadata,
    chains: Vec<String>,
    rule_payload: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    network: String,
    #[serde(rename = "sourceIP")]
    source_ip: String,
    source_port: String,
    /// The name asked of Fake DNS, else the one seen in the traffic.
    host: String,
    shoes_original_destination: String,
}

impl From<Entry> for Read {
    fn from(Entry { metadata: m, chains, rule_payload }: Entry) -> Read {
        // What this router sends itself came through the entry for checks (B107).
        let Some(ends) = m.ends().filter(|ends| !ends.src.ip().is_loopback()) else {
            return Read(None);
        };
        let host = (!m.host.is_empty()).then(|| m.host.into());
        Read(Some((Flow { ends, host, rule: None, exit: 0 }, mark(&rule_payload), chains.join("\n").into())))
    }
}

impl Metadata {
    fn ends(&self) -> Option<Ends> {
        let proto = match self.network.as_str() {
            "tcp" => Proto::Tcp,
            "udp" => Proto::Udp,
            _ => return None,
        };
        let src = address(&self.source_ip, &self.source_port)?;
        Some(Ends { proto, src, dst: original(&self.shoes_original_destination)? })
    }
}

fn address(ip: &str, port: &str) -> Option<SocketAddr> {
    Some(SocketAddr::new(ip.parse().ok()?, port.parse().ok()?))
}

/// shoes writes an IPv6 address without brackets.
fn original(text: &str) -> Option<SocketAddr> {
    text.rsplit_once(':').and_then(|(ip, port)| address(ip, port))
}

/// Stands for the text of a rule, which is all a connection says of its rule.
fn mark(payload: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    payload.hash(&mut hasher);
    hasher.finish()
}

impl Client {
    /// The connections, each read waiting for `patience`, when shoes runs `rules`
    /// rules of a model. With another count the numbers would be of another model:
    /// then there are none.
    ///
    /// A connection keeps the rule it began with. One whose rule is not among
    /// those of now has no number.
    pub(crate) fn flows(&self, rules: usize, patience: Duration) -> Result<Flows, ControllerError> {
        #[derive(Deserialize)]
        struct Body {
            connections: Vec<Read>,
        }
        let marks = self.rule_marks(patience)?;
        // Before the rules of the model is that of the private networks, after
        // them that of the rest.
        let own = marks.get(1..).filter(|own| own.len() == rules + 1).unwrap_or_default();
        let body: Body = self.get("/connections", patience)?;
        let mut chains: Vec<Chain> = Vec::new();
        let numbered = |(flow, of, chain): (Flow, u64, Chain)| {
            let exit = chains.iter().position(|known| *known == chain).unwrap_or_else(|| {
                chains.push(chain);
                chains.len() - 1
            });
            Flow { rule: own.iter().position(|mark| *mark == of), exit, ..flow }
        };
        let list = body.connections.into_iter().filter_map(|read| read.0).map(numbered).collect();
        let chains = chains.iter().map(|chain| chain.lines().map(str::to_owned).collect()).collect();
        Ok(Flows { list, chains })
    }

    /// The marks of the rules of the TUN, in their order.
    fn rule_marks(&self, patience: Duration) -> Result<Vec<u64>, ControllerError> {
        #[derive(Deserialize)]
        struct Body {
            rules: Vec<Rule>,
        }
        #[derive(Deserialize)]
        struct Rule {
            payload: String,
            shoes: Place,
        }
        #[derive(Deserialize)]
        struct Place {
            inbound: String,
        }
        let body: Body = self.get("/rules", patience)?;
        Ok(body.rules.iter().filter(|rule| rule.shoes.inbound == TUN_NAME).map(|rule| mark(&rule.payload)).collect())
    }
}

#[cfg(test)]
mod tests;
