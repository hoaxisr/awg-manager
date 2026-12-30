//! The `shoes` module of AWG Manager (BEHAVIOR.md).

use std::time::{Instant, SystemTime};

use awgm_mod_shoes::{Firc, NET, Netfilter, release, run, uninstall};
use awgm_proto::start;

fn main() {
    let env = |k: &str| std::env::var(k).ok();
    let now = || (SystemTime::now(), Instant::now());
    start::main(uninstall(env, Netfilter::default()), |env, stop| async move {
        // `bin release`, the word of `release` in the manifest.
        if std::env::args().nth(1).as_deref() == Some("release") {
            return release(Netfilter::default()).await;
        }
        run(env, Firc::default(), Netfilter::default(), NET.into(), now, stop).await
    })
}
