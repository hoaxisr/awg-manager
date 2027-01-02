//! The process of the module: start, events of the core, stop (B39).

use std::convert::Infallible;
use std::future::Future;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

use awgm_proto::core::Events;
use awgm_proto::env::Env;
use awgm_proto::events::{CoreEvent, HookName};
use awgm_proto::exit;
use awgm_proto::fetch::client::FetchClient;
use awgm_proto::module::{Module, until};
use awgm_proto::start::{self, fail};
use tokio::sync::{Notify, RwLock, oneshot, watch};

use crate::api;
use crate::autolist;
use crate::config::Secret;
use crate::data;
use crate::dnsredirect::Netfilter;
use crate::engine::Engine;
use crate::firc::Firc;
use crate::manager::{self, Msg, Setup, Shared};
use crate::uninstall::LEFT;

const NAME: &str = "shoes";

/// The module from reading the environment to its end; the result is the exit
/// code (`MODULES.md` §4).
pub async fn run(
    get: impl Fn(&str) -> Option<String>,
    firc: Firc,
    netfilter: Netfilter,
    net: PathBuf,
    now: impl Fn() -> (SystemTime, Instant) + Send + Sync + 'static,
    stop: impl Future<Output = ()>,
) -> u8 {
    let load = |env: &Env| -> Result<_, String> {
        let store = data::open(env.data_file.clone())
            .map_err(|e| e.to_string())?;
        let secret = secret().map_err(|e| format!("no random secret: {e}"))?;
        Ok((store, secret))
    };
    let (module, (store, secret)) = match Module::open(NAME, get, load) {
        Ok(opened) => opened,
        Err(code) => return code,
    };
    let (env, core) = (module.env.clone(), module.core.clone());
    let shared = Arc::new(Mutex::new(Shared::default()));
    let engine = Arc::new(Engine::new(env.module_dir.join("bin/shoes")));
    let data_dir = env
        .data_file
        .parent()
        .map_or_else(PathBuf::new, Path::to_path_buf);
    let now = Arc::new(now);
    let clock = Arc::clone(&now);
    let (stopping, stopped) = watch::channel(false);
    let fetch = FetchClient::new(env.fetch.clone(), Some(stopped));
    let (tx, rx) = mpsc::channel();
    let selecting = Arc::<tokio::sync::Mutex<()>>::default();
    let setup = Setup {
        core: core.clone(),
        store: store.clone(),
        shared: Arc::clone(&shared),
        engine: Arc::clone(&engine),
        run_dir: env.run_dir.clone(),
        data_dir: data_dir.clone(),
        secret,
        netfilter,
        firc: firc.clone(),
        net: net.clone(),
        now: Box::new(move || clock()),
        selecting: Arc::clone(&selecting),
    };
    if let Err(e) = manager::spawn(setup, tx.clone(), rx) {
        return fail(exit::CONFIG, e);
    }
    let changes = Arc::new(RwLock::new(()));
    let st = api::St {
        core: core.clone(),
        store,
        tx: tx.clone(),
        shared,
        engine,
        run_dir: env.run_dir.clone(),
        data_dir,
        validating: Arc::default(),
        selecting,
        firc,
        net: net.into(),
        changes: Arc::clone(&changes),
        downloads: Arc::new(api::Downloads::new(fetch, move || now())),
        autolist: Arc::new(Notify::new()),
    };
    let server = module.serve(api::router(st.clone()));
    let code = until(stop, lifecycle(&st)).await;
    // A download ends here, so that no change waits for one.
    let _ = stopping.send(true);
    // shoes is stopped before the module ends; the interface stays (B39).
    let (done, stopped) = oneshot::channel();
    let _ = tx.send(Msg::Shutdown(done));
    // No change begins from here on, and those that have are waited for (B66).
    // shoes stops meanwhile, so that none waits for its controller.
    let (_, clean) = tokio::join!(changes.write(), stopped);
    api::keep_times(&st).await;
    // No new connections; a request in flight does not hold the exit up.
    drop(server.close());
    // DNS rules that stay lead nowhere now: with another code than 0 the core
    // calls `bin release` (`MODULES.md` §4).
    if code == exit::OK && clean == Ok(false) { LEFT } else { code }
}

fn stopped() -> u8 {
    fail(exit::CONFIG, "the manager stopped")
}

