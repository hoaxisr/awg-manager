//! Client of the shoes Clash controller: nodes, delay tests, selection, the
//! reload status and the ranges of the rule lists, over the unix socket the
//! configuration sets up.
//!
//! Calls block, as the rest of the crate does.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt::{self, Write as _};
use std::io::{self, BufReader};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::config::{Controller, Secret};
use crate::http::{self, Message, Request};

mod flows;

pub(crate) use flows::Flow;

/// How long shoes may stay silent before a request is given up.
pub(crate) const PATIENCE: Duration = Duration::from_secs(5);

/// Delay tests shoes runs at a time. It queues the others, but the wait counts
/// against their own timeout.
const PARALLEL_TESTS: usize = 16;

/// Why the controller gave no result.
#[derive(Debug)]
pub enum ControllerError {
    /// Nobody listens on the socket: the request was not sent.
    Connect(io::Error),
    /// The connection broke or went silent; a change may have been applied.
    Lost(io::Error),
    /// The answer is not what shoes is known to send.
    Malformed(String),
    /// shoes answered with an error status.
    Refused { status: u16, message: String },
    /// A message of a stream exceeds what shoes is ready to send.
    TooLarge,
    /// The stream is over: shoes stopped or [`StreamCloser::close`] was called.
    Ended,
}

impl fmt::Display for ControllerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect(error) => write!(f, "the shoes controller is not reachable: {error}"),
            Self::Lost(error) => write!(f, "the shoes controller did not finish: {error}"),
            Self::Malformed(what) => write!(f, "unexpected answer of the shoes controller: {what}"),
            Self::Refused { status, message } => {
                write!(f, "the shoes controller answered {status}: {message}")
            }
            Self::TooLarge => write!(f, "a message is too large for shoes to send"),
            Self::Ended => write!(f, "the stream has ended"),
        }
    }
}

impl Error for ControllerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Connect(error) | Self::Lost(error) => Some(error),
            _ => None,
        }
    }
}

impl From<serde_json::Error> for ControllerError {
    fn from(error: serde_json::Error) -> Self {
        if error.is_io() || error.is_eof() {
            Self::Lost(error.into())
        } else {
            Self::Malformed(error.to_string())
        }
    }
}

/// A client or a group as the controller lists it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Node {
    /// `Direct`, `Reject`, `Selector`, `URLTest`, `LoadBalance`, `Relay` or the
    /// protocol of the client.
    #[serde(rename = "type")]
    pub kind: String,
    /// The member a selector or url-test group uses.
    #[serde(default)]
    pub now: Option<String>,
    /// Members of a group.
    #[serde(default)]
    pub all: Vec<String>,
    /// Whether UDP goes through it.
    #[serde(default)]
    pub udp: bool,
    /// The member an automatic group uses for UDP.
    #[serde(default, rename = "udpNow")]
    pub udp_now: Option<String>,
    /// Up to ten latest delay tests, oldest first. A reload empties it.
    pub history: Vec<Sample>,
}

/// The delay in milliseconds of the latest test of any of `nodes`; `None` when
/// that one failed or there was none.
pub fn latency<'a>(nodes: impl IntoIterator<Item = &'a Node>) -> Option<u16> {
    latest(nodes)
        .map(|sample| sample.delay)
        .filter(|&delay| delay != 0)
}

/// Whether the latest test shoes made of the node did not get through; a node
/// never tested has not failed.
pub fn failed(node: Option<&Node>) -> bool {
    latest(node).is_some_and(|sample| sample.delay == 0)
}

fn latest<'a>(nodes: impl IntoIterator<Item = &'a Node>) -> Option<&'a Sample> {
    nodes
        .into_iter()
        .filter_map(|node| node.history.last())
        .max_by_key(|sample| &sample.time)
}

/// One delay test; `delay` is 0 when it failed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Sample {
    /// RFC 3339 in UTC, always written the same way: the order of the texts is
    /// the order of the times.
    pub time: String,
    pub delay: u16,
}

/// Outcome of testing one node. None of them is a failure of the controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delay {
    Millis(u16),
    /// 504: no answer in time.
    TimedOut,
    /// 503: the node failed at once, or shoes was changing its configuration.
    /// shoes does not say which.
    Failed,
}

