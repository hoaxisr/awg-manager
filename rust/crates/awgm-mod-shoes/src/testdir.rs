//! Stand-in shoes and recording host for the tests.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use crate::process::Host;

/// What a shoes process told its host, in order.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Line(String),
    Settled(u64),
    Exited(u64),
}

pub(crate) struct TestHost(Sender<Event>);

impl TestHost {
    pub(crate) fn new() -> (Arc<Self>, Receiver<Event>) {
        let (sender, receiver) = mpsc::channel();
        (Arc::new(Self(sender)), receiver)
    }
}

impl Host for TestHost {
    fn log(&self, line: &str) {
        let _ = self.0.send(Event::Line(line.to_owned()));
    }

    fn settled(&self, run: u64) {
        let _ = self.0.send(Event::Settled(run));
    }

    fn exited(&self, run: u64) {
        let _ = self.0.send(Event::Exited(run));
    }
}

/// A stand-in that reports its signals on stdout and runs until SIGTERM. It
/// never says that it is ready, so what it starts holds `--ready-fd` as well:
/// hence the short sleep.
pub(crate) const DAEMON: &str = "trap 'echo reloaded' HUP\n\
                                 trap '[ -z \"$S\" ] || kill $S; exit 0' TERM\n\
                                 echo ready\n\
                                 while :; do sleep 1 >/dev/null 2>&1 & S=$!; wait $S; kill $S 2>/dev/null; done";
