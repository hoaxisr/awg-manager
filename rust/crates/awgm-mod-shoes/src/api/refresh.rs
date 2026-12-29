//! Downloads of the subscriptions that are kept: asked for, or due (B79, B80).

use std::convert::Infallible;
use std::time::UNIX_EPOCH;

use awgm_proto::fetch::client::FetchClient;
use awgm_proto::invalidate::invalidate;
use awgm_store::Changed;
use axum::extract::Path;
use tokio::sync::Notify;
use tokio::time::Instant;

use super::model::{tell, write};
use super::preview::Preview;
use super::proxies::{answer, changed};
use super::sources::{not_a_subscription, source_in, source_of};
use super::*;
use crate::data::{ProxyModel, ProxyView, Seen, SourceSeen, Subscription, taken};
use crate::sub::{self, Attempt, Clock, Fetched, Key, Outcome, fetch};

/// What the module knows of downloads while it runs. None of it is on the disk
/// (P6), but for [`keep_times`].
pub struct Downloads {
    pub(super) client: FetchClient,
    now: Box<dyn Fn() -> Clock + Send + Sync>,
    wake: Notify,
    memory: Mutex<Memory>,
}

#[derive(Default)]
struct Memory {
    seen: Seen,
    attempts: BTreeMap<Key, Attempt>,
    clock_set: bool,
    preview: Option<Arc<Preview>>,
}

impl Downloads {
    pub fn new(client: FetchClient, now: impl Fn() -> Clock + Send + Sync + 'static) -> Downloads {
        Downloads { client, now: Box::new(now), wake: Notify::new(), memory: Mutex::default() }
    }

    fn memory(&self) -> std::sync::MutexGuard<'_, Memory> {
        self.memory.lock().expect("nothing panics under this lock")
    }

    pub(super) fn attempt(&self, outcome: Outcome) -> Attempt {
        Attempt { at: Instant::now(), clock: (self.now)(), outcome }
    }

    pub(super) fn seen(&self) -> Seen {
        self.memory().seen.clone()
    }

    /// The sources, their settings or the clock may be other ones.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    pub fn clock_set(&self) {
        self.memory().clock_set = true;
        self.wake();
    }

    /// The preview that is kept.
    pub(super) fn preview(&self) -> Option<Arc<Preview>> {
        self.memory().preview.clone()
    }

    pub(super) fn keep_preview(&self, preview: Arc<Preview>) {
        self.memory().preview = Some(preview);
    }

    /// The preview was saved as the source `key`: its download is the last one of
    /// the source, whatever another that still runs says.
    pub(super) fn saved(&self, key: Key, preview: &Preview) {
        let mut memory = self.memory();
        memory.seen.insert(key.clone(), preview.seen());
        memory.attempts.insert(key, preview.attempt);
        memory.preview.take_if(|kept| kept.id == preview.id);
    }

    fn begin(&self, key: &Key) -> Result<Attempt, Fail> {
        let attempt = self.attempt(Outcome::Running);
        let mut memory = self.memory();
        if memory.attempts.get(key).is_some_and(|last| last.outcome == Outcome::Running) {
            return Err(Fail::module(409, "shoes.sub_busy", "the subscription is being downloaded"));
        }
        memory.attempts.insert(key.clone(), attempt);
        Ok(attempt)
    }

    /// Notes what came of `attempt`, unless a preview was saved since.
    fn end(&self, key: &Key, attempt: Attempt, told: Result<SourceSeen, String>) {
        let mut memory = self.memory();
        if memory.attempts.get(key) != Some(&attempt) {
            return;
        }
        let outcome = if told.is_ok() { Outcome::Done } else { Outcome::Failed };
        memory.attempts.insert(key.clone(), Attempt { outcome, ..attempt });
        let seen = memory.seen.entry(key.clone()).or_default();
        match told {
            Ok(told) => *seen = told,
            Err(code) => seen.error = Some(code),
        }
    }

    fn next(&self, data: &Data) -> Option<(Key, Instant)> {
        let memory = self.memory();
        let clock = (self.now)();
        let sources = data.proxies.iter().flat_map(|p| p.sources.iter().map(|s| (&p.id, s)));
        sources
            .filter_map(|(proxy, source)| {
                let key = (proxy.clone(), source.id.clone());
                let of = source.subscription.as_ref()?;
                let last = memory.attempts.get(&key);
                let at = sub::due(of.refresh_hours, of.fetched_at, last, clock, memory.clock_set)?;
                Some((key, at))
            })
            .min_by_key(|(_, at)| *at)
    }
}

