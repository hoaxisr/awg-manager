//! The data file (`MODULES.md` §5) and the routing model in it, with what the
//! model gives: the engine configuration and the routes into the TUN.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};

use awgm_proto::log;
use awgm_proto::tunnel::TunnelId;
use awgm_store::{Step, StoreError, StoreHandle};
use serde::{Deserialize, Deserializer, Serialize};

use crate::lists::Lists;

mod autolist;
mod engine;
mod engine_proxy;
mod exit;
mod model;
mod net;
mod proxy;
mod proxy_check;
mod proxy_report;
mod proxy_view;
mod routes;
mod rule_name;
mod unrouted;
mod upgrade;

use model::{check_icon, check_title, list_name};
use net::merged;
use unrouted::{Reason, UNROUTED_SHOWN, Why};

pub(crate) use autolist::Sites;
pub use autolist::{AUTOLIST_LIMIT, Beside};
pub use exit::{Exit, IfaceId};
pub use model::{
    GroupKindModel, Invalid, ListFormat, Member, Model, Place, RuleModel, RuleSetModel, TargetModel,
};
pub use net::Net;
pub use proxy::{HeaderModel, PickModel, Profile, ProxyModel, SourceModel, Subscription};
pub use proxy_check::{NODE_LIMIT, UsedIn, check_proxy, check_subscription, taken, used_in};
pub use proxy_report::{ProxyReport, report};
pub use proxy_view::{NodeShown, NodeView, ProxyView, Seen, SourceSeen, SourceView, SubscriptionView, shown, view};
pub(crate) use routes::server_address;
pub use unrouted::{ListRanges, ListState, OverLimit, Unrouted, UnroutedCode};

/// `STEPS[n - 1]` takes a file of schema n to n + 1.
const STEPS: [Step; 2] = [upgrade::members, upgrade::fallback];

/// Version of the data file; the `schema` of the manifest.
pub const SCHEMA: u32 = STEPS.len() as u32 + 1;

/// The device of a tunnel without a link and of a connection of the router
/// without a device. It does not exist, so what is sent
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
    /// Checked by [`open`].
    schema: u32,
    pub model: Model,
    /// In the user's order. Not in [`Model`], which `GET model` answers whole:
    /// there are secrets here.
    #[serde(default)]
    pub proxies: Vec<ProxyModel>,
    pub owned: Owned,
    /// The member the user chose in a selector, by the tag of the group (B34). One
    /// whose group or member is gone stays.
    #[serde(default)]
    pub choices: BTreeMap<String, Member>,
    /// The sites of the rule by the autolist, as the neighbour last gave them
    /// (B107): a shoes that starts without it, and a router without it, go on
    /// with them. Empty without such a rule.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub autolist: BTreeSet<String>,
}

/// The data file, taken to the schema of this module.
pub fn open(path: PathBuf) -> Result<StoreHandle<Data>, StoreError> {
    awgm_store::load_upgrading(path, &STEPS, |w| log::warn(w))
}

impl Data {
    /// `model` in place of the one there is. What only the old one needed goes.
    pub fn set_model(&mut self, model: Model) {
        if model.autolist_rule().is_none() {
            self.autolist.clear();
        }
        self.model = model;
    }

    /// Every tunnel and connection of the router in use: those the model names and
    /// the uplinks of proxies.
    pub fn exits(&self) -> BTreeSet<Exit> {
        let uplinks = self.proxies.iter().filter_map(|proxy| proxy.uplink.clone());
        self.model.exits().into_iter().chain(uplinks).collect()
    }

    /// Refuses a model that names a proxy that is not there. Asked in the
    /// mutator that writes `model`: a proxy can go while the rest is checked.
    pub fn knows_proxies(&self, model: &Model) -> Result<(), Invalid> {
        for (place, member) in model.named() {
            if let Member::Proxy(id) = member
                && !self.proxies.iter().any(|p| p.id == id)
            {
                return Err(Invalid::at(place.to_string(), format!("there is no proxy {id:?}")));
            }
        }
        Ok(())
    }
}

impl Default for Data {
    fn default() -> Data {
        Data {
            schema: SCHEMA,
            model: Model::default(),
            proxies: Vec::new(),
            owned: Owned::default(),
            choices: BTreeMap::new(),
            autolist: BTreeSet::new(),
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
