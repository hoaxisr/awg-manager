//! When subscriptions are downloaded, on a clock that the tests move.

use std::cell::{Cell, RefCell};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::Notify;
use tokio::time::{Instant, sleep, timeout};

use super::{Attempt, Clock, Key, Outcome, due, run};

const HOUR: u64 = 3600;
const NOW: u64 = 1_800_000_000;

fn wall(unix: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(unix)
}

fn hours(n: u64) -> Duration {
    Duration::from_secs(n * HOUR)
}

/// A source as the module keeps it, and what its server says.
struct Source {
    period: Cell<u32>,
    answers: bool,
    last: RefCell<Option<Attempt>>,
    begun: RefCell<Vec<Duration>>,
}

impl Source {
    fn each(period: u32, answers: bool) -> Source {
        let (last, begun) = (RefCell::default(), RefCell::default());
        Source { period: Cell::new(period), answers, last, begun }
    }
}

/// Runs the schedule of `sources` for `length`; a download takes a minute.
/// The source `n` has the id `n`.
async fn follow(sources: &[&Source], wake: &Notify, length: Duration) {
    let (start, clock) = (Instant::now(), (wall(NOW), std::time::Instant::now()));
    let next = || {
        let of = |(n, source): (usize, &&Source)| {
            let at = due(source.period.get(), None, source.last.borrow().as_ref(), clock, false)?;
            Some(((String::new(), n.to_string()), at))
        };
        sources.iter().enumerate().filter_map(of).min_by_key(|(_, at)| *at)
    };
    let refresh = |(_, n): Key| async move {
        let source = sources[n.parse::<usize>().expect("a number")];
        source.begun.borrow_mut().push(start.elapsed());
        let at = Instant::now();
        sleep(Duration::from_secs(60)).await;
        let outcome = if source.answers { Outcome::Done } else { Outcome::Failed };
        *source.last.borrow_mut() = Some(Attempt { at, clock, outcome });
    };
    let _ = timeout(length, run(wake, next, refresh)).await;
}

// B81: once a period, whether the last one was answered or not.
// Mutation: a failed one is due at once: red.
#[tokio::test(start_paused = true)]
async fn b81_a_failure_waits_for_the_next_period() {
    for answers in [true, false] {
        let source = Source::each(24, answers);
        follow(&[&source], &Notify::new(), hours(60)).await;
        assert_eq!(*source.begun.borrow(), [hours(0), hours(24), hours(48)], "{answers}");
    }
}

// B81: one at a time, each by its own period; 0 is never.
#[tokio::test(start_paused = true)]
async fn b81_each_source_has_its_period() {
    let (often, seldom, never) = (Source::each(2, true), Source::each(5, true), Source::each(0, true));
    follow(&[&never, &seldom, &often], &Notify::new(), hours(6)).await;
    let minute = Duration::from_secs(60);
    assert_eq!(*seldom.begun.borrow(), [hours(0), hours(5)]);
    assert_eq!(*often.begun.borrow(), [minute, hours(2) + minute, hours(4) + minute]);
    assert!(never.begun.borrow().is_empty());
}

// B81: another period counts at once and from the last download.
// Mutation: `wake` not listened to: red.
#[tokio::test(start_paused = true)]
async fn b81_another_period_moves_the_timer() {
    let (source, wake) = (Source::each(24, true), Notify::new());
    let edit = async {
        sleep(hours(3)).await;
        source.period.set(4);
        wake.notify_one();
        sleep(hours(3)).await;
        source.period.set(0);
        wake.notify_one();
    };
    let sources = [&source];
    tokio::join!(follow(&sources, &wake, hours(30)), edit);
    assert_eq!(*source.begun.borrow(), [hours(0), hours(4)]);
}

// B81: after a start the time in the file counts, by a clock that can be true.
#[tokio::test(start_paused = true)]
async fn b81_the_time_in_the_file_counts_after_a_start() {
    let now = Instant::now();
    let clock: Clock = (wall(NOW), std::time::Instant::now());
    let ago = |hours: u64| Some(NOW - hours * HOUR);
    for (period, fetched_at, clock_set, want) in [
        (24, None, false, Some(now)),
        (24, ago(1), false, Some(now + hours(23))),
        (24, ago(24), false, Some(now)),
        (24, ago(1000), false, Some(now)),
        (24, Some(NOW), false, Some(now + hours(24))),
        // The clock is behind the download: not set yet, or set and right.
        (24, Some(NOW + 1), false, None),
        (24, Some(NOW + 1), true, Some(now)),
        (24, Some(u64::MAX), true, Some(now)),
        (0, None, true, None),
        (0, ago(1000), true, None),
    ] {
        assert_eq!(due(period, fetched_at, None, clock, clock_set), want, "{period} {fetched_at:?} {clock_set}");
    }
}

// B81: a download that failed before the clock was set has one more try, also one
// that only the user asks for; one that was answered has none.
#[tokio::test(start_paused = true)]
async fn b81_a_set_clock_gives_a_failed_one_a_try() {
    let (now, booted) = (Instant::now(), std::time::Instant::now());
    let last = |outcome| Attempt { at: now, clock: (wall(50), booted), outcome };
    let set = (wall(NOW), booted);
    for period in [0, 24] {
        let at = |outcome, clock| due(period, None, Some(&last(outcome)), clock, true);
        let later = (period > 0).then(|| now + hours(24));
        assert_eq!(at(Outcome::Failed, set), Some(now));
        assert_eq!(at(Outcome::Done, set), later);
        assert_eq!(at(Outcome::Failed, (wall(60), booted)), later);
    }
}
