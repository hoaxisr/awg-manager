//! The routes into the TUN, written a batch at a time.

use super::*;

/// The routes into the TUN, written a batch at a time so that commands are
/// answered between the batches.
#[derive(Default)]
pub(super) struct Routes {
    pub(super) wanted: BTreeSet<String>,
    /// Those this process added to the interface.
    pub(super) added: BTreeSet<String>,
    /// Ones that can be there: recorded and not added by this process, or in a
    /// write that failed and may have been applied in part.
    pub(super) doubtful: BTreeSet<String>,
    /// A removal failed: the rest of them wait for the next reason to
    /// converge, the additions do not.
    pub(super) removal_failed: bool,
    /// Additions the router refused: they wait too, the others do not.
    pub(super) refused: BTreeSet<String>,
    /// A [`Msg::Routes`] is on its way.
    pub(super) queued: bool,
    pub(super) error: Option<Problem>,
}

impl Routes {
    fn to_remove(&self) -> impl Iterator<Item = &String> {
        let there = self.added.union(&self.doubtful);
        there.filter(|r| !self.wanted.contains(*r))
    }

    fn to_add(&self) -> impl Iterator<Item = &String> {
        self.wanted.difference(&self.added)
    }

    /// The additions to write now.
    fn to_try(&self) -> impl Iterator<Item = &String> {
        self.to_add().filter(|r| !self.refused.contains(*r))
    }

    pub(super) fn pending(&self) -> usize {
        self.to_remove().count() + self.to_add().count()
    }
}

impl Manager {
    /// Routes follow the model and the lists (B51, B60).
    pub(super) fn sync_routes(&mut self) {
        if self.iface.is_none() {
            return;
        }
        let model = self.model();
        // Without the lists their routes would be taken for unwanted, and what
        // they reject would go direct: until the lists are read, what is
        // recorded stays.
        let unread = model.routes_by_lists() && self.lists.is_none();
        let none = Lists::new();
        let (mut wanted, states, unrouted) = model.routes(self.lists.as_ref().unwrap_or(&none));
        if unread {
            wanted.extend(self.store.get().owned.routes.iter().cloned());
        }
        for list in &states {
            if list.over_limit && !self.list_states.contains(list) {
                log::warn(format_args!(
                    "the rule list {} has no routes: it needs {}, and all lists together have at \
                     most {LIST_ROUTE_LIMIT}. Its addresses go direct unless the connection \
                     enters the TUN for another reason",
                    list.tag, list.routes
                ));
            }
        }
        self.list_states = states;
        for entry in unrouted.iter().filter(|e| !self.unrouted.contains(e)) {
            log::warn(format_args!(
                "rule {}: {} of {} range(s) without a route, {}",
                entry.rule,
                entry.ranges.join(", "),
                entry.count,
                entry.reason
            ));
        }
        self.unrouted = unrouted;
        self.routes.wanted = wanted;
        self.routes.removal_failed = false;
        self.routes.refused.clear();
        self.routes.error = None;
        // Each route is recorded before it is asked for.
        let owned: BTreeSet<String> = self.store.get().owned.routes.iter().cloned().collect();
        if !self.routes.wanted.is_subset(&owned) {
            let all: Vec<String> = owned.union(&self.routes.wanted).cloned().collect();
            if let Err(e) = self.record(move |o| o.routes = all) {
                return self.routes_failed("notAdded", e);
            }
        }
        self.route_step();
    }

    /// Codes: `notAdded`, some addresses go direct; `notRemoved`, some that are
    /// not wanted still go into the TUN; `notRecorded`, the routes are right and
    /// the data file is not. The last one is kept: additions come after the
    /// removals and say more, and the record after both when all went well.
    fn routes_failed(&mut self, code: &'static str, error: CoreError) {
        log::warn(format_args!("routes, {code}: {error}"));
        self.routes.error = Some(Problem {
            code,
            message: error.to_string(),
            list: None,
        });
    }

    /// One write, removals before additions, and a message for the next.
    pub(super) fn route_step(&mut self) {
        let Some(iface) = self.iface.clone() else {
            return;
        };
        let remove: Vec<String> = if self.routes.removal_failed {
            Vec::new()
        } else {
            let unwanted = self.routes.to_remove().take(tun::ROUTE_BATCH);
            unwanted.cloned().collect()
        };
        if remove.is_empty() {
            let add = self.routes.to_try().take(tun::ROUTE_BATCH);
            let add: Vec<String> = add.cloned().collect();
            // Any of them may be there from here on, whatever the answer.
            self.routes.doubtful.extend(add.iter().cloned());
            let mut refused = BTreeSet::new();
            if let Err(e) = self.block(tun::route(&self.core, &iface.id, &[], &add)) {
                // Without the indices nothing is known of any of them.
                let Some(indices) = tun::refused(&e) else {
                    return self.routes_failed("notAdded", e);
                };
                refused = indices;
                self.routes_failed("notAdded", e);
            }
            for (index, route) in add.into_iter().enumerate() {
                if refused.contains(&index) {
                    self.routes.refused.insert(route);
                } else {
                    self.routes.doubtful.remove(&route);
                    self.routes.added.insert(route);
                }
            }
        } else if let Err(e) = self.block(tun::route(&self.core, &iface.id, &remove, &[])) {
            self.routes.removal_failed = true;
            self.routes_failed("notRemoved", e);
        } else {
            for route in &remove {
                self.routes.added.remove(route);
                self.routes.doubtful.remove(route);
            }
        }
        let more = self.routes.to_try().next().is_some()
            || !self.routes.removal_failed && self.routes.to_remove().next().is_some();
        if more {
            if !std::mem::replace(&mut self.routes.queued, true) {
                let _ = self.host.tx.send(Msg::Routes);
            }
            return;
        }
        if self.routes.pending() > 0 {
            return;
        }
        // A step that was on its way can write what failed in the meantime.
        self.routes.error = None;
        let kept: Vec<String> = self.routes.wanted.iter().cloned().collect();
        if self.store.get().owned.routes != kept
            && let Err(e) = self.record(move |o| o.routes = kept)
        {
            self.routes_failed("notRecorded", e);
        }
    }
}
