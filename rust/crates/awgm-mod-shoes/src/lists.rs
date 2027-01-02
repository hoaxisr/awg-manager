//! The address ranges of the rule lists, as shoes reports them (B59):
//! `GET /shoes/rule-sets/changes` is followed, and `GET /shoes/rule-sets` is
//! read when the revision differs. Nothing is asked on a timer.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Deserialize;

use crate::controller::{Client, ControllerError, Notices, StreamCloser, follow};
use crate::data::{ListRanges, Net};

/// The ranges of every list shoes routes by, under the list's name.
pub type Lists = BTreeMap<String, ListRanges>;

#[derive(Deserialize)]
struct Notice {
    revision: String,
}

/// [`follow`] with every new content of the lists.
pub fn watch(
    client: Arc<Client>,
    told: impl Fn(Result<Lists, ControllerError>) + Send + 'static,
) -> Result<StreamCloser, ControllerError> {
    let mut read = None;
    let next = move |client: &Client, changes: &mut Notices| {
        while read == Some(changes.next::<Notice>()?.revision) {}
        let sets = client.rule_sets()?;
        read = Some(sets.revision);
        let mut lists = Lists::new();
        // One name can stand for two formats of one URL.
        for set in sets.rule_sets {
            let list = lists.entry(set.name).or_default();
            let ranges = set.ipv4.iter().chain(&set.ipv6);
            list.ranges.extend(ranges.filter_map(|r| Net::parse(r)));
            list.omitted += set.omitted;
        }
        Ok(lists)
    };
    follow(client, "/shoes/rule-sets/changes", next, told)
}
