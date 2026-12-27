//! The one owner of shoes, of the TUN interface and of the routes. It works on
//! its own thread, because stopping and checking shoes block, and takes one
//! message at a time: events of the core, commands of the API, words of shoes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use awgm_proto::core::{Core, CoreError};
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::invalidate::invalidate;
use awgm_proto::log;
use awgm_proto::tunnel::TunnelId;
use awgm_store::StoreHandle;
use serde::Serialize;
use serde_json::json;
use tokio::runtime::Handle;
use tokio::sync::oneshot;

use crate::api::from_core;
use crate::config::{EngineConfig, GROUP_PREFIX, Secret};
use crate::controller::{Client, ControllerError, StreamCloser};
use crate::data::{
    Data, LIST_ROUTE_LIMIT, ListState, Model, OverLimit, Owned, RULE_CACHE_DIR, Unrouted,
};
use crate::engine::{Engine, EngineInfo};
use crate::firc::Firc;
use crate::lists::{self, Lists};
use crate::ntp;
use crate::process::{ConfigFile, Host, LaunchSpec};
use crate::rulelist;
use crate::supervise::{Applied, ApplyError, Exited, Reload, SettleError, Supervisor};
use crate::tun::{self, Iface};
use crate::uninstall::{known_routes, remove_routes};

pub use crate::card::{CARD, publish_change};

pub const MODEL: &str = "shoes.model";
pub const STATE: &str = "shoes.state";
/// The reason in every invalidation of the module.
pub const CHANGED: &str = "changed";

pub enum Msg {
    /// An event of the core or a change of the model.
    Converge,
    /// A tunnel changed or was deleted: a convergence, and its card (B70).
    Tunnel(TunnelId),
    /// The convergence of the start: answered when it is done.
    Initial(oneshot::Sender<()>),
    IfaceDestroyed(String),
    /// The router has set its clock, as it does every so often.
    ClockSet,
    Enable(Done),
    /// `fircd --release` ended.
    Released(io::Result<ExitStatus>),
    Disable(oneshot::Sender<Result<(), Fail>>),
    /// shoes could not download the list of this name.
    ListFailed {
        name: String,
        error: String,
    },
    /// shoes downloaded the list of this name and could not keep it on disk.
    ListNotKept {
        name: String,
        error: String,
    },
    /// What the lists of the shoes followed as `watch` hold now, or why they
    /// are not followed any more.
    Lists {
        watch: u64,
        told: Result<Lists, ControllerError>,
    },
    /// Set the routes while no shoes answers.
    Unserved,
    /// Write the next batch of routes.
    Routes,
    Settled(u64),
    Exited(u64),
    Shutdown(oneshot::Sender<()>),
}

/// Where the answer to a command goes.
type Done = oneshot::Sender<Result<(), Fail>>;

/// What is left to do once the state is where the API reads it.
type Answer = Box<dyn FnOnce()>;

fn answer(waiters: Vec<Done>, result: Result<(), Fail>) -> Answer {
    Box::new(move || {
        for done in waiters {
            let _ = done.send(result.clone());
        }
    })
}

/// What the API reads without waiting for the manager.
#[derive(Default)]
pub struct Shared {
    pub snapshot: Snapshot,
    /// The controller of the shoes that runs and has answered.
    pub client: Option<Arc<Client>>,
    /// `fircd --release` runs, with the lock of FIRC (B55).
    pub releasing: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub running: bool,
    /// shoes is on its way: from an enable that takes the right until shoes has
    /// answered, or will not. Without it a start that has no process yet looks
    /// like a shoes that does not run.
    pub starting: bool,
    pub ready: bool,
    /// Another one for each configuration shoes put to work, which begins
    /// without a delay history (B23), once the module has read of it.
    pub applied: u64,
    pub interface: Option<InterfaceState>,
    pub unavailable_tunnels: Vec<TunnelId>,
    pub last_error: Option<LastError>,
    /// Routes that are still to be added or removed.
    pub pending_routes: usize,
    pub rule_lists: Vec<ListState>,
    /// The lists that have no routes for the limit, so that their traffic goes
    /// past the tunnel (B62). Empty: none does for that reason.
    pub lists_over_limit: Vec<OverLimit>,
    /// Why the ranges of the lists are not followed.
    pub rule_lists_error: Option<Problem>,
    /// Why routes are missing or left over (B61), `null` while they are being
    /// written and when they are what they should be.
    pub routes_error: Option<Problem>,
    /// Why the lists are not, or not all, kept on disk (B56).
    pub rule_cache_error: Option<Problem>,
    /// Addresses of rules that get no route and go direct (B65).
    pub unrouted: Vec<Unrouted>,
    /// Destinations the router rejects while shoes does not take them (Q17).
    pub blocked: Vec<String>,
}

