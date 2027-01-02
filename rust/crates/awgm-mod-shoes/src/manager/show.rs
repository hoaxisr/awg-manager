//! Puts the state where the API reads it and tells the panel.

use super::*;

impl Manager {
    /// Puts the state where the API reads it and tells the panel of a change.
    pub(super) fn show(&mut self, command: bool, touched: Option<TunnelId>) {
        let running = self.supervisor.as_ref().is_some_and(|s| s.id().is_some());
        // While shoes serves another configuration, why it does not have this
        // one; while it does not serve, why that is so. A model or proxies saved
        // since have not failed.
        let data = self.store.get();
        let failed = self.failed.as_ref().filter(|f| f.made.is(&data));
        let why = failed.and_then(|f| f.why.as_ref());
        let last_error = if self.answered {
            why.or(self.last_error.as_ref())
        } else {
            self.last_error.as_ref().or(why)
        };
        // What routing works without is said when there is nothing worse.
        let ready = running && self.answered;
        let beside = self.policy.error.as_ref().or(self.ntp_error.as_ref());
        let last_error = last_error.or(beside.filter(|_| ready));
        let snapshot = Snapshot {
            running,
            starting: self.starting,
            ready,
            applied: self.applied,
            interface: self.iface.as_ref().map(|i| InterfaceState {
                id: i.id.clone(),
                kernel: i.kernel.clone(),
            }),
            unavailable_tunnels: self.unavailable.clone(),
            last_error: last_error.cloned(),
            pending_routes: self.routes.pending(),
            rule_lists: self.list_states.clone(),
            lists_over_limit: self
                .list_states
                .iter()
                .filter(|l| l.over_limit)
                .map(|l| OverLimit {
                    tag: l.tag.clone(),
                    routes: l.routes,
                })
                .collect(),
            rule_lists_error: self.lists_error.clone(),
            routes_error: self.routes.error.clone(),
            rule_cache_error: self
                .cache_space
                .as_ref()
                .and_then(|(_, short)| short.clone())
                .map(|message| Problem {
                    code: "noSpace",
                    message,
                    list: None,
                })
                .or_else(|| self.not_kept()),
            silent_dns: self.silent_dns(),
            unrouted: self.unrouted.clone(),
            blocked: self.blocked(ready),
            dns_redirect: self.dns_shown(),
        };
        let rules = if ready { self.with_model(Model::rule_names) } else { Vec::new() };
        let entry = self.entry(ready);
        let (changed, moved, led) = {
            let mut shared = lock(&self.shared);
            shared.rules = rules;
            shared.client = match (&self.wanted, snapshot.ready) {
                (Some((config, _)), true) => shared
                    .client
                    .take()
                    .or_else(|| Some(Arc::new(Client::new(&config.controller)))),
                _ => None,
            };
            let changed = shared.snapshot != snapshot;
            let moved = crate::card::key(&shared.snapshot) != crate::card::key(&snapshot);
            shared.snapshot = snapshot;
            shared.releasing = self.releasing.is_some();
            let led = shared.entry != entry;
            shared.entry = entry;
            (changed, moved, led)
        };
        if led {
            self.tell_entry();
        }
        if changed || command {
            self.rt.block_on(invalidate(&self.core, STATE, CHANGED));
        }
        // Of a tunnel the card shows the name, and only while shoes serves.
        let named = touched.is_some_and(|id| ready && self.store.get().model.exits().contains(&Exit::Tunnel(id)));
        if moved || command || named {
            self.rt.block_on(invalidate(&self.core, CARD, CHANGED));
        }
    }

    /// What can be on the router is what is recorded, whichever process
    /// wrote it.
    fn blocked(&self, serving: bool) -> Vec<String> {
        if serving {
            return Vec::new();
        }
        let recorded = self.store.get().owned.routes.clone();
        recorded
            .into_iter()
            .filter(|r| !self.routes.refused.contains(r))
            .collect()
    }
}
