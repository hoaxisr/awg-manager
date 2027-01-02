//! Reads the sites of the component «Автосписок» for its rule (B107).

use std::convert::Infallible;
use std::time::Duration;

use awgm_proto::core::CoreError;
use awgm_proto::invalidate::invalidate;
use awgm_proto::log;
use awgm_store::Changed;
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::api::St;
use crate::data::{AUTOLIST_LIMIT, Sites};
use crate::manager::{CHANGED, Msg, STATE, lock};

pub const SITES: &str = "autolist.sites";

/// How long a neighbour is waited for.
const BOUND: Duration = Duration::from_secs(10);

/// Reads at the start and at every word of [`St::autolist`]. What comes while one
/// is read or on its way into shoes is one more read: a burst of events does not
/// become a burst of reloads.
pub(crate) async fn follow(st: St) -> Infallible {
    loop {
        if st.store.get().model.autolist_rule().is_some() {
            read(&st).await;
            let (done, taken) = oneshot::channel();
            // Without a manager the module is stopping.
            let _ = st.tx.send(Msg::Taken(done));
            let _ = taken.await;
        }
        st.autolist.notified().await;
    }
}

/// Whatever goes wrong, the rule goes on with the sites it has.
async fn read(st: &St) {
    let answer = match timeout(BOUND, st.core.shared::<Sites>(SITES)).await {
        Ok(answer) => answer,
        Err(_) => return log::warn("the autolist did not answer in time"),
    };
    let absent = matches!(&answer, Err(CoreError::Api { status: 404, .. }));
    let changed = match answer {
        Ok(sites) => keep(st, sites).await,
        // Not installed, or installed and not running: no news of the sites.
        Err(CoreError::Api { status: 404 | 503, .. }) => false,
        // A word of serde can quote the answer, and sites are not for the journal.
        Err(CoreError::Transport(_)) => return log::warn("the autolist was not read: no answer, or not of the agreed form"),
        Err(e) => return log::warn(format_args!("the autolist was not read: {e}")),
    };
    let was = std::mem::replace(&mut lock(&st.shared).autolist_absent, absent);
    if changed || was != absent {
        invalidate(&st.core, STATE, CHANGED).await;
    }
}

/// Whether the sites are others than before. They go the way of a change of the
/// rules: shoes takes them without a restart.
async fn keep(st: &St, sites: Sites) -> bool {
    let (sites, none) = match sites.checked() {
        Ok(checked) => checked,
        Err(given) => {
            log::warn(format_args!("the autolist has {given} sites, more than {AUTOLIST_LIMIT}: not taken"));
            return false;
        }
    };
    if none > 0 {
        log::warn(format_args!("{none} entries of the autolist are not domains and are left out"));
    }
    let written = st.store.update(move |data| {
        // The rule can have gone while the sites were on their way.
        if data.model.autolist_rule().is_some() {
            data.autolist = sites;
        }
        Ok::<_, Infallible>(())
    });
    match written.await {
        Ok(Changed::Written) => {
            let _ = st.tx.send(Msg::Converge);
            true
        }
        Ok(Changed::Unchanged) => false,
        Err(e) => {
            log::warn(format_args!("the sites of the autolist were not written: {e}"));
            false
        }
    }
}
