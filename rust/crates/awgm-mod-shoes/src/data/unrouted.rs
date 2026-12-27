//! What became of the addresses that get no route.

use super::*;

/// Ranges of one list the state names for one reason.
pub(super) const UNROUTED_SHOWN: usize = 10;

/// Why an address goes direct whatever a later rule says.
pub(super) enum Why {
    Private,
    Server(IpAddr),
    /// The number of the direct rule.
    Direct(usize),
}

/// Why a range has no route, for the page to say in its own words (B65).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UnroutedCode {
    DefaultRoute,
    Private,
    DnsServer,
    /// An earlier direct rule has addresses of the range.
    DirectOverlap,
    /// An earlier direct rule may take any address.
    AfterDirect,
    Source,
    Quic,
}

#[derive(Clone)]
pub(super) struct Reason {
    code: UnroutedCode,
    by: Option<usize>,
    text: String,
}

impl Reason {
    pub(super) fn new(code: UnroutedCode, text: impl Into<String>) -> Reason {
        Reason {
            code,
            by: None,
            text: text.into(),
        }
    }

    pub(super) fn by(self, rule: usize) -> Reason {
        Reason {
            by: Some(rule),
            ..self
        }
    }
}

/// Addresses of one rule that get no route, for one reason (B65): the router
/// sends them by its own routes, past the tunnel or the block of the rule.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unrouted {
    /// Index of the rule in `rules` of the model.
    pub rule: usize,
    /// The tag of the list the ranges come from; `None` for those written in
    /// the rule.
    pub rule_set: Option<String>,
    /// The written ones all, of a list the first few.
    pub ranges: Vec<String>,
    /// How many there are.
    pub count: usize,
    pub code: UnroutedCode,
    /// Index of the direct rule that is the reason, for the two codes of one.
    pub by: Option<usize>,
    pub reason: String,
    #[serde(skip)]
    pub(super) nets: Vec<Net>,
}

impl Unrouted {
    pub(super) fn add(all: &mut Vec<Unrouted>, rule: usize, set: Option<&str>, net: Net, reason: Reason) {
        let same = all
            .iter_mut()
            .find(|e| e.rule == rule && e.rule_set.as_deref() == set && e.reason == reason.text);
        match same {
            Some(entry) => entry.nets.push(net),
            None => all.push(Unrouted {
                rule,
                rule_set: set.map(str::to_owned),
                ranges: Vec::new(),
                count: 0,
                code: reason.code,
                by: reason.by,
                reason: reason.text,
                nets: vec![net],
            }),
        }
    }
}

/// What shoes read out of one list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ListRanges {
    pub ranges: Vec<Net>,
    /// Entries that are not plain ranges and have no route.
    pub omitted: u64,
}

/// What became of the addresses of one list.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListState {
    pub tag: String,
    /// Ranges the list holds.
    pub ranges: usize,
    /// Those of them that get no route because of the exclusions of B51.
    pub unrouted: usize,
    pub omitted: u64,
    /// The routes the list needs: its ranges without those excluded or routed
    /// for a written address, merged.
    pub routes: usize,
    /// The list has none of them: they do not fit in [`LIST_ROUTE_LIMIT`]
    /// (B62).
    pub over_limit: bool,
}

/// A list without routes for the limit, and how many it needs (B62).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OverLimit {
    pub tag: String,
    pub routes: usize,
}