/// What does not work beside shoes, by a code the page has words for.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Problem {
    pub code: &'static str,
    pub message: String,
    /// The tag of the list it is about, when it is about one.
    pub list: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InterfaceState {
    pub id: String,
    pub kernel: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastError {
    pub code: &'static str,
    pub message: String,
    pub rule_list: Option<FailedList>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FailedList {
    pub tag: String,
    pub url: String,
    pub via: Option<TunnelId>,
}

pub fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().expect("nothing panics under this lock")
}

/// The lines and ends of shoes, passed to the manager.
struct ToManager(Sender<Msg>);

impl Host for ToManager {
    fn log(&self, line: &str) {
        log::info(line.strip_prefix("I ").unwrap_or(line));
        if let Some((name, error)) = rulelist::bootstrap_failure(line) {
            let (name, error) = (name.to_owned(), error.to_owned());
            let _ = self.0.send(Msg::ListFailed { name, error });
        }
        if let Some((name, error)) = rulelist::cache_failure(line) {
            let (name, error) = (name.to_owned(), error.to_owned());
            let _ = self.0.send(Msg::ListNotKept { name, error });
        }
    }

    fn settled(&self, run: u64) {
        let _ = self.0.send(Msg::Settled(run));
    }

    fn exited(&self, run: u64) {
        let _ = self.0.send(Msg::Exited(run));
    }
}

#[cfg(test)]
pub(crate) fn test_host(tx: Sender<Msg>) -> impl Host {
    ToManager(tx)
}

pub struct Manager {
    core: Core,
    store: StoreHandle<Data>,
    rt: Handle,
    host: Arc<ToManager>,
    shared: Arc<Mutex<Shared>>,
    engine: Arc<Engine>,
    run_dir: PathBuf,
    data_dir: PathBuf,
    secret: Secret,
    supervisor: Option<Supervisor<ToManager>>,
    /// The configuration last given to the supervisor, and its model.
    wanted: Option<(EngineConfig, Model)>,
    /// A configuration that failed: events do not send it again (B46).
    failed: Option<Failed>,
    /// A started shoes has not answered yet; a change waits for it.
    starting: bool,
    dirty: bool,
    answered: bool,
    /// The last read of the status failed: the next reason to converge reads
    /// it again (B45).
    unread: bool,
    /// The run and the generation that `applied` stands for.
    generation: Option<(u64, u64)>,
    applied: u64,
    /// The configuration shoes runs and those sent after it, each with the
    /// model it was made of.
    sent: Vec<(EngineConfig, Model)>,
    iface: Option<Iface>,
    configured: Option<String>,
    routes: Routes,
    /// The ranges of the lists, once shoes has reported them.
    lists: Option<Lists>,
    /// The stream that reports them, with its number.
    watch: Option<(u64, StreamCloser)>,
    watches: u64,
    /// A lost stream is opened once more at once: there was a reason to
    /// converge, or other lists, since the last time that was done.
    watch_again: bool,
    lists_error: Option<Problem>,
    /// The configuration for which the free space was last looked at, and why
    /// it is not enough for a cache.
    cache_space: Option<(EngineConfig, Option<String>)>,
    /// What shoes last could not keep.
    not_kept: Option<Problem>,
    list_states: Vec<ListState>,
    unrouted: Vec<Unrouted>,
    /// A disable was asked for and did not complete, whichever step failed:
    /// while the right is still ours, nothing starts shoes.
    disable_incomplete: bool,
    now: Box<dyn Fn() -> (SystemTime, Instant) + Send>,
    /// The clock of the router when shoes was last tried (B69).
    tried_at: Option<(SystemTime, Instant)>,
    /// The time servers are to be added: by an enable, at a start of the module
    /// that finds it unfinished, or because the last try had no answer (B68).
    ntp_due: bool,
    /// Why they are not, or not all, there.
    ntp_error: Option<LastError>,
    firc: Firc,
    /// `fircd --release` runs: the enables that wait for it. A disable empties
    /// the list and leaves the command running.
    releasing: Option<Vec<Done>>,
    unavailable: Vec<TunnelId>,
    /// What went wrong last, unless it is why `failed` did.
    last_error: Option<LastError>,
}

struct Failed {
    config: EngineConfig,
    model: Model,
    why: Option<LastError>,
}

/// The routes into the TUN, written a batch at a time so that commands are
/// answered between the batches.
#[derive(Default)]
struct Routes {
    wanted: BTreeSet<String>,
    /// Those this process added to the interface.
    added: BTreeSet<String>,
    /// Ones that can be there: recorded and not added by this process, or in a
    /// write that failed and may have been applied in part.
    doubtful: BTreeSet<String>,
    /// A removal failed: the rest of them wait for the next reason to
    /// converge, the additions do not.
    removal_failed: bool,
    /// Additions the router refused: they wait too, the others do not.
    refused: BTreeSet<String>,
    /// A [`Msg::Routes`] is on its way.
    queued: bool,
    error: Option<Problem>,
}

impl Routes {
    fn to_remove(&self) -> impl Iterator<Item = &String> {
        let there = self.added.union(&self.doubtful);
        there.filter(|r| !self.wanted.contains(*r))
    }

    fn to_add(&self) -> impl Iterator<Item = &String> {
        self.wanted.difference(&self.added)
    }

    /// The additions to write now.
    fn to_try(&self) -> impl Iterator<Item = &String> {
        self.to_add().filter(|r| !self.refused.contains(*r))
    }

    fn pending(&self) -> usize {
        self.to_remove().count() + self.to_add().count()
    }
}

pub struct Setup {
    pub core: Core,
    pub store: StoreHandle<Data>,
    pub shared: Arc<Mutex<Shared>>,
    pub engine: Arc<Engine>,
    pub run_dir: PathBuf,
    /// The directory of the data file.
    pub data_dir: PathBuf,
    pub secret: Secret,
    pub firc: Firc,
    pub now: Box<dyn Fn() -> (SystemTime, Instant) + Send>,
}

/// Starts the manager thread. It ends after [`Msg::Shutdown`].
pub fn spawn(setup: Setup, tx: Sender<Msg>, rx: Receiver<Msg>) -> std::io::Result<()> {
    // Not from 0: a page that was open all along would take the numbers of a
    // module started again for those it has seen.
    let applied = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    lock(&setup.shared).snapshot.applied = applied;
    let ntp_due = setup.store.get().owned.ntp_unfinished;
    let mut manager = Manager {
        core: setup.core,
        store: setup.store,
        rt: Handle::current(),
        host: Arc::new(ToManager(tx)),
        shared: setup.shared,
        engine: setup.engine,
        run_dir: setup.run_dir,
        data_dir: setup.data_dir,
        secret: setup.secret,
        supervisor: None,
        wanted: None,
        failed: None,
        starting: false,
        dirty: false,
        answered: false,
        unread: false,
        generation: None,
        applied,
        sent: Vec::new(),
        iface: None,
        configured: None,
        routes: Routes::default(),
        lists: None,
        watch: None,
        watches: 0,
        watch_again: false,
        lists_error: None,
        cache_space: None,
        not_kept: None,
        list_states: Vec::new(),
        unrouted: Vec::new(),
        disable_incomplete: false,
        now: setup.now,
        tried_at: None,
        ntp_due,
        ntp_error: None,
        firc: setup.firc,
        releasing: None,
        unavailable: Vec::new(),
        last_error: None,
    };
    std::thread::Builder::new()
        .name("shoes-manager".to_owned())
        .spawn(move || manager.run(rx))
        .map(drop)
}

impl Manager {
    fn run(&mut self, rx: Receiver<Msg>) {
        for msg in rx {
            let mut reply: Answer = Box::new(|| {});
            let mut command = false;
            let mut touched = None;
            match msg {
                Msg::Converge => self.converge(),
                Msg::Tunnel(id) => {
                    touched = Some(id);
                    self.converge();
                }
                Msg::Initial(done) => {
                    self.converge();
                    reply = Box::new(move || {
                        let _ = done.send(());
                    });
                }
                Msg::IfaceDestroyed(id) => self.iface_destroyed(&id),
                Msg::ClockSet => self.clock_set(),
                Msg::Enable(done) => {
                    reply = self.enable(done);
                    command = true;
                }
                Msg::Released(ended) => {
                    reply = self.released(ended);
                    command = true;
                }
                Msg::Disable(done) => {
                    let result = self.disable();
                    command = true;
                    reply = Box::new(move || drop(done.send(result)));
                }
                Msg::ListFailed { name, error } => self.list_failed(&name, &error),
                Msg::ListNotKept { name, error } => {
                    self.not_kept = Some(Problem {
                        code: "notSaved",
                        message: format!("the rule list {name} was not kept on disk: {error}"),
                        // The name the module wrote is a tag.
                        list: Some(name),
                    });
                }
                Msg::Lists { watch, told } => self.lists_told(watch, told),
                Msg::Unserved => {
                    if !self.answered {
                        self.sync_routes();
                    }
                }
                Msg::Routes => {
                    self.routes.queued = false;
                    self.route_step();
                }
                Msg::Settled(run) => self.settled(run),
                Msg::Exited(run) => self.exited(run),
                Msg::Shutdown(done) => {
                    self.stop_engine();
                    let _ = done.send(());
                    return;
                }
            }
            // The state is there before the answer to the command.
            self.show(command, touched);
            reply();
        }
    }

    fn block<T>(&self, work: impl Future<Output = T>) -> T {
        self.rt.block_on(work)
    }

    /// Puts the state where the API reads it and tells the panel of a change.
    fn show(&mut self, command: bool, touched: Option<TunnelId>) {
        let running = self.supervisor.as_ref().is_some_and(|s| s.id().is_some());
        // While shoes serves another model, why it does not have this one; while
        // it does not serve, why that is so. A model saved since has not failed.
        let model = &self.store.get().model;
        let failed = self.failed.as_ref().filter(|f| f.model == *model);
        let why = failed.and_then(|f| f.why.as_ref());
        let last_error = if self.answered {
            why.or(self.last_error.as_ref())
        } else {
            self.last_error.as_ref().or(why)
        };
        // What routing works without is said when there is nothing worse.
        let ready = running && self.answered;
        let last_error = last_error.or(self.ntp_error.as_ref().filter(|_| ready));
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
                .or_else(|| self.not_kept.clone()),
            unrouted: self.unrouted.clone(),
            blocked: self.blocked(ready),
        };
        let (changed, moved) = {
            let mut shared = lock(&self.shared);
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
            (changed, moved)
        };
        if changed || command {
            self.rt.block_on(invalidate(&self.core, STATE, CHANGED));
        }
        // Of a tunnel the card shows the name, and only while shoes serves.
        let named = touched.is_some_and(|id| ready && self.store.get().model.tunnels().contains(&id));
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

    fn problem(&mut self, code: &'static str, message: impl std::fmt::Display) {
        let error = LastError {
            code,
            message: message.to_string(),
            rule_list: None,
        };
        if self.last_error.as_ref() != Some(&error) {
            log::warn(format_args!("{code}: {}", error.message));
        }
        self.last_error = Some(error);
    }

    /// A failure of shoes: a list it could not download says more.
    fn engine_problem(&mut self, code: &'static str, message: impl std::fmt::Display) {
        if self
            .last_error
            .as_ref()
            .is_none_or(|e| e.code != "shoes.rule_list")
        {
            self.problem(code, message);
        }
    }

    /// The configuration last sent failed for the last error. A later one that
    /// did not come that far has its own reason, and stays unsent.
    fn wanted_failed(&mut self) {
        if self.failed.is_none()
            && let Some((config, model)) = self.wanted.clone()
        {
            let why = self.last_error.clone();
            self.failed = Some(Failed { config, model, why });
        }
    }

    /// Brings the system to what the right, the tunnels and the model give (B45).
    fn converge(&mut self) {
        match self.block(self.core.exclusive()) {
            Ok(state)
                if state
                    .holder
                    .as_ref()
                    .is_some_and(|h| h.to_string() == "shoes") =>
            {
                if !self.disable_incomplete {
                    self.engage();
                }
            }
            Ok(_) => {
                self.disable_incomplete = false;
                self.release();
            }
            Err(CoreError::Api { status, body }) => {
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

    fn clock_set(&mut self) {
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
        self.run_engine(iface);
        // Without a shoes that answers, the routes follow the model at once:
        // they reject (Q17). With one, when it has taken the configuration. A
        // message of its own: no answer waits for the writes.
        if !self.answered {
            let _ = self.host.0.send(Msg::Unserved);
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
        let tunnels = match self.block(self.core.tunnels()) {
            Ok(tunnels) => tunnels,
            Err(e) => return self.problem("shoes.core", e),
        };
        let links: BTreeMap<TunnelId, String> = tunnels
            .into_iter()
            .filter_map(|t| Some((t.id, t.link?.kernel)))
            .collect();
        let iface = match iface {
            Ok(iface) => iface,
            Err(e) => return self.problem("shoes.ndms", e),
        };
        let model = self.store.get().model.clone();
        self.unavailable = model
            .tunnels()
            .into_iter()
            .filter(|id| !links.contains_key(id))
            .collect();
        let config = match model.engine_config(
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
            // Another model can give the same configuration.
            f.model = model.clone();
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
                    self.follow_lists();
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
            && let Err(e) = write_choices(
                &ConfigFile::in_dir(&self.run_dir).selections(),
                &self.store.get().choices,
            )
        {
            return self.problem("shoes.config", e);
        }
        self.tried_at = Some((self.now)());
        match supervisor.apply(config.clone()) {
            Ok(applied) => {
                let waits = supervisor.waits();
                // The same configuration can be made of another model.
                self.sent.retain(|(sent, _)| *sent != config);
                self.sent.push((config.clone(), model.clone()));
                // What was said about another configuration is past.
                self.wanted = Some((config, model));
                self.failed = None;
                if applied != Applied::Unchanged {
                    self.not_kept = None;
                }
                match applied {
                    Applied::Started => {
                        // The stream ends with the shoes before.
                        self.unfollow_lists();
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
                        self.follow_lists();
                        self.sync_routes();
                    }
                }
            }
            Err(e) => {
                // A signal that was not delivered is sent again by the next try.
                let again = matches!(e, ApplyError::Signal(_));
                self.problem("shoes.config", e);
                let why = self.last_error.clone();
                self.failed = (!again).then_some(Failed { config, model, why });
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

    /// The interface, made and set up. It is remembered until the module
    /// removes it or the core tells that it was destroyed.
    fn interface(&mut self) -> Result<Iface, CoreError> {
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

    fn record(&self, change: impl FnOnce(&mut Owned) + Send + 'static) -> Result<(), CoreError> {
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

    /// The model that routes and lists follow: with a shoes that serves, the one
    /// of the configuration it runs. The wanted one is that only when shoes is
    /// known to have taken it (B45).
    fn model(&self) -> Model {
        let runs = self.supervisor.as_ref().and_then(Supervisor::accepted);
        let runs = runs.filter(|_| self.answered);
        match runs.and_then(|runs| self.sent.iter().find(|(sent, _)| sent == runs)) {
            Some((_, model)) => model.clone(),
            None => self.store.get().model.clone(),
        }
    }

    /// Follows the lists while the model routes by them (B59).
    fn follow_lists(&mut self) {
        self.watch_again = true;
        self.open_watch();
    }

    fn open_watch(&mut self) {
        if !self.model().routes_by_lists() {
            self.unfollow_lists();
            return;
        }
        let Some((config, _)) = &self.wanted else {
            return;
        };
        if self.watch.is_some() {
            return;
        }
        self.watches += 1;
        let watch = self.watches;
        let tx = self.host.0.clone();
        let client = Arc::new(Client::new(&config.controller));
        match lists::watch(client, move |told| {
            let _ = tx.send(Msg::Lists { watch, told });
        }) {
            Ok(closer) => self.watch = Some((watch, closer)),
            Err(e) => self.lists_lost("notOpened", e),
        }
    }

    fn unfollow_lists(&mut self) {
        if let Some((_, closer)) = self.watch.take() {
            closer.close();
        }
        self.lists_error = None;
    }

    fn lists_told(&mut self, watch: u64, told: Result<Lists, ControllerError>) {
        if self.watch.as_ref().is_none_or(|(w, _)| *w != watch) {
            return;
        }
        match told {
            Ok(lists) => {
                // Not for the same ones: a stream that ends each time after its
                // first answer would be opened on and on.
                self.watch_again |= self.lists.as_ref() != Some(&lists);
                self.lists = Some(lists);
                self.lists_error = None;
            }
            // A shoes that goes on gives no reason to converge: one more try is
            // made at once.
            Err(e) if std::mem::take(&mut self.watch_again) => {
                log::warn(format_args!("the rule lists are followed anew: {e}"));
                self.watch = None;
                self.open_watch();
            }
            // The next reason to converge follows them again.
            Err(e) => {
                self.watch = None;
                self.lists_lost("lost", e);
            }
        }
        self.sync_routes();
    }

    fn lists_lost(&mut self, code: &'static str, error: ControllerError) {
        let message = format!("the addresses of the rule lists are not followed: {error}");
        log::warn(&message);
        self.lists_error = Some(Problem {
            code,
            message,
            list: None,
        });
    }

    /// Routes follow the model and the lists (B51, B60).
    fn sync_routes(&mut self) {
        if self.iface.is_none() {
            return;
        }
        let model = self.model();
        // Without the lists their routes would be taken for unwanted, and what
        // they reject would go direct: until the lists are read, what is
        // recorded stays.
        let unread = model.routes_by_lists() && self.lists.is_none();
        let none = Lists::new();
        let (mut wanted, states, unrouted) = model.routes(self.lists.as_ref().unwrap_or(&none));
        if unread {
            wanted.extend(self.store.get().owned.routes.iter().cloned());
        }
        for list in &states {
            if list.over_limit && !self.list_states.contains(list) {
                log::warn(format_args!(
                    "the rule list {} has no routes: it needs {}, and all lists together have at \
                     most {LIST_ROUTE_LIMIT}. Its addresses go direct unless the connection \
                     enters the TUN for another reason",
                    list.tag, list.routes
                ));
            }
        }
        self.list_states = states;
        for entry in unrouted.iter().filter(|e| !self.unrouted.contains(e)) {
            log::warn(format_args!(
                "rule {}: {} of {} range(s) without a route, {}",
                entry.rule,
                entry.ranges.join(", "),
                entry.count,
                entry.reason
            ));
        }
        self.unrouted = unrouted;
        self.routes.wanted = wanted;
        self.routes.removal_failed = false;
        self.routes.refused.clear();
        self.routes.error = None;
        // Each route is recorded before it is asked for.
        let owned: BTreeSet<String> = self.store.get().owned.routes.iter().cloned().collect();
        if !self.routes.wanted.is_subset(&owned) {
            let all: Vec<String> = owned.union(&self.routes.wanted).cloned().collect();
            if let Err(e) = self.record(move |o| o.routes = all) {
                return self.routes_failed("notAdded", e);
            }
        }
        self.route_step();
    }

    /// Codes: `notAdded`, some addresses go direct; `notRemoved`, some that are
    /// not wanted still go into the TUN; `notRecorded`, the routes are right and
    /// the data file is not. The last one is kept: additions come after the
    /// removals and say more, and the record after both when all went well.
    fn routes_failed(&mut self, code: &'static str, error: CoreError) {
        log::warn(format_args!("routes, {code}: {error}"));
        self.routes.error = Some(Problem {
            code,
            message: error.to_string(),
            list: None,
        });
    }

    /// One write, removals before additions, and a message for the next.
    fn route_step(&mut self) {
        let Some(iface) = self.iface.clone() else {
            return;
        };
        let remove: Vec<String> = if self.routes.removal_failed {
            Vec::new()
        } else {
            let unwanted = self.routes.to_remove().take(tun::ROUTE_BATCH);
            unwanted.cloned().collect()
        };
        if remove.is_empty() {
            let add = self.routes.to_try().take(tun::ROUTE_BATCH);
            let add: Vec<String> = add.cloned().collect();
            // Any of them may be there from here on, whatever the answer.
            self.routes.doubtful.extend(add.iter().cloned());
            let mut refused = BTreeSet::new();
            if let Err(e) = self.block(tun::route(&self.core, &iface.id, &[], &add)) {
                // Without the indices nothing is known of any of them.
                let Some(indices) = tun::refused(&e) else {
                    return self.routes_failed("notAdded", e);
                };
                refused = indices;
                self.routes_failed("notAdded", e);
            }
            for (index, route) in add.into_iter().enumerate() {
                if refused.contains(&index) {
                    self.routes.refused.insert(route);
                } else {
                    self.routes.doubtful.remove(&route);
                    self.routes.added.insert(route);
                }
            }
        } else if let Err(e) = self.block(tun::route(&self.core, &iface.id, &remove, &[])) {
            self.routes.removal_failed = true;
            self.routes_failed("notRemoved", e);
        } else {
            for route in &remove {
                self.routes.added.remove(route);
                self.routes.doubtful.remove(route);
            }
        }
        let more = self.routes.to_try().next().is_some()
            || !self.routes.removal_failed && self.routes.to_remove().next().is_some();
        if more {
            if !std::mem::replace(&mut self.routes.queued, true) {
                let _ = self.host.0.send(Msg::Routes);
            }
            return;
        }
        if self.routes.pending() > 0 {
            return;
        }
        // A step that was on its way can write what failed in the meantime.
        self.routes.error = None;
        let kept: Vec<String> = self.routes.wanted.iter().cloned().collect();
        if self.store.get().owned.routes != kept
            && let Err(e) = self.record(move |o| o.routes = kept)
        {
            self.routes_failed("notRecorded", e);
        }
    }

    fn stop_engine(&mut self) {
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
        self.unfollow_lists();
    }

    /// Removes the routes and the interface.
    fn teardown(&mut self) -> Result<(), CoreError> {
        let found = self.block(tun::find(&self.core))?;
        let owned = self.store.get().owned.clone();
        // The recorded one too: the core's list can lag behind.
        let mut ids: BTreeSet<String> = found.into_iter().map(|i| i.id).collect();
        ids.extend(owned.tun.clone());
        for id in &ids {
            let recorded = match &owned.tun {
                Some(tun) if tun == id => owned.routes.as_slice(),
                _ => &[],
            };
            let all = self.block(known_routes(&self.core, id, recorded))?;
            let removed = remove_routes(&self.core, Some(&self.store), id, &all);
            self.block(removed)?;
        }
        for id in &ids {
            self.block(tun::delete(&self.core, id))?;
        }
        if owned.tun.is_some() || !owned.routes.is_empty() {
            self.record(|o| {
                o.tun = None;
                o.routes.clear();
            })?;
        }
        self.iface = None;
        self.configured = None;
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

    /// The right is not ours: no shoes and nothing of it in the system (B43).
    fn release(&mut self) {
        self.stop_engine();
        self.failed = None;
        match self.teardown() {
            // Why the last enable did not take the right stays to be read.
            Ok(()) => {
                self.last_error = self
                    .last_error
                    .take()
                    .filter(|e| e.code.starts_with("shoes.firc") || e.code == "shoes.not_ready");
            }
            Err(e) => self.problem("shoes.teardown_failed", e),
        }
        self.remove_time_servers();
    }

    /// Routing goes on whatever comes of it; what had no answer is done on the next
    /// reason to converge, what was refused by the next enable or start of the
    /// module.
    fn add_time_servers(&mut self) {
        let added = self.block(ntp::add(&self.core, &self.store));
        self.ntp_due = added.as_ref().is_err_and(ntp::unanswered);
        let error = added.err().map(|e| LastError {
            code: "shoes.ndms",
            message: format!("the time servers were not added: {e}"),
            rule_list: None,
        });
        if let Some(e) = &error
            && self.ntp_error != error
        {
            log::warn(&e.message);
        }
        self.ntp_error = error;
    }

    /// Without the right (B68). Routing is off whatever comes of it: what stays
    /// is recorded and removed on the next reason to converge.
    fn remove_time_servers(&mut self) {
        self.ntp_due = false;
        self.ntp_error = None;
        if let Err(e) = self.block(ntp::remove(&self.core, &self.store)) {
            log::warn(format_args!("the time servers were not removed: {e}"));
        }
    }

    /// B44, B55. The answer waits while `fircd --release` runs.
    fn enable(&mut self, done: Done) -> Answer {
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
        if let Some(waiters) = &mut self.releasing {
            waiters.push(done);
            return Box::new(|| {});
        }
        match self.block(self.core.exclusive()) {
            // Before the right is taken: with it the core holds the lock of
            // FIRC and the command would refuse.
            Ok(state) if state.holder.is_none() => {
                let tx = self.host.0.clone();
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
            Err(e) => return answer(vec![done], Err(from_core(e))),
        }
        let result = self.take_right();
        answer(vec![done], result)
    }

    fn released(&mut self, ended: io::Result<ExitStatus>) -> Answer {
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
            .map_err(from_core)?;
        self.failed = None;
        self.disable_incomplete = false;
        self.last_error = None;
        self.ntp_due = true;
        self.converge();
        Ok(())
    }

    fn disable(&mut self) -> Result<(), Fail> {
        // The command goes on: stopped halfway it would leave part of what it
        // removes. Its enables are answered now.
        if let Some(waiters) = &mut self.releasing {
            let fail = Fail::module(409, "shoes.enable_cancelled", "a disable came first");
            answer(std::mem::take(waiters), Err(fail))();
        }
        self.disable_incomplete = true;
        self.stop_engine();
        self.failed = None;
        if let Err(e) = self.teardown() {
            self.problem("shoes.teardown_failed", &e);
            return Err(Fail::module(502, "shoes.teardown_failed", e.to_string()));
        }
        self.last_error = None;
        if let Err(e) = self.block(self.core.exclusive_free()) {
            self.problem("shoes.right_not_freed", &e);
            return Err(from_core(e));
        }
        self.disable_incomplete = false;
        self.remove_time_servers();
        Ok(())
    }

    fn iface_destroyed(&mut self, id: &str) {
        if self.iface.as_ref().is_some_and(|i| i.id == id) {
            // Not one of ours when the module removed it: it has no `iface` then.
            self.stop_engine();
            self.iface = None;
            self.configured = None;
            self.routes = Routes {
                queued: self.routes.queued,
                ..Routes::default()
            };
            self.converge();
        }
    }

    fn list_failed(&mut self, name: &str, error: &str) {
        let model = self.store.get().model.clone();
        // The name the module wrote is a tag.
        let set = model.rule_sets.iter().find(|s| s.tag == name);
        let list = set.map(|s| FailedList {
            tag: s.tag.clone(),
            url: rulelist::shown_url(&s.url),
            via: s.via.clone(),
        });
        let mut error = error.to_owned();
        if let (Some(set), Some(list)) = (set, &list) {
            error = error.replace(&set.url, &list.url);
        }
        let name = list.as_ref().map_or("?", |l| l.tag.as_str());
        let via = list.as_ref().and_then(|l| l.via.as_ref());
        let mut advice = match via {
            None => "It can be downloaded through a tunnel".to_owned(),
            Some(_) => "Check the tunnel".to_owned(),
        };
        // shoes waits for the router to open the way into its TUN (B48). What
        // it still refuses then, a rejecting route keeps closed (Q17).
        if error.contains("the route to ")
            && (error.contains(" is refused") || error.contains("leads into shoes' own TUN"))
        {
            advice.push_str(
                ". The router refuses the way to the server: if a rule routes or blocks its \
                 address, put a direct rule with that address before it and enable again",
            );
        }
        if via.is_none() {
            advice.push_str(
                ". A list kept on disk (ruleCacheDir) needs no download at a start once a copy \
                 is there",
            );
        }
        let message = format!("the rule list {name} could not be downloaded: {error}. {advice}");
        self.problem("shoes.rule_list", message);
        if let Some(last) = &mut self.last_error {
            last.rule_list = list;
        }
    }

    fn read_again(&mut self) {
        if let Some(run) = self.supervisor.as_ref().and_then(Supervisor::run) {
            self.settled(run);
        }
    }

    fn settled(&mut self, run: u64) {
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
        // The delay history went with the generation before (B23).
        if generation.is_some() && generation != self.generation {
            self.generation = generation;
            self.applied += 1;
        }
        self.unread = matches!(ended, Err(SettleError::Controller(_)));
        // Why a model saved since was not sent: no outcome of an older one is
        // an answer to that.
        let saved_since =
            (self.wanted.as_ref()).is_some_and(|(_, model)| *model != self.store.get().model);
        let unsent = self.last_error.clone().filter(|e| {
            saved_since && matches!(e.code, "shoes.core" | "shoes.ndms" | "shoes.config")
        });
        match ended {
            Ok(Some(Reload::Applied) | None) => {}
            Ok(Some(Reload::Refused(e))) => {
                self.engine_problem(
                    "shoes.refused",
                    format_args!("shoes refused the configuration ({}, {})", e.stage, e.kind),
                );
                self.wanted_failed();
            }
            Err(e @ SettleError::Restore { .. }) => {
                self.problem("shoes.refused", e);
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
            self.follow_lists();
            self.sync_routes();
            if !waits && self.failed.is_none() {
                self.tidy_rule_cache();
            }
        }
        if std::mem::take(&mut self.dirty) {
            self.converge();
        }
    }

    /// shoes runs with the model: of the module's own directory the files of
    /// other lists go, and all that shoes put there when the model keeps no
    /// lists in it (B56).
    fn tidy_rule_cache(&self) {
        let model = self.model();
        let own = self.data_dir.join(RULE_CACHE_DIR);
        let used = model.cache_dir(&self.data_dir).ok().flatten();
        // A link to the module's directory is that directory.
        let real = |dir: &PathBuf| fs::canonicalize(dir).ok();
        let kept_here = used
            .as_ref()
            .is_some_and(|u| *u == own || real(u).is_some() && real(u) == real(&own));
        let done = if kept_here {
            rulelist::prune(&own, &model.rule_sets)
        } else {
            rulelist::clear(&own)
        };
        if let Err(e) = done {
            log::warn(format_args!("old rule lists were not removed: {e}"));
        }
    }

    fn exited(&mut self, run: u64) {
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
            self.unfollow_lists();
        }
        match ended {
            Ok(Exited::Expected) => return,
            Ok(Exited::Restarted(status)) => {
                self.tried_at = at;
                self.starting = true;
                self.answered = false;
                self.engine_problem(
                    "shoes.exited",
                    format_args!("shoes exited ({status}) and was started again"),
                );
            }
            Ok(Exited::ReloadGivenUp(status)) => {
                self.tried_at = at;
                self.starting = true;
                self.answered = false;
                self.engine_problem(
                    "shoes.exited",
                    format_args!("shoes exited ({status}) during a reload and runs the previous configuration"),
                );
                self.wanted_failed();
            }
            Ok(Exited::Failed(status)) => {
                self.starting = false;
                self.dirty = false;
                self.answered = false;
                self.engine_problem(
                    "shoes.exited",
                    format_args!("shoes exited again ({status}) and stays stopped"),
                );
                self.wanted_failed();
            }
            Err(e) => {
                self.tried_at = at;
                self.starting = running;
                self.answered = false;
                self.problem("shoes.exited", e);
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

/// The choices of the selectors in the form shoes reads at a start (B34), its
/// `src/control/store.rs`: mode 0600, members by their `via.` names.
fn write_choices(path: &Path, choices: &BTreeMap<String, TunnelId>) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    if choices.is_empty() {
        return Ok(());
    }
    let selected: BTreeMap<&str, String> = choices
        .iter()
        .map(|(group, tunnel)| (group.as_str(), format!("{GROUP_PREFIX}{tunnel}")))
        .collect();
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(
        json!({ "version": 1, "selected": selected })
            .to_string()
            .as_bytes(),
    )
}

/// The answer of a manager that is gone.
pub fn gone() -> Fail {
    Fail::common(Code::Unavailable, "the module is stopping")
}
