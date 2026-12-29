//! When a subscription is downloaded by itself (P23, P55): one timer, set to
//! the source that is due first.

use std::convert::Infallible;
use std::future::{Future, pending};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::Notify;
use tokio::time::{Instant, sleep_until};

use crate::ntp::clock_was_set;

/// A source by the ids of its proxy and its own.
pub type Key = (String, String);

/// The clock of the router beside one that nobody sets.
pub type Clock = (SystemTime, std::time::Instant);

/// The last download of a source since the module started.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Attempt {
    pub at: Instant,
    pub clock: Clock,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Running,
    Done,
    Failed,
}

/// When a source with a download each `hours` is due; `None` is not before
/// something changes. `fetched_at` is the time in the file, `clock_set` whether
/// the router has set its clock since the module started.
pub fn due(hours: u32, fetched_at: Option<u64>, last: Option<&Attempt>, clock: Clock, clock_set: bool) -> Option<Instant> {
    let now = Instant::now();
    let period = Duration::from_secs(u64::from(hours) * 3600);
    if let Some(last) = last {
        // Before the clock was set there was no network either: one more try, as
        // shoes gets it (B69), also for what the user asked for.
        if last.outcome == Outcome::Failed && clock_was_set(last.clock, clock) {
            return Some(now);
        }
        return (hours > 0).then(|| last.at + period);
    }
    if hours == 0 {
        return None;
    }
    let Some(fetched_at) = fetched_at else {
        return Some(now);
    };
    let fetched_at = UNIX_EPOCH.checked_add(Duration::from_secs(fetched_at));
    match fetched_at.and_then(|at| clock.0.duration_since(at).ok()) {
        Some(passed) => Some(now + period.saturating_sub(passed)),
        // A clock that is behind the download is not set yet.
        None => clock_set.then_some(now),
    }
}

/// Calls `refresh` for the source of `next` when it is due, one at a time.
/// `next` is asked again after each and whenever `wake` is told.
pub async fn run<F: Future<Output = ()>>(
    wake: &Notify,
    next: impl Fn() -> Option<(Key, Instant)>,
    refresh: impl Fn(Key) -> F,
) -> Infallible {
    loop {
        let next = next();
        let timer = async {
            match next {
                Some((key, at)) => {
                    sleep_until(at).await;
                    key
                }
                None => pending().await,
            }
        };
        tokio::select! {
            () = wake.notified() => {}
            key = timer => refresh(key).await,
        }
    }
}
