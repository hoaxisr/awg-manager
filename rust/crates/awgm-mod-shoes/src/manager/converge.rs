//! Brings the system to what the right, the tunnels and the model give.

use super::*;

impl Manager {
    /// Brings the system to what the right, the tunnels and the model give (B45).
    pub(super) fn converge(&mut self) {
        self.dns.converged();
        match self.block(self.core.exclusive()) {
            Ok(state)
                if state
                    .holder
                    .as_ref()
                    .is_some_and(|h| h.to_string() == "shoes") =>
            {
                self.dns.held = true;
                if !self.disable_incomplete {
                    self.engage();
                }
            }
            Ok(_) => {
                self.dns.held = false;
                self.disable_incomplete = false;
                self.release();
            }
            Err(CoreError::Api { status, body }) => {
                // Only the holder is told about a lock.
                self.dns.held |= status == 409;
                self.stop_engine();
                let code = if status == 409 {
                    "shoes.lock_held"
                } else {
                    "shoes.right_unavailable"
                };
                self.problem(code, body.message);
            }
            Err(e) => log::warn(format_args!("the exclusion right was not read: {e}")),
        }
    }

    /// Whether the clock was set since the last try of a shoes that does not run.
    /// A new try ends that (B69).
    fn clock_was_why(&self) -> bool {
        let running = self.supervisor.as_ref().is_some_and(|s| s.id().is_some());
        let set = |at| ntp::clock_was_set(at, (self.now)());
        !running && self.tried_at.is_some_and(set)
    }

    pub(super) fn clock_set(&mut self) {
        if self.failed.is_some() && self.clock_was_why() {
            self.converge();
        }
    }

    /// The time servers, the interface, shoes and the routes, as the holder of
    /// the right.
    fn engage(&mut self) {
        // What the user removes is not added again before the next enable (B68).
        if self.ntp_due {
            self.add_time_servers();
        }
        let iface = self.interface();
        if let Ok(iface) = &iface {
            self.follow_policy(&iface.id);
        }
        self.run_engine(iface);
        // Without a shoes that answers, the routes follow the model at once:
        // they reject (Q17). With one, when it has taken the configuration. A
        // message of its own: no answer waits for the writes.
        if !self.answered {
            let _ = self.host.tx.send(Msg::Unserved);
        }
    }

    /// shoes and its configuration.
    fn run_engine(&mut self, iface: Result<Iface, CoreError>) {
        let engine = match self.engine.detect() {
            Ok(engine @ EngineInfo::Ready { .. }) => engine,
            Ok(other) => {
                self.stop_engine();
                return self.problem("shoes.not_ready", format_args!("{other:?}"));
            }
            Err(e) => {
                self.stop_engine();
                return self.problem("shoes.not_ready", e);
            }
        };
        let data = self.store.get().clone();
        let used = data.exits();
        let links = match self.block(Exits::read_for(&self.core, &self.net, &used)) {
            Ok(exits) => {
                self.names = used.iter().filter_map(|exit| Some((exit.clone(), exits.name(exit)?))).collect();
                exits.links()
            }
            Err(e) => return self.problem("shoes.core", e),
        };
        let iface = match iface {
            Ok(iface) => iface,
            Err(e) => return self.problem("shoes.ndms", e),
        };
        self.unavailable = used.into_iter().filter(|exit| !links.contains_key(exit)).collect();
        let made = Made::of(&data);
        if data.model.autolist_exit().is_some() {
            self.choose_check_port();
        }
        let beside = Beside { proxies: &data.proxies, autolist: &data.autolist, check_port: self.check_port };
        let config = match data.model.engine_config(
            &beside,
            &links,
            &iface.kernel,
            &self.run_dir,
            &self.data_dir,
            &self.secret,
        ) {
            Ok(config) => config,
            Err(e) => return self.problem("shoes.config", e),
        };
        let config = self.fit_cache(config);
        let mut failed = false;
        let again = self.clock_was_why();
        if let Some(f) = self.failed.as_mut()
            && f.config == config
            && !again
        {
            // Other data can give the same configuration.
            f.made = made.clone();
            failed = true;
        }
        if self.starting {
            self.dirty |= !failed;
            return;
        }
        if failed {
            if self.unread {
                self.read_again();
            } else {
                self.last_error = None;
                // The model that runs is served as ever.
                if self.answered {
                    self.follow();
                    self.sync_routes();
                }
            }
            return;
        }
        if self.supervisor.is_none() {
            let file = ConfigFile::in_dir(&self.run_dir);
            match LaunchSpec::authorize(self.engine.executable(), file, &engine) {
                Ok(spec) => self.supervisor = Some(Supervisor::new(spec, Arc::clone(&self.host))),
                Err(e) => return self.problem("shoes.not_ready", e),
            }
        }
        let supervisor = self.supervisor.as_mut().expect("made above");
        // A running shoes has its own copy, which a restart of it reads again.
        if supervisor.id().is_none()
            && let Err(e) = write_choices(&ConfigFile::in_dir(&self.run_dir).selections(), &self.store.get())
        {
            return self.problem("shoes.config", e);
        }
        self.tried_at = Some((self.now)());
        // Before shoes is given them: it may name one in its first line.
        {
            let mut hidden = self.host.hidden.lock().expect("nothing panics under this lock");
            hidden.learn(&config.proxies);
            hidden.resolvers(&config.dns.servers);
        }
        match supervisor.apply(config.clone()) {
            Ok(applied) => {
                let waits = supervisor.waits();
                // The same configuration can be made of other data.
                self.sent.retain(|(sent, _)| *sent != config);
                self.sent.push((config.clone(), made.clone()));
                // What was said about another configuration is past.
                self.wanted = Some((config, made));
                self.failed = None;
                match applied {
                    Applied::Started => {
                        // The streams end with the shoes before.
                        self.unfollow();
                        self.starting = true;
                        self.answered = false;
                        self.last_error = None;
                    }
                    Applied::Reloaded => self.last_error = None,
                    // Running and settled, but its status was not read: read it
                    // once more, on the reason that brought us here.
                    Applied::Unchanged if !self.answered || self.unread => self.read_again(),
                    // The line that ends the attempt is still to come.
                    Applied::Unchanged if waits => {}
                    Applied::Unchanged => {
                        self.last_error = None;
                        self.follow();
                        self.sync_routes();
                    }
                }
            }
            Err(e) => {
                // A signal that was not delivered is sent again by the next try.
                let again = matches!(e, ApplyError::Signal(_));
                self.problem("shoes.config", e);
                let why = self.last_error.clone();
                self.failed = (!again).then_some(Failed { config, made, why });
            }
        }
    }

