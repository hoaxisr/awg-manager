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
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::config::{Controller, Secret};
use crate::http::{self, Message, Request};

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
    /// Up to ten latest delay tests, oldest first. A reload empties it.
    pub history: Vec<Sample>,
}

/// The delay in milliseconds of the latest test of any of `nodes`; `None` when
/// that one failed or there was none.
pub fn latency<'a>(nodes: impl IntoIterator<Item = &'a Node>) -> Option<u16> {
    nodes
        .into_iter()
        .filter_map(|node| node.history.last())
        .max_by_key(|sample| &sample.time)
        .map(|sample| sample.delay)
        .filter(|&delay| delay != 0)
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
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;

    const SECOND: Duration = Duration::from_secs(1);

    /// A finished answer with a JSON body.
    fn json(status: u16, body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 {status} Status\r\ncontent-type: application/json\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    fn upgraded(frames: &[Vec<u8>]) -> Vec<u8> {
        let mut out = b"HTTP/1.1 101 Switching Protocols\r\nconnection: upgrade\r\nupgrade: websocket\r\nsec-websocket-accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n".to_vec();
        out.extend(frames.concat());
        out
    }

    fn frame(first: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![first];
        match payload.len() {
            length @ ..126 => out.push(length as u8),
            length @ ..65536 => {
                out.push(126);
                out.extend((length as u16).to_be_bytes());
            }
            length => {
                out.push(127);
                out.extend((length as u64).to_be_bytes());
            }
        }
        out.extend(payload);
        out
    }

    fn text(payload: &str) -> Vec<u8> {
        frame(0x81, payload.as_bytes())
    }

    fn read_request(stream: &mut UnixStream) -> String {
        let mut text = Vec::new();
        let mut byte = [0; 1];
        while !text.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).expect("a whole head");
            text.push(byte[0]);
        }
        let mut text = String::from_utf8(text).expect("an ASCII head");
        if let Some((_, rest)) = text.split_once("Content-Length: ") {
            let length = rest
                .lines()
                .next()
                .expect("a value")
                .parse()
                .expect("a length");
            let mut body = vec![0; length];
            stream.read_exact(&mut body).expect("a whole body");
            text.push_str(&String::from_utf8(body).expect("a text body"));
        }
        text
    }

    fn client(dir: &TestDir) -> (Client, UnixListener) {
        let controller = Controller {
            socket: dir.path().join("clash.sock"),
            selection_file: dir.path().join("selections.json"),
            secret: Secret::new("s3cret"),
        };
        let listener = UnixListener::bind(&controller.socket).expect("the socket is free");
        (Client::new(&controller), listener)
    }

    /// Runs `call` against a controller that gives `answer` and hangs up.
    /// Returns the request it got as well.
    fn served<T>(answer: Vec<u8>, call: impl FnOnce(&Client) -> T) -> (T, String) {
        let dir = TestDir::new("controller");
        let (client, listener) = client(&dir);
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("a connection");
            let request = read_request(&mut stream);
            stream.write_all(&answer).expect("the answer is read");
            request
        });
        let result = call(&client);
        (result, server.join().expect("the server finishes"))
    }

    fn answered<T>(answer: Vec<u8>, call: impl FnOnce(&Client) -> T) -> T {
        served(answer, call).0
    }

    // B21: the secret goes into the header, and no Origin is sent: shoes
    // refuses origins it was not told about.
    #[test]
    fn b21_requests_carry_the_secret_and_no_origin() {
        let (_, plain) = served(json(200, r#"{"proxies":{}}"#), Client::nodes);
        let (_, stream) = served(upgraded(&[]), |client| client.rule_set_changes().map(drop));
        assert!(plain.starts_with("GET /proxies HTTP/1.1\r\n"), "{plain}");
        assert!(
            stream.starts_with("GET /shoes/rule-sets/changes HTTP/1.1\r\n"),
            "{stream}"
        );
        assert!(stream.contains("\r\nUpgrade: websocket\r\n"), "{stream}");
        for request in [plain, stream] {
            assert!(
                request.contains("\r\nAuthorization: Bearer s3cret\r\n"),
                "{request}"
            );
            assert!(!request.to_lowercase().contains("origin"), "{request}");
        }
    }

    // B20, B21: the secret does not show in Debug output.
    #[test]
    fn b20_client_debug_hides_the_secret() {
        let dir = TestDir::new("controller");
        assert!(!format!("{:?}", client(&dir).0).contains("s3cret"));
    }

    // B21: names go into the path encoded.
    #[test]
    fn b21_names_are_encoded() {
        let (_, request) = served(json(404, "{}"), |client| client.select("a/b ?\u{e9}", "x"));
        assert!(
            request.starts_with("PUT /proxies/a%2Fb%20%3F%C3%A9 HTTP/1.1\r\n"),
            "{request}"
        );
    }

    // B21: no socket, a refusal and a broken answer are told apart.
    #[test]
    fn b21_errors_are_told_apart() {
        let dir = TestDir::new("controller");
        let absent = Client::new(&Controller {
            socket: dir.path().join("clash.sock"),
            selection_file: dir.path().join("selections.json"),
            secret: Secret::new("s3cret"),
        });
        assert!(matches!(
            absent.nodes(),
            Err(ControllerError::Connect(error)) if error.kind() == io::ErrorKind::NotFound
        ));
        let unauthorized = json(401, r#"{"message":"Unauthorized"}"#);
        assert!(matches!(
            answered(unauthorized.clone(), Client::nodes),
            Err(ControllerError::Refused { status: 401, message }) if message == "Unauthorized"
        ));
        assert!(matches!(
            answered(unauthorized, |client| client.rule_set_changes().map(drop)),
            Err(ControllerError::Refused { status: 401, .. })
        ));
        let mut cut = json(200, r#"{"proxies":{}}"#);
        cut.truncate(cut.len() - 5);
        for broken in [cut, b"HTTP/1.1 200 OK\r\nconte".to_vec(), Vec::new()] {
            assert!(matches!(
                answered(broken, Client::nodes),
                Err(ControllerError::Lost(_))
            ));
        }
        for foreign in [
            b"SSH-2.0-x\r\n\r\n".to_vec(),
            b"HTTP/1.1 200 OK\r\n\r\n{}".to_vec(),
            json(200, "[]"),
        ] {
            assert!(matches!(
                answered(foreign, Client::nodes),
                Err(ControllerError::Malformed(_))
            ));
        }
    }

    // B21: a shoes that accepts and says nothing does not hold the caller.
    #[test]
    fn b21_a_silent_controller_is_given_up() {
        let dir = TestDir::new("controller");
        let (client, _listener) = client(&dir);
        let request = Request {
            method: "GET",
            target: "/proxies",
            body: "",
        };
        let result = http::request(
            &client.socket,
            &client.secret,
            &request,
            Duration::from_millis(1),
        );
        assert!(matches!(
            result.map(drop),
            Err(ControllerError::Lost(error)) if error.kind() == io::ErrorKind::WouldBlock
        ));
    }

    // B23: nodes come with members, the selected one and the latest delay.
    #[test]
    fn b23_nodes_have_members_and_latency() {
        // Recorded, shortened; `failed` is made up after the same form.
        let body = r#"{"proxies":{"DIRECT":{"name":"DIRECT","type":"Direct","udp":true,"alive":true,"history":[]},"sel":{"name":"sel","type":"Selector","all":["one","failed"],"udp":false,"now":"one","alive":true,"history":[]},"one":{"name":"one","type":"SOCKS5","udp":false,"alive":true,"history":[{"time":"2026-12-21T18:53:45.1+00:00","delay":40},{"time":"2026-12-21T18:53:46.1+00:00","delay":16}],"extra":{}},"failed":{"name":"failed","type":"SOCKS5","udp":false,"alive":false,"history":[{"time":"t","delay":40},{"time":"t","delay":0}]}}}"#;
        let nodes = answered(json(200, body), Client::nodes).expect("nodes");
        assert_eq!(nodes.len(), 4);
        assert_eq!(nodes["sel"].kind, "Selector");
        assert_eq!(nodes["sel"].now.as_deref(), Some("one"));
        assert_eq!(nodes["sel"].all, ["one", "failed"]);
        assert_eq!(latency(nodes.get("one")), Some(16));
        assert_eq!(latency(nodes.get("failed")), None);
        assert_eq!(latency(nodes.get("DIRECT")), None);
        assert_eq!(nodes["DIRECT"].now, None);
    }

    // B24: a failed test is an outcome; an unknown node is an error.
    #[test]
    fn b24_node_test_outcomes() {
        let test = |answer| {
            served(answer, |client| {
                client.delay("t-1", "http://x.example/204?a=b", SECOND)
            })
        };
        let (delay, request) = test(json(200, r#"{"delay":42}"#));
        assert_eq!(delay.expect("a delay"), Delay::Millis(42));
        assert!(
            request.starts_with(
                "GET /proxies/t-1/delay?timeout=1000&url=http%3A%2F%2Fx.example%2F204%3Fa%3Db HTTP"
            ),
            "{request}"
        );
        let outcome = |status| test(json(status, "{}")).0;
        assert_eq!(outcome(504).expect("an outcome"), Delay::TimedOut);
        assert_eq!(outcome(503).expect("an outcome"), Delay::Failed);
        assert!(matches!(
            outcome(404),
            Err(ControllerError::Refused { status: 404, .. })
        ));
    }

    // B24: at most as many tests as shoes runs at a time are sent; the others
    // follow as places get free. Each group of 16 is answered together.
    #[test]
    fn b24_tests_over_the_limit_wait_here() {
        let dir = TestDir::new("controller");
        let (client, listener) = client(&dir);
        let (active, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let together = Barrier::new(PARALLEL_TESTS);
        thread::scope(|scope| {
            for _ in 0..PARALLEL_TESTS * 3 {
                scope.spawn(|| {
                    assert_eq!(
                        client.delay("t-1", "http://x", SECOND).expect("a delay"),
                        Delay::Millis(1)
                    );
                });
            }
            for _ in 0..PARALLEL_TESTS * 3 {
                let (mut stream, _) = listener.accept().expect("a connection");
                most.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                let (active, together) = (&active, &together);
                scope.spawn(move || {
                    read_request(&mut stream);
                    together.wait();
                    active.fetch_sub(1, Ordering::SeqCst);
                    stream
                        .write_all(&json(200, r#"{"delay":1}"#))
                        .expect("the answer is read");
                });
            }
        });
        assert_eq!(most.into_inner(), PARALLEL_TESTS);
    }

    // B25: 504 from a group means that no member answered.
    #[test]
    fn b25_group_test_without_answers_is_empty() {
        let test = |answer| answered(answer, |client| client.group_delay("g", "http://x", SECOND));
        let some = test(json(200, r#"{"one":12,"two":7}"#)).expect("delays");
        assert_eq!(
            some,
            BTreeMap::from([("one".to_owned(), 12), ("two".to_owned(), 7)])
        );
        let none = test(json(504, r#"{"message":"Timeout"}"#)).expect("no delays");
        assert!(none.is_empty());
        assert!(matches!(
            test(json(503, "{}")),
            Err(ControllerError::Refused { status: 503, .. })
        ));
    }

    // B26: the member goes into the body; shoes' refusal is passed on.
    #[test]
    fn b26_select_names_the_member() {
        let done = b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n".to_vec();
        let (result, request) = served(done, |client| client.select("sel", "t\"1"));
        result.expect("selected");
        assert!(
            request.starts_with("PUT /proxies/sel HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(
            request.ends_with("\r\n\r\n{\"name\":\"t\\\"1\"}"),
            "{request}"
        );
        let refusal = json(400, r#"{"message":"Must be a Selector"}"#);
        let error = answered(refusal, |client| client.select("t-1", "t-1")).expect_err("refused");
        assert_eq!(
            error.to_string(),
            "the shoes controller answered 400: Must be a Selector"
        );
    }

    // B30: a stream ends with a reason.
    #[test]
    fn b30_the_end_of_a_stream_has_a_reason() {
        let next = |frames: &[Vec<u8>]| {
            answered(upgraded(frames), |client| {
                let (mut changes, _closer) = client.rule_set_changes().expect("opens");
                changes.next_revision()
            })
        };
        assert_eq!(next(&[text(r#"{"revision":"a"}"#)]).expect("a notice"), "a");
        // A message in several frames is one, whatever comes between.
        let split = [
            frame(0x89, b"ping"),
            frame(0x01, br#"{"revis"#),
            frame(0x8a, b""),
            frame(0x80, br#"ion":"b"}"#),
        ];
        assert_eq!(next(&split).expect("a notice"), "b");
        let close = |code: u16| frame(0x88, &[&code.to_be_bytes()[..], b"reason"].concat());
        for over in [vec![], vec![close(1000)], vec![frame(0x88, b"")]] {
            assert!(matches!(next(&over), Err(ControllerError::Ended)));
        }
        assert!(matches!(
            next(&[close(1009)]),
            Err(ControllerError::TooLarge)
        ));
        assert!(matches!(
            next(&[text("{\"revision\":")]),
            Err(ControllerError::Lost(_))
        ));
        for foreign in [text("{}"), vec![0x81, 0x80]] {
            assert!(matches!(
                next(&[foreign]),
                Err(ControllerError::Malformed(_))
            ));
        }
    }

    // B30: an answer that is not a WebSocket is refused.
    #[test]
    fn b30_the_handshake_is_checked() {
        let answer = b"HTTP/1.1 101 Switching Protocols\r\nsec-websocket-accept: x\r\n\r\n";
        assert!(matches!(
            answered(answer.to_vec(), |client| client
                .rule_set_changes()
                .map(drop)),
            Err(ControllerError::Malformed(_))
        ));
    }

    // B30: the closer ends a read that waits.
    #[test]
    fn b30_a_stream_can_be_ended() {
        let dir = TestDir::new("controller");
        let (client, listener) = client(&dir);
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("a connection");
            read_request(&mut stream);
            stream
                .write_all(&upgraded(&[text(r#"{"revision":"a"}"#)]))
                .expect("the answer is read");
            let mut rest = Vec::new();
            stream.read_to_end(&mut rest).expect("an orderly end");
            rest
        });
        let (mut changes, closer) = client.rule_set_changes().expect("opens");
        changes.next_revision().expect("a first notice");
        let waiting = thread::spawn(move || changes.next_revision());
        closer.close();
        assert!(matches!(
            waiting.join().expect("the reader finishes"),
            Err(ControllerError::Ended)
        ));
        assert!(server.join().expect("the server finishes").is_empty());
    }
}