/// `shoesReload` of `GET /configs`: what shoes runs and what became of its
/// latest reload attempt. It changes only when an attempt is over.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReloadStatus {
    /// Another number after each accepted reload, whoever asked for it. It has
    /// the delay history: another generation begins without one.
    pub(crate) generation: u64,
    /// SHA-256 of each configuration file of the accepted configuration.
    pub(crate) config_sha256: Vec<String>,
    /// Finished reload attempts since the process started.
    pub(crate) attempts: u64,
    pub(crate) last: Option<ReloadAttempt>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReloadAttempt {
    pub(crate) applied: bool,
    /// Absent when shoes could not read the files.
    pub(crate) config_sha256: Option<Vec<String>>,
    pub(crate) error: Option<ReloadError>,
}

/// Fixed words of shoes, without any text of the configuration.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ReloadError {
    /// `read`, `parse`, `prepare` or `activate`.
    pub stage: String,
    /// `invalid_input`, `not_found`, `timed_out` and the like.
    pub kind: String,
}

/// `GET /shoes/rule-sets`: what the lists of the rules hold, as ranges.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuleSetRanges {
    pub(crate) revision: String,
    pub(crate) rule_sets: Vec<RuleSetEntry>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RuleSetEntry {
    pub(crate) name: String,
    /// Entries that are not plain ranges: domains, ports, compound rules.
    pub(crate) omitted: u64,
    pub(crate) ipv4: Vec<String>,
    pub(crate) ipv6: Vec<String>,
}

/// The change notices of the rule sets; after an error the stream is over.
#[derive(Debug)]
pub(crate) struct RuleSetChanges {
    reader: BufReader<UnixStream>,
}

impl RuleSetChanges {
    /// Waits for the next notice; the first comes at once.
    pub(crate) fn next_revision(&mut self) -> Result<String, ControllerError> {
        #[derive(Deserialize)]
        struct Notice {
            revision: String,
        }
        let mut message = Message::next(&mut self.reader)?;
        let notice: Notice = serde_json::from_reader(&mut message)?;
        Ok(notice.revision)
    }
}

/// Client of one controller. Share it: the limit on delay tests is per client.
#[derive(Debug)]
pub struct Client {
    socket: PathBuf,
    secret: Secret,
    free_tests: Mutex<usize>,
    test_done: Condvar,
}

impl Client {
    pub fn new(controller: &Controller) -> Self {
        Self {
            socket: controller.socket.clone(),
            secret: controller.secret.clone(),
            free_tests: Mutex::new(PARALLEL_TESTS),
            test_done: Condvar::new(),
        }
    }

