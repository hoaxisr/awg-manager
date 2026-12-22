//! Temporary directory, stand-in shoes and recording host for the tests.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{SystemTime, UNIX_EPOCH};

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

pub(crate) struct TestDir {
    path: PathBuf,
}

impl TestDir {
    pub(crate) fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nonce = NEXT.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("the clock is past the epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "awgm-mod-shoes-{label}-{}-{nanos}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("the temporary directory is created");
        Self { path }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path.join(name);
        fs::write(&path, bytes).expect("the file is written");
        path
    }

    /// An executable `/bin/sh` script standing in for the shoes binary.
    ///
    /// A shell writes the file: were this process to hold it open for writing,
    /// a child forked by another test thread at that moment would inherit the
    /// descriptor, and running the script would fail with ETXTBSY.
    pub(crate) fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.path.join(name);
        let mut writer = Command::new("/bin/sh")
            .arg("-c")
            .arg("cat > \"$0\" && chmod 755 \"$0\"")
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .expect("the shell starts");
        writer
            .stdin
            .take()
            .expect("stdin is piped")
            .write_all(format!("#!/bin/sh\n{body}\n").as_bytes())
            .expect("the script is written");
        assert!(writer.wait().expect("the shell exits").success());
        path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
