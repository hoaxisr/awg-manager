//! The one owner of shoes, of the TUN interface and of the routes. It works on
//! its own thread, because stopping and checking shoes block, and takes one
//! message at a time: events of the core, commands of the API, words of shoes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use awgm_proto::card::Text;
use awgm_proto::core::{Core, CoreError};
use awgm_proto::error::Code;
use awgm_proto::events::Publish;
use awgm_proto::fail::Fail;
use awgm_proto::invalidate::invalidate;
use awgm_proto::log;
use awgm_proto::tunnel::TunnelId;
use awgm_store::StoreHandle;
use serde_json::json;
use tokio::runtime::Handle;
use tokio::sync::oneshot;

use crate::config::{EngineConfig, ProxyGroup, Secret, node_name};
use crate::controller::{Client, ControllerError};
use crate::data::{
    Beside, Data, Exit, LIST_ROUTE_LIMIT, ListState, Member, Model, OverLimit, Owned, ProxyModel,
    RULE_CACHE_DIR, TargetModel, Unrouted,
};
use crate::engine::{Engine, EngineInfo};
use crate::exits::Exits;
use crate::dnsproxy::serve::Shoes;
use crate::dnsredirect::Netfilter;
use crate::firc::Firc;
use crate::health::Health;
use crate::lists::{self, Lists};
use crate::ntp;
use crate::process::{ConfigFile, Host, LaunchSpec};
use crate::rulelist;
use crate::shared::entry::Entry;
use crate::redact::Hidden;
use crate::supervise::{Applied, ApplyError, Exited, Reload, SettleError, Supervisor};
use crate::tun::{self, Iface};
use crate::uninstall::{known_routes, remove_routes};

mod choices;
mod converge;
mod dns;
mod entry;
mod health;
mod host;
mod interface;
mod outcome;
mod policy;
mod right;
mod routing;
mod rule_lists;
mod show;
mod watch;

use choices::write_choices;
use dns::Dns;
use host::ToManager;
use policy::{Policy, beside};
use routing::Routes;
use watch::Watch;

#[cfg(test)]
pub(crate) use host::test_host;
pub(crate) use entry::CHECK_PORT;
#[cfg(test)]
pub(crate) use entry::free_port;

pub use crate::card::{CARD, publish_change};
pub use crate::snapshot::{FailedList, InterfaceState, LastError, Problem, Snapshot};

pub const MODEL: &str = "shoes.model";
pub const PROXIES: &str = "shoes.proxies";
pub const STATE: &str = "shoes.state";
pub const IFACES: &str = "shoes.ifaces";
/// The reason in every invalidation of the module.
pub const CHANGED: &str = "changed";

pub enum Msg {
    /// An event of the core or a change of the model.
    Converge,
    /// A tunnel changed or was deleted: a convergence, and its card (B70).
    Tunnel(TunnelId),
    /// The convergence of the start: answered when it is done.
    Initial(oneshot::Sender<()>),
    /// An interface of the router changed; `true`: it was destroyed.
    Iface(String, bool),
    /// The router has set its clock, as it does every so often.
    ClockSet,
    Enable(Done),
    /// `fircd --release` ended.
    Released(io::Result<ExitStatus>),
    Disable(oneshot::Sender<Result<(), Fail>>),
    /// What shoes said of its end, before [`Msg::Exited`].
    LastWords(String),
    /// Why shoes refused a reload, before the [`Msg::Settled`] of that attempt.
    Rejected(String),
    /// shoes could not download the list of this name.
    ListFailed {
        name: String,
        error: String,
    },
    /// What the lists of the shoes followed as `watch` hold now, or why they
    /// are not followed any more.
    Lists {
        watch: u64,
        told: Result<Lists, ControllerError>,
    },
    /// The same of what does not work in it.
    Health {
        watch: u64,
        told: Result<Health, ControllerError>,
    },
    /// Set the routes while no shoes answers.
    Unserved,
    /// Write the next batch of routes.
    Routes,
    /// Answered when no change is on its way into the shoes that runs (B103).
    Taken(oneshot::Sender<()>),
    Settled(u64),
    Exited(u64),
    /// A DNS query had no answer, for this is what shoes was.
    DnsUnserved(Shoes),
    /// Answered with whether no DNS rule may be left.
    Shutdown(oneshot::Sender<bool>),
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
    /// The names of the rules it runs, and of the rest.
    pub rules: Vec<Text>,
    /// `fircd --release` runs, with the lock of FIRC (B55).
    pub releasing: bool,
    /// What other modules read of shoes (B107).
    pub entry: Entry,
    /// The component «Автосписок» is not installed, as last asked.
    pub autolist_absent: bool,
}

