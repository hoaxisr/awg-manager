//! The TUN interface, the record of what is owned and the removal of both.

use super::*;

impl Manager {
    /// The interface, made and set up. It is remembered until the module
    /// removes it or the core tells that it was destroyed.
    pub(super) fn interface(&mut self) -> Result<Iface, CoreError> {
        let iface = match &self.iface {
            Some(iface) => iface.clone(),
            None => self.block(tun::ensure(&self.core))?,
        };
        if self.store.get().owned.tun.as_deref() != Some(&iface.id) {
            let id = iface.id.clone();
            self.record(move |owned| owned.tun = Some(id))?;
        }
        if self.configured.as_deref() != Some(&iface.id) {
            self.block(tun::configure(&self.core, &iface.id))?;
            self.forget_routes(&iface.id)?;
            self.configured = Some(iface.id.clone());
        }
        self.iface = Some(iface.clone());
        Ok(iface)
    }

    pub(super) fn record(&self, change: impl FnOnce(&mut Owned) + Send + 'static) -> Result<(), CoreError> {
        let update = self.store.update(move |data| {
            change(&mut data.owned);
            Ok::<(), std::convert::Infallible>(())
        });
        self.block(update)
            .map(drop)
            .map_err(|e| CoreError::Transport(format!("the data file was not written: {e:?}")))
    }

    /// The interface is new to this process: what is recorded may be on it,
    /// and so may what the router has for it.
    fn forget_routes(&mut self, id: &str) -> Result<(), CoreError> {
        let recorded = self.store.get().owned.routes.clone();
        let there = match self.block(known_routes(&self.core, id, &recorded)) {
            Ok(there) => there,
            // Nothing is removed here: the next start or a disable reads again.
            Err(e) => {
                log::warn(format_args!("the routes of the router were not read: {e}"));
                recorded.clone()
            }
        };
        if there != recorded {
            let all = there.clone();
            self.record(move |o| o.routes = all)?;
        }
        self.routes.added.clear();
        self.routes.doubtful = there.into_iter().collect();
        Ok(())
    }

    /// Removes the routes and the interface. An interface the user can have in an
    /// access policy stays: the router would forget it there (B99).
    pub(super) fn teardown(&mut self) -> Result<(), CoreError> {
        let found = self.block(tun::find(&self.core))?;
        let owned = self.store.get().owned.clone();
        let stays = self.store.get().model.policy.enabled;
        // The recorded one too: the core's list can lag behind.
        let mut ids: BTreeSet<String> = found.into_iter().map(|i| i.id).collect();
        if let Some(tun) = &owned.tun
            && !ids.contains(tun)
            && !self.block(tun::foreign(&self.core, tun))?
        {
            ids.insert(tun.clone());
        }
        for id in &ids {
            let recorded = match &owned.tun {
                Some(tun) if tun == id => owned.routes.as_slice(),
                _ => &[],
            };
            let all = self.block(known_routes(&self.core, id, recorded))?;
            let removed = remove_routes(&self.core, Some(&self.store), id, &all);
            self.block(removed)?;
            if !stays {
                self.block(crate::policy::unroute(&self.core, id))?;
            }
        }
        // Ahead of the interface: without it the firmware resets netfilter and would
        // look for a hook that is being removed (B96).
        self.dns.redirect.unhook()
            .map_err(|e| CoreError::Transport(format!("the hook of the DNS rules stays: {e}")))?;
        for id in ids.iter().filter(|_| !stays) {
            self.block(self.core.ndms_drop_iface(id))?;
        }
        if owned.tun.is_some() || !owned.routes.is_empty() {
            let kept = owned.tun.filter(|tun| stays && ids.contains(tun));
            self.record(|o| {
                o.tun = kept;
                o.routes.clear();
            })?;
        }
        self.iface = None;
        self.configured = None;
        self.policy = Policy::default();
        self.routes = Routes {
            queued: self.routes.queued,
            ..Routes::default()
        };
        self.lists = None;
        self.list_states.clear();
        self.unrouted.clear();
        self.unavailable.clear();
        Ok(())
    }

    pub(super) fn iface_changed(&mut self, id: &str, destroyed: bool) {
        self.dns.look_again();
        // The hooks of every interface of the router come here: only the
        // connections in use are a reason to converge (B89).
        let used = |exit: &Exit| matches!(exit, Exit::Iface(iface) if iface.as_str() == id);
        if self.store.get().exits().iter().any(used) {
            self.converge();
            self.block(invalidate(&self.core, IFACES, CHANGED));
        }
        if destroyed && self.iface.as_ref().is_some_and(|i| i.id == id) {
            // Not one of ours when the module removed it: it has no `iface` then.
            // It is started again below, so the queries wait for it (B94).
            self.halt_engine();
            self.iface = None;
            self.configured = None;
            self.routes = Routes {
                queued: self.routes.queued,
                ..Routes::default()
            };
            self.converge();
        }
    }
}