    /// `config` without its cache of the lists when the disk has no room for
    /// one (B56). The space is looked at when the configuration is otherwise
    /// another one, not on every event: the cache takes a restart to change.
    fn fit_cache(&mut self, mut config: EngineConfig) -> EngineConfig {
        let Some(dir) = config.rule_cache_dir.clone() else {
            self.cache_space = None;
            return config;
        };
        if self
            .cache_space
            .as_ref()
            .is_none_or(|(seen, _)| *seen != config)
        {
            let short = rulelist::shortage(&dir);
            if let Some(why) = &short {
                log::warn(why);
            }
            self.cache_space = Some((config.clone(), short));
        }
        if self.cache_space.as_ref().is_some_and(|(_, s)| s.is_some()) {
            config.rule_cache_dir = None;
        }
        config
    }

    /// The model that routes and lists follow: with a shoes that serves, the one
    /// of the configuration it runs. The wanted one is that only when shoes is
    /// known to have taken it (B45).
    pub(super) fn model(&self) -> Model {
        self.with_model(Model::clone)
    }

    /// `read` of [`Self::model`], which it does not copy.
    pub(super) fn with_model<T>(&self, read: impl FnOnce(&Model) -> T) -> T {
        let runs = self.supervisor.as_ref().and_then(Supervisor::accepted);
        let runs = runs.filter(|_| self.answered);
        match runs.and_then(|runs| self.sent.iter().find(|(sent, _)| sent == runs)) {
            Some((_, made)) => read(&made.model),
            None => read(&self.store.get().model),
        }
    }

    /// Routing goes on whatever comes of it; what had no answer is done on the next
    /// reason to converge, what was refused by the next enable or start of the
    /// module.
    fn add_time_servers(&mut self) {
        let added = self.block(ntp::add(&self.core, &self.store));
        self.ntp_due = added.as_ref().is_err_and(ntp::unanswered);
        self.ntp_error = beside(&self.ntp_error, "shoes.ndms", "the time servers were not added", added);
    }

    /// Without the right (B68). Routing is off whatever comes of it: what stays
    /// is recorded and removed on the next reason to converge.
    pub(super) fn remove_time_servers(&mut self) {
        self.ntp_due = false;
        self.ntp_error = None;
        if let Err(e) = self.block(ntp::remove(&self.core, &self.store)) {
            log::warn(format_args!("the time servers were not removed: {e}"));
        }
    }
}