    pub(crate) fn reload_status(&self) -> Result<ReloadStatus, ControllerError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Body {
            shoes_reload: ReloadStatus,
        }
        Ok(self.get::<Body>("/configs", PATIENCE)?.shoes_reload)
    }

    /// Every client and group by name, `DIRECT` and `REJECT` included.
    #[cfg(test)]
    pub fn nodes(&self) -> Result<BTreeMap<String, Node>, ControllerError> {
        self.nodes_within(PATIENCE)
    }

    /// [`Self::nodes`] for a caller that waits less than the others.
    pub fn nodes_within(&self, patience: Duration) -> Result<BTreeMap<String, Node>, ControllerError> {
        #[derive(Deserialize)]
        struct Body {
            proxies: BTreeMap<String, Node>,
        }
        Ok(self.get::<Body>("/proxies", patience)?.proxies)
    }

    /// Makes `member` the one a selector group uses for new connections.
    pub fn select(&self, group: &str, member: &str) -> Result<(), ControllerError> {
        self.send(
            "PUT",
            &format!("/proxies/{}", encoded(group)),
            &serde_json::json!({ "name": member }).to_string(),
            PATIENCE,
        )
        .map(drop)
    }

    /// Tests one node: the time to fetch `url` through it.
    ///
    /// Waits for a free place first when [`PARALLEL_TESTS`] run already, so that
    /// each test has its whole `timeout` in shoes.
    pub fn delay(
        &self,
        name: &str,
        url: &str,
        timeout: Duration,
    ) -> Result<Delay, ControllerError> {
        #[derive(Deserialize)]
        struct Body {
            delay: u16,
        }
        let _place = TestPlace::take(self);
        match self.test("proxies", name, url, timeout) {
            Ok(Body { delay }) => Ok(Delay::Millis(delay)),
            Err(ControllerError::Refused { status: 504, .. }) => Ok(Delay::TimedOut),
            Err(ControllerError::Refused { status: 503, .. }) => Ok(Delay::Failed),
            Err(error) => Err(error),
        }
    }

    /// [`Self::delay`] of each of `names`, as many at a time as shoes runs, in
    /// their order. A failure of the controller fails it all, and whoever meets
    /// one tests no more.
    pub fn delays(
        &self,
        names: &[String],
        url: &str,
        timeout: Duration,
    ) -> Result<Vec<Delay>, ControllerError> {
        let next = AtomicUsize::new(0);
        let work = || -> Result<Vec<(usize, Delay)>, ControllerError> {
            let mut found = Vec::new();
            loop {
                let at = next.fetch_add(1, Ordering::Relaxed);
                let Some(name) = names.get(at) else {
                    return Ok(found);
                };
                found.push((at, self.delay(name, url, timeout)?));
            }
        };
        let mut found = thread::scope(|scope| {
            let workers: Vec<_> =
                (0..names.len().min(PARALLEL_TESTS)).map(|_| scope.spawn(work)).collect();
            let mut found = Vec::new();
            for worker in workers {
                found.extend(worker.join().expect("a test does not panic")?);
            }
            Ok::<_, ControllerError>(found)
        })?;
        found.sort_unstable_by_key(|(at, _)| *at);
        Ok(found.into_iter().map(|(_, delay)| delay).collect())
    }

    /// Tests every member of a group; members that failed are absent, so an
    /// empty result means that none answered.
    pub fn group_delay(
        &self,
        group: &str,
        url: &str,
        timeout: Duration,
    ) -> Result<BTreeMap<String, u16>, ControllerError> {
        match self.test("group", group, url, timeout) {
            Err(ControllerError::Refused { status: 504, .. }) => Ok(BTreeMap::new()),
            result => result,
        }
    }

    pub(crate) fn rule_sets(&self) -> Result<RuleSetRanges, ControllerError> {
        self.get("/shoes/rule-sets", PATIENCE)
    }

    pub(crate) fn rule_set_changes(
        &self,
    ) -> Result<(RuleSetChanges, StreamCloser), ControllerError> {
        let target = "/shoes/rule-sets/changes";
        let reader = http::websocket(&self.socket, &self.secret, target, PATIENCE)?;
        let closer = reader
            .get_ref()
            .try_clone()
            .map_err(ControllerError::Lost)?;
        Ok((RuleSetChanges { reader }, StreamCloser(closer)))
    }

    fn test<T: DeserializeOwned>(
        &self,
        kind: &str,
        name: &str,
        url: &str,
        timeout: Duration,
    ) -> Result<T, ControllerError> {
        let target = format!(
            "/{kind}/{}/delay?timeout={}&url={}",
            encoded(name),
            timeout.as_millis(),
            encoded(url)
        );
        self.get(&target, timeout + PATIENCE)
    }

    fn get<T: DeserializeOwned>(
        &self,
        target: &str,
        patience: Duration,
    ) -> Result<T, ControllerError> {
        let body = self.send("GET", target, "", patience)?;
        Ok(serde_json::from_reader(body)?)
    }

    fn send(
        &self,
        method: &str,
        target: &str,
        body: &str,
        patience: Duration,
    ) -> Result<io::Take<BufReader<UnixStream>>, ControllerError> {
        let request = Request {
            method,
            target,
            body,
        };
        http::request(&self.socket, &self.secret, &request, patience)
    }
}

/// One of the [`PARALLEL_TESTS`] places, given back when dropped.
struct TestPlace<'a>(&'a Client);

impl<'a> TestPlace<'a> {
    fn take(client: &'a Client) -> Self {
        let free = client
            .free_tests
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *client
            .test_done
            .wait_while(free, |free| *free == 0)
            .unwrap_or_else(PoisonError::into_inner) -= 1;
        Self(client)
    }
}

impl Drop for TestPlace<'_> {
    fn drop(&mut self) {
        *self
            .0
            .free_tests
            .lock()
            .unwrap_or_else(PoisonError::into_inner) += 1;
        self.0.test_done.notify_one();
    }
}

/// Ends a [`RuleSetChanges`] stream from another thread, a waiting read
/// included.
#[derive(Debug)]
pub struct StreamCloser(UnixStream);

impl StreamCloser {
    pub fn close(self) {
        // Fails only when the connection is gone already.
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

/// Percent-encodes a path segment or a query value.
fn encoded(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte.into());
        } else {
            write!(out, "%{byte:02X}").expect("writing to a String");
        }
    }
    out
}

#[cfg(test)]
mod tests;