/// The steps of `MODULES.md` §4 after the socket, then the events of the core;
/// only a failure ends it, with the exit code.
async fn lifecycle(st: &api::St) -> Result<Infallible, u8> {
    let (core, tx) = (&st.core, &st.tx);
    let mut events = start::connected(core).await?;
    let (done, converged) = oneshot::channel();
    if tx.send(Msg::Initial(done)).is_err() || converged.await.is_err() {
        return Err(stopped());
    }
    start::ready(core).await?;
    tokio::select! {
        ended = follow(st, &mut events) => ended,
        never = api::schedule(st.clone()) => match never {},
        never = autolist::follow(st.clone()) => match never {},
    }
}

/// The events of the core, for as long as there are any.
async fn follow(st: &api::St, events: &mut Events) -> Result<Infallible, u8> {
    loop {
        let msg = match start::next(events).await? {
            CoreEvent::Connected { .. } => {
                // The clock can have been set with nobody to tell it.
                st.downloads.wake();
                st.autolist.notify_one();
                Msg::Converge
            }
            CoreEvent::SharedChanged { key } if key == autolist::SITES => {
                st.autolist.notify_one();
                // The sites are read when nothing is on its way into shoes, and
                // what became of that may still be unread.
                Msg::Converge
            }
            CoreEvent::TunnelChanged { id } | CoreEvent::TunnelDeleted { id } => Msg::Tunnel(id),
            CoreEvent::ClockSet {} => {
                st.downloads.clock_set();
                Msg::ClockSet
            }
            CoreEvent::IfaceChanged { id, hook } => Msg::Iface(id, hook == HookName::IfDestroyed),
            _ => continue,
        };
        st.tx.send(msg).map_err(|_| stopped())?;
    }
}

fn secret() -> std::io::Result<Secret> {
    random_hex(16).map(Secret::new)
}

/// `bytes` random bytes as hex.
pub(crate) fn random_hex(bytes: usize) -> std::io::Result<String> {
    let mut random = vec![0; bytes];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    Ok(random.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    //! The module against a fake core, a stand-in shoes and its fake controller.

    use std::io::{BufRead, BufReader, Read, Write};
    use std::ops::Deref;
    use std::os::unix::net::{UnixListener as StdListener, UnixStream};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant, UNIX_EPOCH};

    use std::pin::Pin;

    use awgm_devkit::rig::{Rig, Running, Stop, Vars, mtime};
    use awgm_devkit::wired::{foreign_core, refuses_bad_data, wired};
    use awgm_devkit::{LIMIT, TmpDir, within};
    use awgm_proto::events::{CoreEvent, HookName};
    use awgm_proto::manifest::{Capability, Manifest, stamp};
    use awgm_proto::testkit::{FakeCore, Recorded};
    use awgm_proto::{HEADER_CORE_VERSION, VERSION};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use tokio::sync::mpsc;

    use super::*;
    use crate::controller::ControllerError;
    use crate::data::{ListRanges, Net, SCHEMA};
    use crate::dnsredirect::stand_in::{Calls, iptables, netfilter};
    use crate::firc::Firc;
    use crate::lists::Lists;
    use crate::process::Host;

    mod controller;
    mod dns;
    mod harness;
    mod fixtures;
    mod last_words;
    mod lifecycle;
    mod right;
    mod reload;
    mod restored;
    mod firc;
    mod cache;
    mod errors;
    mod follow;
    mod health;
    mod route_router;
    mod router_dns;
    mod router_ifaces;
    mod routes;
    mod ordering;
    mod model;
    mod rule_match;
    mod iface;
    mod choices;
    mod proxies;
    mod proxy_nodes;
    mod changes;
    mod uninstall;
    mod ntp_router;
    mod ntp;
    mod ntp_failures;
    mod clock;
    mod card;
    mod hidden;
    mod proxy_rig;
    mod proxy_api;
    mod order;
    mod proxy_errors;
    mod panel;
    mod downloads;
    mod preview;
    mod policy;
    mod schedule;
    mod shared;
    mod traffic;
    mod autolist;
    mod entry;
    mod close;

    use controller::*;
    use fixtures::*;
    use harness::*;
    use ntp_router::*;
    use proxy_rig::*;
    use route_router::*;
}
