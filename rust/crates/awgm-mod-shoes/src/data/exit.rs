//! Where a connection leaves the router: a tunnel of the panel, or a connection
//! the user made in the router itself. To shoes both are a device to bind to
//! (B14, B89).

use std::fmt;
use std::str::FromStr;

use super::*;

/// Start of the name of a connection of the router. No tag has a colon.
const IFACE_PREFIX: &str = "iface:";

/// The id of an interface of the router, `Wireguard0` or
/// `WifiMaster0/WifiStation0`. Its kernel name is another one and can change:
/// only `GET /ndms/interfaces` tells it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct IfaceId(String);

impl IfaceId {
    /// The name in the configuration of shoes, in the API and in the data file
    /// where a tunnel is its bare id.
    pub fn tag(&self) -> String {
        format!("{IFACE_PREFIX}{}", self.0)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for IfaceId {
    type Error = &'static str;

    fn try_from(id: String) -> Result<IfaceId, Self::Error> {
        let known = |b: u8| b.is_ascii_alphanumeric() || b"/._-".contains(&b);
        let valid = id.len() <= 64 && id.starts_with(|c: char| c.is_ascii_alphabetic()) && id.bytes().all(known);
        valid.then_some(IfaceId(id)).ok_or("not the id of an interface of the router")
    }
}

impl From<IfaceId> for String {
    fn from(id: IfaceId) -> String {
        id.0
    }
}

/// What a socket is bound to. A tunnel is written as its id, a connection of the
/// router as `iface:<id>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Exit {
    Tunnel(TunnelId),
    Iface(IfaceId),
}

impl fmt::Display for Exit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Exit::Tunnel(id) => id.fmt(f),
            Exit::Iface(id) => f.write_str(&id.tag()),
        }
    }
}

impl FromStr for Exit {
    type Err = String;

    fn from_str(text: &str) -> Result<Exit, String> {
        match text.strip_prefix(IFACE_PREFIX) {
            Some(id) => Ok(Exit::Iface(IfaceId::try_from(id.to_owned())?)),
            None => text.parse().map(Exit::Tunnel).map_err(|e| format!("{e}")),
        }
    }
}

impl TryFrom<String> for Exit {
    type Error = String;

    fn try_from(text: String) -> Result<Exit, String> {
        text.parse()
    }
}

impl From<Exit> for String {
    fn from(exit: Exit) -> String {
        exit.to_string()
    }
}
