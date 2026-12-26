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
use awgm_proto::start::{self, bind, fail, serve};
use tokio::sync::{RwLock, oneshot};

use crate::api;
use crate::config::Secret;
use crate::data::SCHEMA;
use crate::engine::Engine;
use crate::firc::Firc;
use crate::log;
use crate::manager::{self, Msg, Setup, Shared};
use crate::publish;

const NAME: &str = "shoes";

/// The module from reading the environment to its end; the result is the exit
/// code (`MODULES.md` §4).
pub async fn run(
    get: impl Fn(&str) -> Option<String>,
    firc: Firc,
    now: impl Fn() -> (SystemTime, Instant) + Send + 'static,
    stop: impl Future<Output = ()>,
) -> u8 {
    let env = match Env::read(get) {
        Ok(env) => env,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let store = match awgm_store::load(env.data_file.clone(), SCHEMA, |w| log::warn(w)) {
        Ok(store) => store,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let secret = match secret() {
        Ok(secret) => secret,
        Err(e) => return fail(exit::CONFIG, format_args!("no random secret: {e}")),
    };
    let listener = match bind(&env.module_sock) {
        Ok(listener) => listener,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let core = Core::from_env(&env, NAME.parse().expect("a valid module name"));
    let shared = Arc::new(Mutex::new(Shared::default()));
    let engine = Arc::new(Engine::new(env.module_dir.join("bin/shoes")));
    let data_dir = env
        .data_file
        .parent()
        .map_or_else(PathBuf::new, Path::to_path_buf);
    let (tx, rx) = mpsc::channel();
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
        selecting: Arc::default(),
        firc,
        changes: Arc::clone(&changes),
    });
    let server = serve(listener, app);
    let code = tokio::select! {
        () = stop => exit::OK,
        code = lifecycle(&core, &tx) => code,
    };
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
/// the result is the exit code of what ended it.
async fn lifecycle(core: &Core, tx: &Sender<Msg>) -> u8 {
    let stopped = || fail(exit::CONFIG, "the manager stopped");
    let run = async {
        let mut events = start::connected(core).await?;
        let (done, converged) = oneshot::channel();
        if tx.send(Msg::Initial(done)).is_err() || converged.await.is_err() {
            return Err(stopped());
        }
        start::ready(core).await?;
        loop {
            let event = start::next(&mut events).await?;
            // The card names the server of each group.
            if matches!(event, CoreEvent::TunnelChanged { .. } | CoreEvent::TunnelDeleted { .. }) {
                publish::send(core, publish::CARD).await;
            }
            let msg = match event {
                CoreEvent::Connected { .. }
                | CoreEvent::TunnelChanged { .. }
                | CoreEvent::TunnelDeleted { .. } => Msg::Converge,
                CoreEvent::ClockSet {} => Msg::ClockSet,
                CoreEvent::IfaceChanged {
                    id,
                    hook: HookName::IfDestroyed,
                } => Msg::IfaceDestroyed(id),
                _ => continue,
            };
            tx.send(msg).map_err(|_| stopped())?;
        }
    };
    let Err(code): Result<Infallible, u8> = run.await;
    code
}

fn secret() -> std::io::Result<Secret> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(Secret::new(
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>(),
    ))
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;
