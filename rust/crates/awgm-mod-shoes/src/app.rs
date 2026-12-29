//! The process of the module: start, events of the core, stop (B39).

use std::convert::Infallible;
use std::future::Future;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

use awgm_proto::core::Core;
use awgm_proto::env::Env;
use awgm_proto::events::{CoreEvent, HookName};
use awgm_proto::exit;
use awgm_proto::module::{Module, until};
use awgm_proto::start::{self, fail};
use tokio::sync::{RwLock, oneshot};

use crate::api;
use crate::config::Secret;
use crate::data;
use crate::engine::Engine;
use crate::firc::Firc;
use crate::manager::{self, Msg, Setup, Shared};

const NAME: &str = "shoes";

/// The module from reading the environment to its end; the result is the exit
/// code (`MODULES.md` §4).
pub async fn run(
    get: impl Fn(&str) -> Option<String>,
    firc: Firc,
    now: impl Fn() -> (SystemTime, Instant) + Send + 'static,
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
        firc: firc.clone(),
        now: Box::new(now),
        selecting: Arc::clone(&selecting),
    };
    if let Err(e) = manager::spawn(setup, tx.clone(), rx) {
        return fail(exit::CONFIG, e);
    }
    let changes = Arc::new(RwLock::new(()));
    let app = api::router(api::St {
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
        changes: Arc::clone(&changes),
    });
    let server = module.serve(app);
    let code = until(stop, lifecycle(&core, &tx)).await;
    // shoes is stopped before the module ends; the interface stays (B39).
    let (done, stopped) = oneshot::channel();
    let _ = tx.send(Msg::Shutdown(done));
    // No change begins from here on, and those that have are waited for (B66).
    // shoes stops meanwhile, so that none waits for its controller.
    let _ = tokio::join!(changes.write(), stopped);
    // No new connections; a request in flight does not hold the exit up.
    drop(server.close());
    code
}

/// The steps of `MODULES.md` §4 after the socket, then the events of the core;
/// only a failure ends it, with the exit code.
async fn lifecycle(core: &Core, tx: &Sender<Msg>) -> Result<Infallible, u8> {
    let stopped = || fail(exit::CONFIG, "the manager stopped");
    let mut events = start::connected(core).await?;
    let (done, converged) = oneshot::channel();
    if tx.send(Msg::Initial(done)).is_err() || converged.await.is_err() {
        return Err(stopped());
    }
    start::ready(core).await?;
    loop {
        let msg = match start::next(&mut events).await? {
            CoreEvent::Connected { .. } => Msg::Converge,
            CoreEvent::TunnelChanged { id } | CoreEvent::TunnelDeleted { id } => Msg::Tunnel(id),
            CoreEvent::ClockSet {} => Msg::ClockSet,
            CoreEvent::IfaceChanged {
                id,
                hook: HookName::IfDestroyed,
            } => Msg::IfaceDestroyed(id),
            _ => continue,
        };
        tx.send(msg).map_err(|_| stopped())?;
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

    use awgm_devkit::rig::{Rig, Running, mtime};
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
    use crate::firc::Firc;
    use crate::lists::Lists;
    use crate::process::Host;

    mod controller;
    mod harness;
    mod fixtures;
    mod lifecycle;
    mod right;
    mod reload;
    mod firc;
    mod cache;
    mod errors;
    mod follow;
    mod route_router;
    mod routes;
    mod ordering;
    mod model;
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
    mod proxy_api;
    mod proxy_errors;

    use controller::*;
    use fixtures::*;
    use harness::*;
    use ntp_router::*;
    use route_router::*;
}
