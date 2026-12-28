//! The data file (`MODULES.md` §5) and the routing model in it, with what the
//! model gives: the engine configuration and the routes into the TUN.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};

use awgm_proto::tunnel::TunnelId;
use serde::{Deserialize, Deserializer, Serialize};

use crate::lists::Lists;

mod engine;
mod model;
mod net;
mod routes;
mod unrouted;

use model::{check_icon, check_title, list_name};
use net::merged;
use unrouted::{Reason, UNROUTED_SHOWN, Why};

pub use model::{GroupKindModel, Invalid, ListFormat, Model, RuleSetModel, TargetModel};
pub use net::Net;
pub use unrouted::{ListRanges, ListState, OverLimit, Unrouted, UnroutedCode};

/// Version of the data file; the `schema` of the manifest.
pub const SCHEMA: u32 = 1;

/// The device of a tunnel without a link. It does not exist, so what is sent
/// there fails instead of going direct (B47).
pub const NO_LINK: &str = "awgm.nolink";

/// MTU of the TUN, as `DefaultFakeIPTunParams` of 2.x has it.
pub const TUN_MTU: u16 = 1500;

/// Where copies of the rule lists are kept unless the model says otherwise: a
/// directory of the module beside its data file (B56).
pub const RULE_CACHE_DIR: &str = "shoes-rules";

/// Routes into the TUN that the rule lists may add, counted after their ranges
/// are merged (B62). Decided, Q23.
pub const LIST_ROUTE_LIMIT: usize = 2000;

/// The shortest `updateInterval` of a list while lists are kept on disk, in
/// seconds (B56): every refresh writes the whole list to flash, changed or not.
pub const MIN_CACHED_INTERVAL: u64 = 6 * 3600;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Data {
    /// Checked by `awgm_store::load`.
    schema: u32,
    pub model: Model,
    pub owned: Owned,
    /// The member the user chose in a selector, by the tags of the group and of
    /// the tunnel (B34). One whose group or member is gone stays.
    #[serde(default)]
    pub choices: BTreeMap<String, TunnelId>,
}

impl Default for Data {
    fn default() -> Data {
        Data {
            schema: SCHEMA,
            model: Model::default(),
            owned: Owned::default(),
            choices: BTreeMap::new(),
        }
    }
}

/// The objects this module made in the system.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Owned {
    /// NDMS id of the TUN interface.
    pub tun: Option<String>,
    /// Destinations routed to it; written before the route is asked for.
    pub routes: Vec<String>,
    /// Time servers added to the router (B68), written before they are asked
    /// for.
    #[serde(default)]
    pub ntp: Vec<String>,
    /// The adding of them did not come to its end.
    #[serde(
        default,
        rename = "ntpUnfinished",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub ntp_unfinished: bool,
}

#[cfg(test)]
mod tests;
