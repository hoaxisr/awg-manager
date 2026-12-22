//! The process of the module: start, events of the core, stop (B39).

use std::fmt::Display;
use std::future::Future;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

use awgm_proto::core::{Core, CoreError};
use awgm_proto::env::Env;
use awgm_proto::events::{CoreEvent, HookName};
use awgm_proto::exit;
use tokio::net::UnixListener;
use tokio::sync::oneshot;

use crate::api;
use crate::config::Secret;
use crate::data::SCHEMA;
use crate::log;
use crate::manager::{self, Msg, Setup, Shared};

const NAME: &str = "shoes";

/// The module from reading the environment to its end; the result is the exit
/// code (`MODULES.md` §4).
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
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
    let executable = env.module_dir.join("bin/shoes");
    let (tx, rx) = mpsc::channel();
    let setup = Setup {
        core: core.clone(),
        store: store.clone(),
        shared: Arc::clone(&shared),
        executable: executable.clone(),
        run_dir: env.run_dir.clone(),
        secret,
    };
    if let Err(e) = manager::spawn(setup, tx.clone(), rx) {
        return fail(exit::CONFIG, e);
    }
    let app = api::router(api::St {
        core: core.clone(),
        store,
        tx: tx.clone(),
        shared,
        executable,
        run_dir: env.run_dir.clone(),
        validating: Arc::default(),
    });
    let (down, down_rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let shutdown = async {
            let _ = down_rx.await;
        };
        if let Err(e) = axum::serve(listener, app)
            .with_graceful_shutdown(shutdown)
            .await
        {
            log::error(format_args!("module socket: {e}"));
        }
    });
    let code = tokio::select! {
        () = stop => exit::OK,
        code = lifecycle(&core, &tx) => code,
    };
    // shoes is stopped before the module ends; the interface stays (B39).
    let (done, stopped) = oneshot::channel();
    if tx.send(Msg::Shutdown(done)).is_ok() {
        let _ = stopped.await;
    }
    let _ = down.send(());
    // A panic of the server task is on stderr already. A test or a request in
    // flight must not hold the exit up.
    server.abort();
    code
}

fn fail(code: u8, error: impl Display) -> u8 {
    log::error(error);
    code
}

async fn lifecycle(core: &Core, tx: &Sender<Msg>) -> u8 {
    let mut events = match core.events().await {
        Ok(events) => events,
        Err(gone) => return fail(exit::CORE_GONE, gone),
    };
    loop {
        match events.next().await {
            Ok(CoreEvent::Connected { .. }) => break,
            Ok(_) => {}
            Err(gone) => return fail(exit::CORE_GONE, gone),
        }
    }
    let (done, converged) = oneshot::channel();
    if tx.send(Msg::Initial(done)).is_err() || converged.await.is_err() {
        return fail(exit::CONFIG, "the manager stopped");
    }
    if let Err(e) = core.ready().await {
        let code = match e {
            CoreError::Api { status: 409, .. } => exit::CONFIG,
            _ => exit::CORE_GONE,
        };
        return fail(code, format_args!("ready: {e}"));
    }
    log::info("ready");
    loop {
        let msg = match events.next().await {
            Ok(
                CoreEvent::Connected { .. }
                | CoreEvent::TunnelChanged { .. }
                | CoreEvent::TunnelDeleted { .. },
            ) => Msg::Converge,
            Ok(CoreEvent::IfaceChanged {
                id,
                hook: HookName::IfDestroyed,
            }) => Msg::IfaceDestroyed(id),
            Ok(_) => continue,
            Err(gone) => return fail(exit::CORE_GONE, gone),
        };
        if tx.send(msg).is_err() {
            return fail(exit::CONFIG, "the manager stopped");
        }
    }
}

fn secret() -> std::io::Result<Secret> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(Secret::new(
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>(),
    ))
}

/// The old socket file is removed, the new one is 0600.
fn bind(path: &Path) -> Result<UnixListener, String> {
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(error(e)),
        _ => {}
    }
    let listener = UnixListener::bind(path).map_err(error)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(error)?;
    Ok(listener)
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;
