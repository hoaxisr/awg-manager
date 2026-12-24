//! The address ranges of the rule lists, as shoes reports them (B59): one
//! thread follows `GET /shoes/rule-sets/changes` and reads
//! `GET /shoes/rule-sets` when the revision differs. Nothing is asked on a
//! timer.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::controller::{Client, ControllerError, StreamCloser};
use crate::data::{ListRanges, Net};

/// The ranges of every list shoes routes by, under the list's name.
pub type Lists = BTreeMap<String, ListRanges>;

/// Follows the lists of one shoes: `told` gets every new content, and at last
/// why the stream ended. It ends when the closer is used or shoes goes.
pub fn watch(
    client: Arc<Client>,
    told: impl Fn(Result<Lists, ControllerError>) + Send + 'static,
) -> Result<StreamCloser, ControllerError> {
    let (mut changes, closer) = client.rule_set_changes()?;
    std::thread::Builder::new()
        .name("shoes-lists".to_owned())
        .spawn(move || {
            let mut read = None;
            let ended = loop {
                let revision = match changes.next_revision() {
                    Ok(revision) => revision,
                    Err(e) => break e,
                };
                if read.as_ref() == Some(&revision) {
                    continue;
                }
                match client.rule_sets() {
                    Ok(sets) => {
                        read = Some(sets.revision);
                        let mut lists = Lists::new();
                        // One name can stand for two formats of one URL.
                        for set in sets.rule_sets {
                            let list = lists.entry(set.name).or_default();
                            let ranges = set.ipv4.iter().chain(&set.ipv6);
                            list.ranges.extend(ranges.filter_map(|r| Net::parse(r)));
                            list.omitted += set.omitted;
                        }
                        told(Ok(lists));
                    }
                    Err(e) => break e,
                }
            };
            told(Err(ended));
        })
        .map_err(ControllerError::Lost)?;
    Ok(closer)
}
