//! Каркас `file` и `phobos-package`: запрос — из stdin, причина отказа — строкой в stderr, итог — кодом.

use std::io::Read;
use std::process::ExitCode;

use tokio::signal::unix::{Signal, SignalKind, signal};

use crate::module::{Fail, io_fail};
use crate::request::{MAX_STDIN, sanitize_line};

/// `run` получает SIGTERM: чем кончить прерванное, знает подкоманда.
pub(crate) fn cmd<J>(name: &str, args: &[String], parse: impl FnOnce(&[u8]) -> Result<J, Fail>, run: impl AsyncFnOnce(J, Signal) -> Result<(), Fail>) -> ExitCode {
    match start(name, args, parse, run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            crate::complain(sanitize_line(&e.to_string()));
            ExitCode::from(e.code())
        }
    }
}

fn start<J>(name: &str, args: &[String], parse: impl FnOnce(&[u8]) -> Result<J, Fail>, run: impl AsyncFnOnce(J, Signal) -> Result<(), Fail>) -> Result<(), Fail> {
    if !args.is_empty() {
        return Err(Fail::Usage(format!("usage: awgm-fetch {name} < запрос.json")));
    }
    let mut input = Vec::new();
    std::io::stdin().lock().take(MAX_STDIN + 1).read_to_end(&mut input).map_err(|e| io_fail("stdin", e))?;
    if input.len() as u64 > MAX_STDIN {
        return Err(Fail::Usage("запрос больше предела".into()));
    }
    let job = parse(&input)?;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| io_fail("runtime", e))?;
    let r = rt.block_on(async {
        let term = signal(SignalKind::terminate()).map_err(|e| io_fail("SIGTERM", e))?;
        run(job, term).await
    });
    // Drop рантайма ждал бы getaddrinfo дольше срока соединения.
    rt.shutdown_background();
    r
}
