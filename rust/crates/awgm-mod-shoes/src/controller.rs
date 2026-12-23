//! Client of the shoes Clash controller: versions, nodes, connections, delay
//! tests and selection, over the unix socket the configuration sets up.
//!
//! Calls block, as the rest of the crate does.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt::{self, Write as _};
use std::io::{self, BufReader, Read};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use serde::de::{DeserializeOwned, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};

use crate::config::{Controller, GROUP_PREFIX, Secret};
use crate::engine::{Version, parse_version_line};
use crate::http::{self, Message, Request};

/// How long shoes may stay silent before a request is given up.
const PATIENCE: Duration = Duration::from_secs(5);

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
    /// The connection list exceeds the 32 MiB shoes is ready to send.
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
            Self::TooLarge => write!(f, "the connection list is too large for shoes to send"),
            Self::Ended => write!(f, "the connection stream has ended"),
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

impl Node {
    /// The latest delay in milliseconds; `None` when the latest test failed or
    /// there was none.
    pub fn latency(&self) -> Option<u16> {
        self.history
            .last()
            .map(|sample| sample.delay)
            .filter(|&delay| delay != 0)
    }
}

/// One delay test; `delay` is 0 when it failed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Sample {
    pub time: String,
    pub delay: u16,
}

/// Bytes since a connection opened or since shoes started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Volume {
    pub upload: u64,
    pub download: u64,
}

/// What a connection list says about the whole process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Totals {
    /// Includes closed connections; starts from zero with the process.
    pub volume: Volume,
    /// Resident memory in bytes.
    pub memory: u64,
}

/// Traffic by tunnel, from one connection list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Traffic {
    pub totals: Totals,
    /// Volume of the connections open now, for every client and group they pass.
    /// It falls when a connection closes.
    pub by_tag: BTreeMap<String, Volume>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub id: String,
    pub metadata: Metadata,
    /// RFC 3339.
    pub start: String,
    pub upload: u64,
    pub download: u64,
    /// The last hop's client, its groups, then the hop before it.
    pub chains: Vec<String>,
    /// The condition that matched and its target, shortened by shoes.
    pub rule: String,
    /// The inbound and the whole condition, cut by shoes at 4 KiB.
    pub rule_payload: String,
}

