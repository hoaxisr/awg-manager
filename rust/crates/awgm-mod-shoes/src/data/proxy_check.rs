//! Why a proxy is refused, and what holds one. A refusal names the place and
//! quotes nothing: an address and a header are secrets.

use std::collections::HashSet;

use awgm_proto::fail::Fail;
use awgm_proto::fetch::{header_reserved, is_token, url_ok};
use serde_json::json;

use super::*;
use crate::config::valid_tag;
use crate::sub::{Entry, Rule};

/// Nodes of one proxy, counted after the conditions (P54). Decided; the memory
/// of shoes with more is not measured.
pub const NODE_LIMIT: usize = 200;

/// Whether `proxy` can be kept. That the core knows its `uplink` is not looked
/// at: the caller has the tunnels.
pub fn check_proxy(proxy: &ProxyModel) -> Result<(), Fail> {
    let whole = |e: Invalid| e.fail("shoes.invalid_proxy");
    if !valid_tag(&proxy.id) {
        return Err(whole(Invalid::at("id", "an id is 1-32 of A-Z, a-z, 0-9, - and _")));
    }
    check_title(Some(&proxy.title), "title").map_err(whole)?;
    check_icon(proxy.icon.as_deref(), "icon").map_err(whole)?;
    let mut ids = HashSet::new();
    for (index, source) in proxy.sources.iter().enumerate() {
        let of = format!("sources[{index}]");
        if !valid_tag(&source.id) || !ids.insert(source.id.as_str()) {
            let message = "an id is 1-32 of A-Z, a-z, 0-9, - and _, used once";
            return Err(Invalid::at(format!("{of}.id"), message).fail("shoes.invalid_source"));
        }
        if let Some(subscription) = &source.subscription {
            check_subscription(subscription, &format!("{of}.subscription."))?;
        }
    }
    let nodes: usize = proxy.sources.iter().map(|source| source.nodes.len()).sum();
    if nodes > NODE_LIMIT {
        let message = format!("{nodes} nodes, at most {NODE_LIMIT} fit in a proxy");
        let details = json!({ "nodes": nodes, "limit": NODE_LIMIT });
        return Err(Fail::module(409, "shoes.too_many_nodes", message).with_details(details));
    }
    Ok(())
}

/// Whether `subscription` can be asked for and its conditions applied. `of` is
/// what comes before the names of its fields in a refusal.
pub fn check_subscription(subscription: &Subscription, of: &str) -> Result<(), Fail> {
    let bad = |field: String, message: &str| Err(Invalid::at(format!("{of}{field}"), message).fail("shoes.invalid_source"));
    let url = subscription.url.expose();
    // `awgm-fetch` takes nothing else, and the address itself is the password.
    if url.get(..7).is_some_and(|scheme| scheme.eq_ignore_ascii_case("http://")) {
        let e = Invalid::at(format!("{of}url"), "a subscription is downloaded by https:// only");
        return Err(e.fail("shoes.sub_https_only"));
    }
    if !url_ok(url, false) || url.contains('#') || subscription.host().is_none() {
        return bad("url".to_owned(), "not an https:// address");
    }
    let mut names = HashSet::new();
    for (index, header) in subscription.headers.iter().enumerate() {
        let value = header.value.expose();
        if !is_token(&header.name) || header_reserved(&header.name) {
            return bad(format!("headers[{index}].name"), "not a name of a header that may be set");
        }
        if !names.insert(header.name.to_ascii_lowercase()) {
            return bad(format!("headers[{index}].name"), "the header is there twice");
        }
        if !value.bytes().all(|b| b == b'\t' || (b' '..=b'~').contains(&b)) {
            return bad(format!("headers[{index}].value"), "a value is printable ASCII");
        }
    }
    for (list, rules) in [("keep", &subscription.keep), ("drop", &subscription.drop)] {
        let empty = |rule: &Rule| match rule {
            Rule::Country(code) => code.len() != 2 || !code.bytes().all(|b| b.is_ascii_alphabetic()),
            Rule::Word(text) | Rule::Server(text) => text.trim().is_empty(),
        };
        if let Some(index) = rules.iter().position(empty) {
            return bad(format!("{list}[{index}]"), "a country is two letters, a word or a server is not empty");
        }
    }
    Ok(())
}

/// [`Subscription::take`], refused when nothing is left (P55): a proxy without
/// servers leads nowhere. Conditions that are none are refused as such.
pub fn taken(subscription: &Subscription, entries: &[Entry]) -> Result<Vec<Entry>, Fail> {
    check_subscription(subscription, "")?;
    let taken = subscription.take(entries);
    if taken.is_empty() {
        let message = "the conditions leave no server of the subscription";
        return Err(Fail::module(409, "shoes.sub_none_kept", message));
    }
    Ok(taken)
}

/// The places of a model that hold a proxy (P38). A rule list is none: shoes
/// takes no group on the route of its download (B35).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct UsedIn {
    /// Rules by index.
    pub rules: Vec<usize>,
    /// Groups by tag.
    pub groups: Vec<String>,
    /// What no rule matches, for the devices of a policy (B99), on or off.
    pub rest: bool,
}

/// What holds the proxy `id`. For a removal ask it in the mutator that removes:
/// a model that names the proxy may be on its way.
pub fn used_in(model: &Model, id: &str) -> UsedIn {
    let mut used = UsedIn::default();
    for (place, member) in model.named() {
        if !matches!(member, Member::Proxy(p) if p == id) {
            continue;
        }
        match place {
            Place::Rule(index) => used.rules.push(index),
            Place::Rest => used.rest = true,
            Place::Group(index) => used.groups.push(model.groups[index].tag.clone()),
            Place::RuleSet(_) => {}
        }
    }
    used
}
