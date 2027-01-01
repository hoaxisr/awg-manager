//! The interface in the access policies of the router follows the model (B99).

use super::*;
use crate::policy;

/// What of the router's policies the module keeps in memory.
#[derive(Default)]
pub(super) struct Policy {
    /// The interface that is known to have nothing of a policy.
    clean: Option<String>,
    /// Why the router does not have what the model wants.
    pub(super) error: Option<LastError>,
}

impl Manager {
    /// A reason to converge looks at the router while the switch is on, and once
    /// after that.
    pub(super) fn follow_policy(&mut self, id: &str) {
        let wanted = self.store.get().model.policy.enabled;
        if !wanted && self.policy.clean.as_deref() == Some(id) {
            return;
        }
        let done = if wanted {
            self.block(policy::set(&self.core, id))
        } else {
            self.block(policy::unset(&self.core, id))
        };
        self.policy = Policy {
            clean: (!wanted && done.is_ok()).then(|| id.to_owned()),
            error: beside(&self.policy.error, "shoes.policy_failed", "the access policies were not set up", done),
        };
    }
}

/// What failed beside shoes, which runs on. Said in the journal once.
pub(super) fn beside(
    before: &Option<LastError>,
    code: &'static str,
    what: &str,
    done: Result<(), CoreError>,
) -> Option<LastError> {
    let message = format!("{what}: {}", done.err()?);
    let error = Some(LastError { code, message, rule_list: None });
    if let Some(e) = error.as_ref().filter(|_| *before != error) {
        log::warn(&e.message);
    }
    error
}