impl Connection {
    /// The tag of the tunnel the traffic leaves through, or `DIRECT`.
    pub fn outbound(&self) -> Option<&str> {
        self.chains.first().map(String::as_str)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Metadata {
    /// `tcp` or `udp`.
    pub network: String,
    /// The kind of inbound.
    #[serde(rename = "type")]
    pub inbound: String,
    #[serde(rename = "sourceIP")]
    pub source_ip: String,
    #[serde(rename = "sourcePort")]
    pub source_port: String,
    /// Empty while only a name is known.
    #[serde(rename = "destinationIP")]
    pub destination_ip: String,
    #[serde(rename = "destinationPort")]
    pub destination_port: String,
    /// The requested or sniffed name; empty when there is none.
    pub host: String,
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

    /// The version of the running process. An answer proves that it is ready.
    pub fn version(&self) -> Result<Version, ControllerError> {
        #[derive(Deserialize)]
        struct Body {
            version: String,
        }
        let body: Body = self.get("/version", PATIENCE)?;
        parse_version_line(&body.version)
            .map(|(version, _)| version)
            .ok_or_else(|| ControllerError::Malformed(format!("version {:?}", body.version)))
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
    pub fn nodes(&self) -> Result<BTreeMap<String, Node>, ControllerError> {
        #[derive(Deserialize)]
        struct Body {
            proxies: BTreeMap<String, Node>,
        }
        Ok(self.get::<Body>("/proxies", PATIENCE)?.proxies)
    }

    /// One client or group; `None` when shoes has no such name.
    pub fn node(&self, name: &str) -> Result<Option<Node>, ControllerError> {
        match self.get(&format!("/proxies/{}", encoded(name)), PATIENCE) {
            Err(ControllerError::Refused { status: 404, .. }) => Ok(None),
            result => result.map(Some),
        }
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

    /// Reads the open connections once, passing them on one by one.
    pub fn connections(
        &self,
        mut visit: impl FnMut(Connection),
    ) -> Result<Totals, ControllerError> {
        let body = self.send("GET", "/connections", "", PATIENCE)?;
        snapshot(body, &mut visit)
    }

    /// Subscribes to the open connections. shoes sends the whole list at once
    /// and then every second.
    pub fn stream(&self) -> Result<(ConnectionStream, StreamCloser), ControllerError> {
        let reader = http::websocket(&self.socket, &self.secret, "/connections", PATIENCE)?;
        let closer = reader
            .get_ref()
            .try_clone()
            .map_err(ControllerError::Lost)?;
        Ok((ConnectionStream { reader }, StreamCloser(closer)))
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

    /// Closes one connection; one that is gone already is not an error.
    pub fn close(&self, id: &str) -> Result<(), ControllerError> {
        self.send(
            "DELETE",
            &format!("/connections/{}", encoded(id)),
            "",
            PATIENCE,
        )
        .map(drop)
    }

    pub fn close_all(&self) -> Result<(), ControllerError> {
        self.send("DELETE", "/connections", "", PATIENCE).map(drop)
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

/// Connection lists as shoes sends them. After an error the stream is over.
///
/// A list is decoded while it arrives and one record is held at a time, so a
/// busy router costs time and not memory, and no list is too long.
#[derive(Debug)]
pub struct ConnectionStream {
    reader: BufReader<UnixStream>,
}

impl ConnectionStream {
    /// Waits for the next list and passes its connections on one by one.
    pub fn next_connections(
        &mut self,
        mut visit: impl FnMut(Connection),
    ) -> Result<Totals, ControllerError> {
        snapshot(Message::next(&mut self.reader)?, &mut visit)
    }

    /// Waits for the next list and adds up its traffic.
    ///
    /// Every client and group in a chain is credited once per connection. The
    /// groups the module itself puts around a tunnel are left out.
    pub fn next_traffic(&mut self) -> Result<Traffic, ControllerError> {
        #[derive(Deserialize)]
        struct Record {
            chains: Vec<String>,
            upload: u64,
            download: u64,
        }
        let mut by_tag: BTreeMap<String, Volume> = BTreeMap::new();
        let totals = snapshot(
            Message::next(&mut self.reader)?,
            &mut |mut record: Record| {
                record.chains.sort_unstable();
                record.chains.dedup();
                for tag in record.chains {
                    if !tag.starts_with(GROUP_PREFIX) {
                        let volume = by_tag.entry(tag).or_default();
                        volume.upload += record.upload;
                        volume.download += record.download;
                    }
                }
            },
        )?;
        Ok(Traffic { totals, by_tag })
    }
}

impl Drop for ConnectionStream {
    fn drop(&mut self) {
        // The closer holds the same socket and would keep it open.
        let _ = self.reader.get_ref().shutdown(Shutdown::Both);
    }
}

/// Ends a [`ConnectionStream`] from another thread, a waiting read included.
#[derive(Debug)]
pub struct StreamCloser(UnixStream);

impl StreamCloser {
    pub fn close(self) {
        // Fails only when the connection is gone already.
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

/// Decodes one connection list, handing every record over as it is read.
fn snapshot<T: DeserializeOwned>(
    body: impl Read,
    visit: &mut dyn FnMut(T),
) -> Result<Totals, ControllerError> {
    let mut json = serde_json::Deserializer::from_reader(body);
    let totals = serde::Deserializer::deserialize_map(&mut json, List(visit))?;
    json.end()?;
    Ok(totals)
}

struct List<'a, T>(&'a mut dyn FnMut(T));

impl<'de, T: DeserializeOwned> Visitor<'de> for List<'_, T> {
    type Value = Totals;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a connection list")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Totals, A::Error> {
        #[derive(Deserialize)]
        #[serde(field_identifier, rename_all = "camelCase")]
        enum Field {
            UploadTotal,
            DownloadTotal,
            Memory,
            Connections,
            #[serde(other)]
            Other,
        }
        let (mut upload, mut download, mut memory) = (None, None, None);
        while let Some(field) = map.next_key()? {
            match field {
                Field::UploadTotal => upload = Some(map.next_value()?),
                Field::DownloadTotal => download = Some(map.next_value()?),
                Field::Memory => memory = Some(map.next_value()?),
                Field::Connections => map.next_value_seed(Records(&mut *self.0))?,
                Field::Other => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        let missing = <A::Error as serde::de::Error>::missing_field;
        Ok(Totals {
            volume: Volume {
                upload: upload.ok_or_else(|| missing("uploadTotal"))?,
                download: download.ok_or_else(|| missing("downloadTotal"))?,
            },
            memory: memory.ok_or_else(|| missing("memory"))?,
        })
    }
}

struct Records<'a, T>(&'a mut dyn FnMut(T));

impl<'de, T: DeserializeOwned> DeserializeSeed<'de> for Records<'_, T> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_seq(self)
    }
}

impl<'de, T: DeserializeOwned> Visitor<'de> for Records<'_, T> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a list of connections")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while let Some(record) = seq.next_element()? {
            (self.0)(record);
        }
        Ok(())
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
    use std::io::Write;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Barrier, mpsc};
    use std::thread;

    const SECOND: Duration = Duration::from_secs(1);

    // Recorded from shoes 0.3.8+g85cc3f1cd605, shortened.
    const CONNECTIONS: &str = r#"{"uploadTotal":1126,"downloadTotal":1074,"memory":67366912,"connections":[{"id":"85ed2dbc-5bce-45ad-9f11-5a425fe9a66b","start":"2026-12-21T18:53:45.340562590+00:00","metadata":{"network":"tcp","type":"Socks5","sourceIP":"127.0.0.1","sourcePort":"41428","destinationIP":"9.9.9.9","destinationPort":"7000","host":"","sniffHost":"","sniffProtocol":"","dnsMode":"normal","inboundName":"inbound-10","process":"","processPath":"","remoteDestination":"9.9.9.9:7000","shoesOriginalDestination":"9.9.9.9:7000"},"chains":["last","first","far"],"providerChains":[],"rule":"{\"masks\":\"0.0.0.0/0\"} => far","rulePayload":"inbound-10 (root): {\"masks\":\"0.0.0.0/0\"}","upload":100,"download":90,"shoesGeneration":1}]}"#;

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

    fn list(records: &str) -> String {
        format!(
            r#"{{"uploadTotal":7,"downloadTotal":8,"memory":9,"connections":[{records}],"later":{{}}}}"#
        )
    }

    fn record(chains: &str, upload: u64, download: u64) -> String {
        format!(r#"{{"chains":[{chains}],"upload":{upload},"download":{download},"rule":"r"}}"#)
    }

    fn volume(upload: u64, download: u64) -> Volume {
        Volume { upload, download }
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

    /// Reads one traffic sum from a stream of these frames.
    fn traffic(frames: &[Vec<u8>]) -> Result<Traffic, ControllerError> {
        answered(upgraded(frames), |client| {
            client.stream().expect("the stream opens").0.next_traffic()
        })
    }

    // B21: the secret goes into the header, and no Origin is sent: shoes
    // refuses origins it was not told about.
    #[test]
    fn b21_requests_carry_the_secret_and_no_origin() {
        let (_, plain) = served(json(200, r#"{"proxies":{}}"#), Client::nodes);
        let (_, stream) = served(upgraded(&[]), |client| client.stream().map(drop));
        assert!(plain.starts_with("GET /proxies HTTP/1.1\r\n"), "{plain}");
        assert!(
            stream.starts_with("GET /connections HTTP/1.1\r\n"),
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
        let (_, request) = served(json(404, "{}"), |client| client.node("a/b ?\u{e9}"));
        assert!(
            request.starts_with("GET /proxies/a%2Fb%20%3F%C3%A9 HTTP/1.1\r\n"),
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
            absent.version(),
            Err(ControllerError::Connect(error)) if error.kind() == io::ErrorKind::NotFound
        ));
        let unauthorized = json(401, r#"{"message":"Unauthorized"}"#);
        assert!(matches!(
            answered(unauthorized.clone(), Client::version),
            Err(ControllerError::Refused { status: 401, message }) if message == "Unauthorized"
        ));
        assert!(matches!(
            answered(unauthorized, |client| client.stream().map(drop)),
            Err(ControllerError::Refused { status: 401, .. })
        ));
        let mut cut = json(200, r#"{"version":"shoes 0.3.8"}"#);
        cut.truncate(cut.len() - 5);
        for broken in [cut, b"HTTP/1.1 200 OK\r\nconte".to_vec(), Vec::new()] {
            assert!(matches!(
                answered(broken, Client::version),
                Err(ControllerError::Lost(_))
            ));
        }
        for foreign in [
            b"SSH-2.0-x\r\n\r\n".to_vec(),
            b"HTTP/1.1 200 OK\r\n\r\n{}".to_vec(),
            json(200, "[]"),
        ] {
            assert!(matches!(
                answered(foreign, Client::version),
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
            target: "/version",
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

    // B22: `shoes 0.3.8-awgm.1` is read as a version; another program's is not.
    #[test]
    fn b22_version_comes_with_the_program_name() {
        let version = |text: &str| {
            let body = format!(r#"{{"version":"{text}","meta":false}}"#);
            answered(json(200, &body), Client::version)
        };
        assert_eq!(
            version("shoes 0.3.8-awgm.1").expect("a version"),
            Version {
                major: 0,
                minor: 3,
                patch: 8,
                awgm: 1
            }
        );
        for other in ["", "sing-box 1.14.0"] {
            assert!(matches!(version(other), Err(ControllerError::Malformed(_))));
        }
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
        assert_eq!(nodes["one"].latency(), Some(16));
        assert_eq!(nodes["failed"].latency(), None);
        assert_eq!(nodes["DIRECT"].latency(), None);
        assert_eq!(nodes["DIRECT"].now, None);
    }

    // B23: a name shoes does not have is an answer, not a failure.
    #[test]
    fn b23_unknown_node_is_none() {
        let missing = json(404, r#"{"message":"Not found"}"#);
        assert_eq!(
            answered(missing, |client| client.node("x")).expect("an answer"),
            None
        );
        assert!(matches!(
            answered(json(503, "{}"), |client| client.node("x")),
            Err(ControllerError::Refused { status: 503, .. })
        ));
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

    // B26: one connection or all of them are closed.
    #[test]
    fn b26_close_names_the_connection() {
        let done = || b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n".to_vec();
        let (result, request) = served(done(), |client| client.close("85ed2dbc-5bce"));
        result.expect("closed");
        assert!(
            request.starts_with("DELETE /connections/85ed2dbc-5bce HTTP"),
            "{request}"
        );
        let (result, request) = served(done(), Client::close_all);
        result.expect("closed");
        assert!(request.starts_with("DELETE /connections HTTP"), "{request}");
    }

    // B27: the same recorded list, read once and from the stream.
    #[test]
    fn b27_connections_are_read_in_full() {
        let mut once = Vec::new();
        let totals = answered(json(200, CONNECTIONS), |client| {
            client.connections(|connection| once.push(connection))
        })
        .expect("a list");
        assert_eq!(totals.volume, volume(1126, 1074));
        assert_eq!(totals.memory, 67_366_912);
        assert_eq!(once.len(), 1);
        let connection = &once[0];
        assert_eq!(connection.id, "85ed2dbc-5bce-45ad-9f11-5a425fe9a66b");
        assert_eq!(connection.metadata.network, "tcp");
        assert_eq!(connection.metadata.inbound, "Socks5");
        assert_eq!(connection.metadata.source_ip, "127.0.0.1");
        assert_eq!(connection.metadata.source_port, "41428");
        assert_eq!(connection.metadata.destination_ip, "9.9.9.9");
        assert_eq!(connection.metadata.destination_port, "7000");
        assert_eq!((connection.upload, connection.download), (100, 90));
        assert_eq!(connection.rule, r#"{"masks":"0.0.0.0/0"} => far"#);
        // Two hops, `first` then `last`: the traffic leaves through `last`.
        assert_eq!(connection.chains, ["last", "first", "far"]);
        assert_eq!(connection.outbound(), Some("last"));

        let mut streamed = Vec::new();
        answered(upgraded(&[text(CONNECTIONS)]), |client| {
            let (mut stream, _closer) = client.stream().expect("the stream opens");
            stream.next_connections(|connection| streamed.push(connection))
        })
        .expect("a list");
        assert_eq!(streamed, once);
    }

    // B28: every name in a chain is credited once per connection, and the
    // module's own group around a tunnel is not shown.
    #[test]
    fn b28_traffic_is_summed_by_tag() {
        let records = [
            record(r#""t-1","via.t-1""#, 10, 1),
            record(r#""t-1","via.t-1""#, 20, 2),
            record(r#""last","first","sel","sel""#, 5, 50),
            record(r#""DIRECT""#, 3, 4),
        ];
        let traffic = traffic(&[text(&list(&records.join(",")))]).expect("a sum");
        assert_eq!(traffic.totals.volume, volume(7, 8));
        assert_eq!(traffic.totals.memory, 9);
        let expected = [
            ("DIRECT", volume(3, 4)),
            ("first", volume(5, 50)),
            ("last", volume(5, 50)),
            ("sel", volume(5, 50)),
            ("t-1", volume(30, 3)),
        ];
        assert!(
            traffic
                .by_tag
                .iter()
                .map(|(tag, volume)| (tag.as_str(), *volume))
                .eq(expected),
            "{traffic:?}"
        );
    }

    // B29: a list well over the 1 MiB at which Go gave up is read, and the
    // stream goes on after it.
    #[test]
    fn b29_a_long_list_does_not_end_the_stream() {
        let padded =
            record(r#""t-1""#, 1, 2).replace(r#""r""#, &format!("\"{}\"", "r".repeat(1000)));
        let long = list(&vec![padded; 3000].join(","));
        assert!(long.len() > 3 << 20);
        let frames = [text(&long), text(&list(""))];
        let (first, second) = answered(upgraded(&frames), |client| {
            let (mut stream, _closer) = client.stream().expect("the stream opens");
            (stream.next_traffic(), stream.next_traffic())
        });
        assert_eq!(first.expect("a sum").by_tag["t-1"], volume(3000, 6000));
        assert!(second.expect("a sum").by_tag.is_empty());
    }

    // B29: records are handed over as they arrive, not after the whole list:
    // the ones before a break have been seen.
    #[test]
    fn b29_records_are_not_collected_first() {
        let list = list(&[record("", 1, 1), record("", 2, 2)].join(","));
        let mut cut = text(&list);
        cut.truncate(cut.len() - 60);
        let answer = upgraded(&[cut]);
        let mut seen = 0;
        let result = answered(answer, |client| {
            let (mut stream, _closer) = client.stream().expect("the stream opens");
            let message = Message::next(&mut stream.reader).expect("a message");
            snapshot(message, &mut |_: IgnoredAny| seen += 1)
        });
        assert!(
            matches!(result, Err(ControllerError::Lost(_))),
            "{result:?}"
        );
        assert_eq!(seen, 1);
    }

    // B29: a message in several frames is one list, whatever comes between.
    #[test]
    fn b29_fragments_and_pings_are_joined() {
        let list = list(&record(r#""t-1""#, 1, 2));
        let (start, rest) = list.as_bytes().split_at(40);
        let (middle, end) = rest.split_at(9);
        let traffic = traffic(&[
            frame(0x89, b"ping"),
            frame(0x01, start),
            frame(0x8a, b""),
            frame(0x00, middle),
            frame(0x00, b""),
            frame(0x80, end),
        ])
        .expect("a sum");
        assert_eq!(traffic.by_tag["t-1"], volume(1, 2));
    }

    // B29, B30: the ways a stream ends.
    #[test]
    fn b30_the_end_of_a_stream_has_a_reason() {
        let close = |code: u16| frame(0x88, &[&code.to_be_bytes()[..], b"reason"].concat());
        assert!(matches!(traffic(&[]), Err(ControllerError::Ended)));
        assert!(matches!(
            traffic(&[close(1000)]),
            Err(ControllerError::Ended)
        ));
        assert!(matches!(
            traffic(&[frame(0x88, b"")]),
            Err(ControllerError::Ended)
        ));
        assert!(matches!(
            traffic(&[close(1009)]),
            Err(ControllerError::TooLarge)
        ));
        assert!(matches!(
            traffic(&[text("{\"uploadTotal\":")]),
            Err(ControllerError::Lost(_))
        ));
        assert!(matches!(
            traffic(&[text("{}")]),
            Err(ControllerError::Malformed(_))
        ));
        assert!(matches!(
            traffic(&[vec![0x81, 0x80]]),
            Err(ControllerError::Malformed(_))
        ));
        assert!(matches!(
            answered(json(507, "{}"), |client| client.connections(drop)),
            Err(ControllerError::TooLarge)
        ));
    }

    // B30: an answer that is not a WebSocket is refused.
    #[test]
    fn b30_the_handshake_is_checked() {
        let answer = b"HTTP/1.1 101 Switching Protocols\r\nsec-websocket-accept: x\r\n\r\n";
        assert!(matches!(
            answered(answer.to_vec(), |client| client.stream().map(drop)),
            Err(ControllerError::Malformed(_))
        ));
    }

    // B30: the closer ends a read that waits, and dropping the stream hangs up
    // although the closer is still there.
    #[test]
    fn b30_a_stream_can_be_ended() {
        let dir = TestDir::new("controller");
        let (client, listener) = client(&dir);
        let (hung_up, server_saw) = mpsc::channel();
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().expect("a connection");
                read_request(&mut stream);
                stream
                    .write_all(&upgraded(&[text(&list(""))]))
                    .expect("the answer is read");
                let mut rest = Vec::new();
                stream.read_to_end(&mut rest).expect("an orderly end");
                hung_up.send(rest).expect("the test listens");
            }
        });
        let (mut stream, closer) = client.stream().expect("the stream opens");
        stream.next_traffic().expect("a first list");
        let waiting = thread::spawn(move || stream.next_traffic());
        closer.close();
        assert!(matches!(
            waiting.join().expect("the reader finishes"),
            Err(ControllerError::Ended)
        ));
        assert!(server_saw.recv().expect("an end").is_empty());

        let (stream, _closer) = client.stream().expect("the stream opens");
        drop(stream);
        assert!(server_saw.recv().expect("an end").is_empty());
        server.join().expect("the server finishes");
    }
}