/// Unix seconds.
pub(super) fn unix(clock: Clock) -> u64 {
    clock.0.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// Downloads the source `key`. The file and shoes are touched only when its
/// servers are other ones than before.
async fn refresh(st: &St, key: &Key) -> Result<(), Fail> {
    let (proxy, sid) = key;
    let of = source_of(&st.store.get(), key)?.subscription.clone().ok_or_else(not_a_subscription)?;
    let attempt = st.downloads.begin(key)?;
    let done = download(st, key, of).await;
    let told = match &done {
        Ok((_, seen)) => Ok(seen.clone()),
        Err(Fail(_, body)) => Err(body.code.clone()),
    };
    st.downloads.end(key, attempt, told);
    match done {
        Ok((written, _)) => {
            let nodes = source_of(&st.store.get(), key).map_or(0, |source| source.nodes.len());
            log::info(format_args!("proxy {proxy}: source {sid} downloaded, nodes: {nodes}"));
            if written == Changed::Unchanged {
                invalidate(&st.core, manager::PROXIES, manager::CHANGED).await;
            }
            tell(st, manager::PROXIES, written).await;
            Ok(())
        }
        // The module stops: nobody is left to tell.
        Err(fail) if st.downloads.client.is_stopped() => Err(fail),
        Err(fail) => {
            log::warn(format_args!("proxy {proxy}: source {sid} was not downloaded: {}", fail.1.code));
            invalidate(&st.core, manager::PROXIES, manager::CHANGED).await;
            Err(fail)
        }
    }
}

async fn download(st: &St, key: &Key, of: Subscription) -> Result<(Changed, SourceSeen), Fail> {
    let Fetched { body, usage } = fetch(&st.downloads.client, &of).await?;
    let fetched_at = Some(unix((st.downloads.now)()));
    let seen = SourceSeen { error: None, usage, skipped: body.skipped, fetched_at };
    let (proxy, sid) = key.clone();
    let set = move |data: &mut Data| {
        let renew = |proxy: &mut ProxyModel| {
            let source = source_in(proxy, &sid)?;
            // One that asks for something else since keeps what it was saved with.
            let Some(now) = source.subscription.as_mut().filter(|now| now.request() == of.request()) else {
                return Ok(());
            };
            let nodes = taken(now, &body.entries)?;
            if nodes != source.nodes {
                (source.nodes, now.fetched_at) = (nodes, fetched_at);
                proxy.forget_gone();
            }
            Ok(())
        };
        changed(data, &proxy, renew).map(drop)
    };
    Ok((write(st, set).await?, seen))
}

pub(super) async fn post(
    State(st): State<St>,
    Path((id, sid)): Path<(String, String)>,
) -> Result<Json<ProxyView>, Fail> {
    whole(&st.clone(), async move {
        let key = (id, sid);
        refresh(&st, &key).await?;
        Ok(Json(answer(&st, &key.0)?))
    })
    .await
}

/// The downloads that are due, for as long as the module runs.
pub(crate) async fn schedule(st: St) -> Infallible {
    let next = || st.downloads.next(&st.store.get());
    let due = |key| {
        let (st, of) = (&st, st.clone());
        async move {
            // What came of it is in the state of the source.
            let _ = whole(st, async move { refresh(&of, &key).await }).await;
        }
    };
    sub::run(&st.downloads.wake, next, due).await
}

/// Writes when the subscriptions were last downloaded, for the next start. At
/// the end of the module and not at each download: one that changed nothing is
/// no reason to write flash.
pub(crate) async fn keep_times(st: &St) {
    let seen = st.downloads.seen();
    let set = move |data: &mut Data| {
        for ((proxy, sid), seen) in seen.into_iter().filter(|(_, seen)| seen.fetched_at.is_some()) {
            let sources = data.proxies.iter_mut().filter(|p| p.id == proxy).flat_map(|p| &mut p.sources);
            for of in sources.filter(|s| s.id == sid).filter_map(|s| s.subscription.as_mut()) {
                of.fetched_at = seen.fetched_at;
            }
        }
        Ok::<(), Infallible>(())
    };
    if let Err(e) = st.store.update(set).await {
        log::warn(format_args!("the times of the subscriptions were not written: {e:?}"));
    }
}
