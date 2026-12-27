//! The `shoes` module of AWG Manager (BEHAVIOR.md).

use std::time::{Instant, SystemTime};

use awgm_mod_shoes::{Firc, run, uninstall};
use awgm_proto::start;

fn main() {
    let env = |k: &str| std::env::var(k).ok();
    let now = || (SystemTime::now(), Instant::now());
    start::main(uninstall(env), |env, stop| run(env, Firc::default(), now, stop))
}
