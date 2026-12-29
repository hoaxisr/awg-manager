//! The state of the module as the API reads it from the manager.

use serde::Serialize;

use crate::data::{Exit, ListState, OverLimit, Unrouted};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub running: bool,
    /// shoes is on its way: from an enable that takes the right until shoes has
    /// answered, or will not. Without it a start that has no process yet looks
    /// like a shoes that does not run.
    pub starting: bool,
    pub ready: bool,
    /// Another one for each configuration shoes put to work, which begins
    /// without a delay history (B23), once the module has read of it.
    pub applied: u64,
    pub interface: Option<InterfaceState>,
    /// Connections of the router too (B89).
    pub unavailable_tunnels: Vec<Exit>,
    pub last_error: Option<LastError>,
    /// Routes that are still to be added or removed.
    pub pending_routes: usize,
    pub rule_lists: Vec<ListState>,
    /// The lists that have no routes for the limit, so that their traffic goes
    /// past the tunnel (B62). Empty: none does for that reason.
    pub lists_over_limit: Vec<OverLimit>,
    /// Why the ranges of the lists are not followed.
    pub rule_lists_error: Option<Problem>,
    /// Why routes are missing or left over (B61), `null` while they are being
    /// written and when they are what they should be.
    pub routes_error: Option<Problem>,
    /// Why the lists are not, or not all, kept on disk (B56).
    pub rule_cache_error: Option<Problem>,
    /// Addresses of rules that get no route and go direct (B65).
    pub unrouted: Vec<Unrouted>,
    /// Destinations the router rejects while shoes does not take them (Q17).
    pub blocked: Vec<String>,
}

/// What does not work beside shoes, by a code the page has words for.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Problem {
    pub code: &'static str,
    pub message: String,
    /// The tag of the list it is about, when it is about one.
    pub list: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InterfaceState {
    pub id: String,
    pub kernel: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastError {
    pub code: &'static str,
    pub message: String,
    pub rule_list: Option<FailedList>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FailedList {
    pub tag: String,
    pub url: String,
    pub via: Option<Exit>,
}