pub fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().expect("nothing panics under this lock")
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
    /// The configuration last given to the supervisor, and what it was made of.
    wanted: Option<(EngineConfig, Made)>,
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
    /// data it was made of.
    sent: Vec<(EngineConfig, Made)>,
    iface: Option<Iface>,
    configured: Option<String>,
    routes: Routes,
    /// The ranges of the lists, once shoes has reported them.
    lists: Option<Lists>,
    /// The stream that reports them.
    watch: Watch,
    lists_error: Option<Problem>,
    /// The configuration for which the free space was last looked at, and why
    /// it is not enough for a cache.
    cache_space: Option<(EngineConfig, Option<String>)>,
    /// What shoes says does not work, and the stream that reports it.
    health: Health,
    health_watch: Watch,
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
    policy: Policy,
    dns: Dns,
    firc: Firc,
    /// `fircd --release` runs: the enables that wait for it. A disable empties
    /// the list and leaves the command running.
    releasing: Option<Vec<Done>>,
    unavailable: Vec<Exit>,
    /// What the person calls the tunnels and connections in use.
    names: BTreeMap<Exit, String>,
    /// Of the entry for checks (B107).
    check_port: u16,
    /// [`crate::exits::NET`].
    net: PathBuf,
    /// [`Setup::selecting`].
    selecting: Arc<tokio::sync::Mutex<()>>,
    /// Who waits for [`Msg::Taken`].
    taking: Vec<oneshot::Sender<()>>,
    /// What went wrong last, unless it is why `failed` did.
    last_error: Option<LastError>,
    /// Why the shoes that is ending ends, in its words (B104).
    last_words: Option<String>,
    /// The run whose [`Msg::Settled`] came last, and how many came of it: that of
    /// the start, then one for each attempt to reload.
    ends: (u64, u64),
    /// Why shoes refused a reload, with the number of that attempt in its run.
    rejected: Option<(u64, String)>,
}

struct Failed {
    config: EngineConfig,
    made: Made,
    why: Option<LastError>,
}

/// What of the data file a configuration is made of. The chosen node is not:
/// shoes is told it, it is not written.
#[derive(Clone, PartialEq)]
struct Made {
    model: Model,
    proxies: Vec<ProxyModel>,
    autolist: BTreeSet<String>,
}

impl Made {
    fn of(data: &Data) -> Made {
        let mut proxies = data.proxies.clone();
        for proxy in &mut proxies {
            proxy.chosen = None;
        }
        Made {
            model: data.model.clone(),
            proxies,
            autolist: data.autolist.clone(),
        }
    }

    /// Whether the data still says the same.
    fn is(&self, data: &Data) -> bool {
        *self == Made::of(data)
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
    pub netfilter: Netfilter,
    pub firc: Firc,
    pub net: PathBuf,
    pub now: Box<dyn Fn() -> (SystemTime, Instant) + Send>,
    /// One choice at a time, those of the API and of the manager.
    pub selecting: Arc<tokio::sync::Mutex<()>>,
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
    let dns = Dns::new(Handle::current(), setup.run_dir.clone(), setup.netfilter, tx.clone());
    let mut manager = Manager {
        core: setup.core,
        store: setup.store,
        rt: Handle::current(),
        host: Arc::new(ToManager::new(tx)),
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
        watch: Watch::default(),
        lists_error: None,
        cache_space: None,
        health: Health::default(),
        health_watch: Watch::default(),
        list_states: Vec::new(),
        unrouted: Vec::new(),
        disable_incomplete: false,
        now: setup.now,
        tried_at: None,
        ntp_due,
        ntp_error: None,
        policy: Policy::default(),
        dns,
        firc: setup.firc,
        releasing: None,
        unavailable: Vec::new(),
        names: BTreeMap::new(),
        check_port: CHECK_PORT,
        net: setup.net,
        selecting: setup.selecting,
        taking: Vec::new(),
        last_error: None,
        last_words: None,
        ends: (0, 0),
        rejected: None,
    };
    std::thread::Builder::new()
        .name("shoes-manager".to_owned())
        .spawn(move || manager.run(rx))
        .map(drop)
}

impl Manager {
    fn run(&mut self, rx: Receiver<Msg>) {
        self.drop_old_dns();
        for msg in rx {
            let mut reply: Answer = Box::new(|| {});
            let mut command = false;
            let mut touched = None;
            self.retry_dns(&msg);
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
                Msg::Iface(id, destroyed) => self.iface_changed(&id, destroyed),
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
                Msg::LastWords(words) => self.last_words = Some(words),
                Msg::Rejected(words) => self.rejected = Some((self.ends.1, words)),
                Msg::ListFailed { name, error } => self.list_failed(&name, &error),
                Msg::Lists { watch, told } => self.lists_told(watch, told),
                Msg::Health { watch, told } => self.health_told(watch, told),
                Msg::Unserved => {
                    if !self.answered {
                        self.sync_routes();
                    }
                }
                Msg::Routes => {
                    self.routes.queued = false;
                    self.route_step();
                }
                Msg::Taken(done) => self.taking.push(done),
                Msg::Settled(run) => self.ended(run),
                Msg::Exited(run) => self.exited(run),
                Msg::DnsUnserved(word) => self.dns_unserved(word),
                Msg::Shutdown(done) => {
                    self.stop_engine();
                    let _ = done.send(!self.dns.redirect.may_stand());
                    return;
                }
            }
            self.follow_dns();
            // The state is there before the answer to the command.
            self.show(command, touched);
            reply();
            if !self.supervisor.as_ref().is_some_and(Supervisor::waits) {
                for done in self.taking.drain(..) {
                    let _ = done.send(());
                }
            }
        }
    }

    fn block<T>(&self, work: impl Future<Output = T>) -> T {
        self.rt.block_on(work)
    }

    fn problem(&mut self, code: &'static str, message: impl std::fmt::Display) {
        let error = LastError {
            code,
            message: self.host.hide(&message.to_string()),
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
            && let Some((config, made)) = self.wanted.clone()
        {
            let why = self.last_error.clone();
            self.failed = Some(Failed { config, made, why });
        }
    }
}

/// The answer of a manager that is gone.
pub fn gone() -> Fail {
    Fail::common(Code::Unavailable, "the module is stopping")
}
