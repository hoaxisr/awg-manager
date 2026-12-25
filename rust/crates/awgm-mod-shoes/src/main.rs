//! The `shoes` module of AWG Manager (BEHAVIOR.md).

use std::time::{Instant, SystemTime};

use awgm_mod_shoes::{Firc, run, uninstall};
use awgm_proto::start;

fn main() {
    // The hook of the core: the module is stopped, this run only cleans up. It
    // has no handler of SIGTERM: the one the core sends when the time is up
    // ends it.
    if std::env::args().nth(1).as_deref() == Some("uninstall") {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a tokio runtime");
        let code = rt.block_on(uninstall(|k| std::env::var(k).ok()));
        std::process::exit(code.into());
    }
    let env = |k: &str| std::env::var(k).ok();
    let now = || (SystemTime::now(), Instant::now());
    start::main(|stop| run(env, Firc::default(), now, stop))
}
