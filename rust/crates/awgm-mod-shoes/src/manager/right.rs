//! The exclusion right: enable, disable and the release of FIRC.

use super::*;

impl Manager {
    /// The right is not ours: no shoes and nothing of it in the system (B43).
    pub(super) fn release(&mut self) {
        self.stop_engine();
        self.failed = None;
        match self.teardown() {
            // Why the last enable did not take the right stays to be read.
            Ok(()) => {
                self.last_error = self
                    .last_error
                    .take()
                    .filter(|e| e.code.starts_with("shoes.firc") || matches!(e.code, "shoes.not_ready" | "shoes.no_iptables"));
            }
            Err(e) => self.problem("shoes.teardown_failed", e),
        }
        self.remove_time_servers();
    }

    /// B44, B55. The answer waits while `fircd --release` runs.
    pub(super) fn enable(&mut self, done: Done) -> Answer {
        let why = match self.engine.detect() {
            Ok(EngineInfo::Ready { .. }) => None,
            Ok(other) => Some(format!("{other:?}")),
            Err(e) => Some(e.to_string()),
        };
        if let Some(why) = why {
            self.problem("shoes.not_ready", why);
            let fail = Fail::module(409, "shoes.not_ready", "shoes is not ready to run");
            return answer(vec![done], Err(fail));
        }
        if self.dns.redirect.is_missing_iptables() {
            let why = "there is no iptables: DNS of the router cannot be led to shoes";
            self.problem("shoes.no_iptables", why);
            return answer(vec![done], Err(Fail::module(409, "shoes.no_iptables", why)));
        }
        if let Some(waiters) = &mut self.releasing {
            waiters.push(done);
            return Box::new(|| {});
        }
        match self.block(self.core.exclusive()) {
            // Before the right is taken: with it the core holds the lock of
            // FIRC and the command would refuse.
            Ok(state) if state.holder.is_none() => {
                let tx = self.host.tx.clone();
                match self.firc.release(move |ended| {
                    let _ = tx.send(Msg::Released(ended));
                }) {
                    Ok(false) => {}
                    Ok(true) => {
                        self.releasing = Some(vec![done]);
                        self.last_error = None;
                        return Box::new(|| {});
                    }
                    Err(e) => return answer(vec![done], Err(self.not_released(Err(e)))),
                }
            }
            // Only the holder is answered with an error about the locks.
            Ok(_) | Err(CoreError::Api { .. }) => {}
            Err(e) => return answer(vec![done], Err(e.into())),
        }
        let result = self.take_right();
        answer(vec![done], result)
    }

    pub(super) fn released(&mut self, ended: io::Result<ExitStatus>) -> Answer {
        let waiters = self.releasing.take().unwrap_or_default();
        if waiters.is_empty() {
            log::info(format!("fircd --release ended after a disable: {ended:?}"));
            return Box::new(|| {});
        }
        let result = match ended {
            Ok(status) if status.success() => self.take_right(),
            ended => Err(self.not_released(ended)),
        };
        answer(waiters, result)
    }

    /// Why FIRC still has the traffic: the caller gets it, and the state keeps
    /// it unless it ends with FIRC, whose stop is no event (B49).
    fn not_released(&mut self, ended: io::Result<ExitStatus>) -> Fail {
        let (status, code, message) = match ended {
            Ok(exit) if exit.code() == Some(1) => (
                409,
                "shoes.firc_not_released",
                "FIRC was not released: fircd still runs, or not everything was removed. \
                 Enable can be repeated"
                    .to_owned(),
            ),
            Ok(exit) if exit.code() == Some(2) => (
                409,
                "shoes.firc_outdated",
                "FIRC has no --release command: update FIRC".to_owned(),
            ),
            Ok(exit) => (
                502,
                "shoes.firc_release_failed",
                match exit.signal() {
                    Some(signal) => format!("fircd --release was ended by signal {signal}"),
                    None => format!("fircd --release ended with {exit}"),
                },
            ),
            Err(e) => (
                502,
                "shoes.firc_release_failed",
                format!("fircd --release could not be run: {e}"),
            ),
        };
        if code == "shoes.firc_not_released" {
            log::warn(format_args!("{code}: {message}"));
        } else {
            self.problem(code, &message);
        }
        Fail::module(status, code, message)
    }

    fn take_right(&mut self) -> Result<(), Fail> {
        // The right is read live, and the rest of the state is shown when the
        // enable is over: in between this is the holder's.
        {
            let mut shared = lock(&self.shared);
            shared.snapshot.starting = true;
            shared.snapshot.last_error = None;
        }
        self.block(self.core.exclusive_take())
            .map_err(Fail::from)?;
        self.failed = None;
        self.disable_incomplete = false;
        self.last_error = None;
        self.ntp_due = true;
        self.dns.look_again();
        self.converge();
        Ok(())
    }

    pub(super) fn disable(&mut self) -> Result<(), Fail> {
        // The command goes on: stopped halfway it would leave part of what it
        // removes. Its enables are answered now.
        if let Some(waiters) = &mut self.releasing {
            let fail = Fail::module(409, "shoes.enable_cancelled", "a disable came first");
            answer(std::mem::take(waiters), Err(fail))();
        }
        self.disable_incomplete = true;
        // Rules that stay would lead every device to a shoes that is gone.
        if let Err(e) = self.clear_dns() {
            self.problem("shoes.teardown_failed", &e);
            return Err(Fail::module(502, "shoes.teardown_failed", e));
        }
        self.stop_engine();
        self.failed = None;
        if let Err(e) = self.teardown() {
            self.problem("shoes.teardown_failed", &e);
            return Err(Fail::module(502, "shoes.teardown_failed", e.to_string()));
        }
        self.last_error = None;
        if let Err(e) = self.block(self.core.exclusive_free()) {
            self.problem("shoes.right_not_freed", &e);
            return Err(e.into());
        }
        self.dns.held = false;
        self.disable_incomplete = false;
        self.remove_time_servers();
        Ok(())
    }
}
