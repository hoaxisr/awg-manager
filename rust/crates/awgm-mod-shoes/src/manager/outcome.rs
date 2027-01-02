//! What shoes told: a reload settled, or the process ended.

use super::*;

impl Manager {
    /// Stops shoes for good. The DNS rules go first, so that no query comes to a
    /// shoes that is gone (B94).
    pub(super) fn stop_engine(&mut self) {
        let _ = self.clear_dns();
        self.dns.redirect.tell(Shoes::Stopped);
        self.halt_engine();
        self.dns.redirect.close();
    }

    pub(super) fn halt_engine(&mut self) {
        if let Some(supervisor) = &mut self.supervisor
            && let Err(e) = supervisor.stop()
        {
            log::error(format_args!("shoes was not stopped: {e}"));
        }
        self.starting = false;
        self.dirty = false;
        self.answered = false;
        self.unread = false;
        self.wanted = None;
        self.unfollow();
    }

    /// Follows the streams of the shoes that serves.
    pub(super) fn follow(&mut self) {
        self.follow_lists();
        self.follow_health();
    }

    /// Lets go of the streams of a shoes that is gone.
    pub(super) fn unfollow(&mut self) {
        self.unfollow_lists();
        self.unfollow_health();
    }

    pub(super) fn read_again(&mut self) {
        if let Some(run) = self.supervisor.as_ref().and_then(Supervisor::run) {
            self.settled(run);
        }
    }

    /// shoes of this run finished starting or reloading.
    pub(super) fn ended(&mut self, run: u64) {
        if self.ends.0 != run {
            self.ends = (run, 0);
            self.rejected = None;
        }
        self.ends.1 += 1;
        self.settled(run);
    }

    pub(super) fn settled(&mut self, run: u64) {
        let Some(supervisor) = &mut self.supervisor else {
            return;
        };
        if supervisor.run() != Some(run) {
            return;
        }
        self.starting = false;
        let ended = supervisor.on_settled(run);
        let waits = supervisor.waits();
        let runs = supervisor.accepted().cloned();
        let generation = supervisor.generation();
        // The words of another attempt are not about this outcome.
        let attempt = supervisor.attempts();
        let why = (self.rejected.as_ref().filter(|(of, _)| *of == attempt))
            .map(|(_, words)| format!("; shoes said: {words}"))
            .unwrap_or_default();
        // The delay history went with the generation before (B23).
        if generation.is_some() && generation != self.generation {
            self.generation = generation;
            self.applied += 1;
        }
        self.unread = matches!(ended, Err(SettleError::Controller(_)));
        // Why what was saved since was not sent: no outcome of an older
        // configuration is an answer to that.
        let saved_since = (self.wanted.as_ref()).is_some_and(|(_, made)| !made.is(&self.store.get()));
        let unsent = self.last_error.clone().filter(|e| {
            saved_since && matches!(e.code, "shoes.core" | "shoes.ndms" | "shoes.config")
        });
        match ended {
            Ok(Some(Reload::Applied) | None) => {}
            Ok(Some(Reload::Refused(e))) => {
                self.engine_problem(
                    "shoes.refused",
                    format_args!("shoes refused the configuration ({}, {}){why}", e.stage, e.kind),
                );
                self.wanted_failed();
            }
            Err(e @ SettleError::Restore { .. }) => {
                self.problem("shoes.refused", format_args!("{e}{why}"));
                self.wanted_failed();
            }
            Err(e @ SettleError::Controller(_)) => self.engine_problem("shoes.controller", e),
        }
        if !self.unread {
            self.answered = true;
            if !waits {
                self.sent.retain(|(sent, _)| Some(sent) == runs.as_ref());
                // Why the model failed, if it did, is with `failed`.
                self.last_error = unsent;
            }
            if let Some(runs) = &runs {
                self.tell_nodes(runs);
            }
            self.follow();
            self.sync_routes();
            if !waits && self.failed.is_none() {
                self.tidy_rule_cache();
            }
        }
        if std::mem::take(&mut self.dirty) {
            self.converge();
        }
    }

    pub(super) fn exited(&mut self, run: u64) {
        let why = self.last_words.take().map(|words| format!(": {words}")).unwrap_or_default();
        let Some(supervisor) = &mut self.supervisor else {
            return;
        };
        // Looked at before the restart: a clock set in between counts as set after
        // it, which costs one try at most.
        let at = Some((self.now)());
        let ended = supervisor.on_exited(run);
        let running = supervisor.id().is_some();
        if !matches!(ended, Ok(Exited::Expected)) {
            self.unread = false;
            self.unfollow();
        }
        match ended {
            Ok(Exited::Expected) => return,
            Ok(Exited::Restarted(status)) => {
                self.tried_at = at;
                self.starting = true;
                self.answered = false;
                self.engine_problem(
                    "shoes.exited",
                    format_args!("shoes exited ({status}) and was started again{why}"),
                );
            }
            Ok(Exited::ReloadGivenUp(status)) => {
                self.tried_at = at;
                self.starting = true;
                self.answered = false;
                self.engine_problem(
                    "shoes.exited",
                    format_args!("shoes exited ({status}) during a reload and runs the previous configuration{why}"),
                );
                self.wanted_failed();
            }
            Ok(Exited::Failed(status)) => {
                self.starting = false;
                self.dirty = false;
                self.answered = false;
                self.engine_problem(
                    "shoes.exited",
                    format_args!("shoes exited again ({status}) and stays stopped{why}"),
                );
                self.wanted_failed();
            }
            Err(e) => {
                self.tried_at = at;
                self.starting = running;
                self.answered = false;
                self.problem("shoes.exited", format_args!("{e}{why}"));
            }
        }
        // That nothing runs says more than why another model does not.
        if !running && let Some(failed) = &mut self.failed {
            failed.why = self.last_error.clone();
        }
        // The clock can have been set while shoes was failing.
        self.clock_set();
    }
}
