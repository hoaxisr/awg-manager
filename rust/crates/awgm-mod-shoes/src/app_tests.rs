//! The module against a fake core, a stand-in shoes and its fake controller.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener as StdListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use awgm_proto::events::{CoreEvent, HookName};
use awgm_proto::manifest::{Capability, Manifest, stamp};
use awgm_proto::testkit::{FakeCore, Recorded};
use awgm_proto::{HEADER_CORE_VERSION, VERSION, env as ev};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use super::*;
use crate::controller::ControllerError;
use crate::data::{ListRanges, Net};
use crate::firc::Firc;
use crate::lists::Lists;
use crate::process::Host;
use crate::testdir::TestDir;
#[path = "card_tests.rs"] mod card_tests;
/// Serves until SIGTERM, says so on a start and a SIGHUP, and notes both. On
/// SIGUSR1 it says what the file `say` has. A file `fail` makes a start print it
/// and exit, but not the tenth: a module that starts shoes on and on ends up with
/// one that serves, which no such test wants. `refuse` makes `check` fail and
/// `pause` stops the next one until `paused`, its new name, is removed.
const SHOES: &str = r#"D=$(dirname "$0")/../..
case "$1" in
-V) echo >> "$D/asked"; echo 'shoes 0.3.8-awgm.4+gtest' ;;
check)
  if [ -f "$D/pause" ]; then mv "$D/pause" "$D/paused"; while [ -f "$D/paused" ]; do sleep 0.02; done; fi
  if [ -f "$D/refuse" ]; then cat "$D/refuse" >&2; exit 1; fi ;;
*)
  echo $$ >> "$D/starts"
  if [ -f "$D/run/selections.json" ]; then cp "$D/run/selections.json" "$D/given"; else : > "$D/given"; fi
  if [ -f "$D/fail" ] && [ $(wc -l <"$D/starts") -lt 10 ]; then cat "$D/fail"; exit 1; fi
  trap 'echo >> "$D/hups"; [ -f "$D/unsaved" ] && cat "$D/unsaved"; if [ -f "$D/reject" ]; then cat "$D/reject"; else echo "Servers ready"; fi' HUP
  trap 'cat "$D/say"' USR1
  trap '[ -z "$S" ] || kill $S; exit 0' TERM
  if [ -f "$D/slow" ]; then : > "$D/slowed"; fi
  while [ -f "$D/slow" ]; do sleep 0.02; done
  echo 'Servers ready'; printf 1 >"/dev/fd/$3"
  while :; do sleep 30 >/dev/null 2>&1 & S=$!; wait $S; kill $S 2>/dev/null; done ;;
esac"#;

/// `/proxies` of the fake controller, unless a file `proxies` has another.
const PROXIES: &str = r#"{"proxies":{
  "t-aaaaaa":{"type":"Direct","name":"t-aaaaaa","history":[{"time":"2026-01-01T00:00:00Z","delay":41}]},
  "auto":{"type":"Selector","name":"auto","now":"via.t-aaaaaa","all":["via.t-aaaaaa","via.t-bbbbbb"],"history":[]}}}"#;

struct H {
    d: TestDir,
    fake: FakeCore,
    env: HashMap<&'static str, String>,
    published: mpsc::UnboundedReceiver<String>,
    controller: std::sync::mpsc::Receiver<(String, String)>,
    /// The open change streams of the rule lists.
    streams: Streams,
    revision: std::cell::Cell<u64>,
    words: std::cell::Cell<u64>,
    /// What the module takes for the time.
    clock: Arc<Mutex<Now>>,
}

type Now = Box<dyn Fn() -> (SystemTime, Instant) + Send>;

type Streams = Arc<Mutex<Vec<UnixStream>>>;

/// One change notice as a WebSocket message.
fn notice(mut stream: &UnixStream, revision: u64) {
    let text = json!({"revision": revision.to_string(), "ruleSets": []}).to_string();
    let _ = stream.write_all(&[0x81, text.len() as u8]);
    let _ = stream.write_all(text.as_bytes());
}

/// What a broken module never does ends the test, not the run of all of them.
/// Far more than any of it takes.
const LIMIT: Duration = Duration::from_secs(30);

async fn within<T>(what: &str, wait: impl Future<Output = T>) -> T {
    match tokio::time::timeout(LIMIT, wait).await {
        Ok(done) => done,
        Err(_) => panic!("{what} did not come in {LIMIT:?}"),
    }
}

struct Running {
    task: JoinHandle<u8>,
    stop: oneshot::Sender<()>,
}

impl Running {
    async fn stop(self) -> u8 {
        self.stop.send(()).expect("runs");
        self.task.await.expect("no panic")
    }
}

/// Answers like the controller of shoes: the accepted file is the live one.
fn controller(run: PathBuf, streams: Streams) -> std::sync::mpsc::Receiver<(String, String)> {
    let listener = StdListener::bind(run.join("clash.sock")).expect("a free socket");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // The generation shoes runs and the hash of its file.
        let mut accepted = (0, String::new());
        for stream in listener.incoming() {
            let mut stream = stream.expect("a connection");
            let mut reader = BufReader::new(stream.try_clone().expect("a second handle"));
            let mut request = String::new();
            reader.read_line(&mut request).expect("a request line");
            let (mut line, mut length) = (String::new(), 0);
            while line != "\r\n" {
                line.clear();
                reader.read_line(&mut line).expect("a header line");
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().expect("a length");
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).expect("a body");
            let path = request.trim_end().trim_end_matches(" HTTP/1.1").to_owned();
            let body = String::from_utf8(body).expect("text");
            // A file `sets` holds what `GET /shoes/rule-sets` answers.
            let mut sets = std::fs::read_to_string(run.join("../sets")).ok();
            let mut said = body.clone();
            if path == "GET /shoes/rule-sets" {
                // A file `unlisted` fails one of these for each byte it has.
                let fails = std::fs::read(run.join("../unlisted")).unwrap_or_default();
                if let Some(left) = fails.get(1..) {
                    std::fs::write(run.join("../unlisted"), left).expect("written");
                    sets = None;
                }
                // The revision it is answered with.
                let sets = sets.iter().map(|s| serde_json::from_str(s).expect("json"));
                said = sets
                    .map(|s: Value| s["revision"].as_str().expect("text").to_owned())
                    .collect();
            }
            let _ = tx.send((path.clone(), said));
            if path.starts_with("PUT /proxies/") {
                // What the data file has when a choice comes; a file `hold`
                // keeps the answer back.
                let _ = std::fs::copy(run.join("../data/shoes.json"), run.join("../at_put"));
                while run.join("../hold").exists() {
                    std::thread::yield_now();
                }
            }
            if path == "GET /shoes/rule-sets/changes"
                && let Some(sets) = &sets
            {
                // Whoever looks for the stream waits until it is there.
                let mut streams = streams.lock().expect("no panic");
                let _ = stream.write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\n\
                      Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n",
                );
                let sets: Value = serde_json::from_str(sets).expect("json");
                let revision = sets["revision"].as_str().expect("text");
                notice(&stream, revision.parse().expect("a number"));
                streams.push(stream);
                continue;
            }
            // A file `unread` fails one status read, after as many as it says.
            let skip = std::fs::read_to_string(run.join("unread"))
                .ok()
                .filter(|_| path == "GET /configs")
                .map(|n| n.parse().unwrap_or(0));
            match skip {
                Some(0) => std::fs::remove_file(run.join("unread")).expect("removed"),
                Some(n) => {
                    std::fs::write(run.join("unread"), (n - 1).to_string()).expect("written");
                }
                None => {}
            }
            let (status, answer) = if skip == Some(0) {
                ("503 Service Unavailable", String::new())
            } else if path == "GET /configs" {
                let yaml = std::fs::read(run.join("shoes.yaml")).unwrap_or_default();
                let sha: String = Sha256::digest(yaml)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                // With a file `waits` shoes has not read the live file yet.
                // With `reject` the latest attempt read it and failed.
                let waits = run.join("../waits").exists();
                let refused =
                    !waits && run.join("../reject").exists() && run.join("../hups").exists();
                // A file `again` is a reload shoes made of itself.
                let again = std::fs::remove_file(run.join("../again")).is_ok();
                if !waits && !refused && accepted.1 != sha {
                    accepted = (accepted.0 + 1, sha.clone());
                } else if again {
                    accepted.0 += 1;
                }
                let last = refused.then(|| {
                    let error = json!({"stage": "prepare", "kind": "other"});
                    json!({"applied": false, "configSha256": [sha], "error": error})
                });
                let reload = json!({"generation": accepted.0, "configSha256": [accepted.1],
                                    "attempts": u8::from(refused), "last": last});
                ("200 OK", json!({ "shoesReload": reload }).to_string())
            } else if path == "GET /shoes/rule-sets" {
                match sets {
                    Some(sets) => ("200 OK", sets),
                    None => ("503 Service Unavailable", String::new()),
                }
            } else if path == "GET /proxies" {
                let other = std::fs::read_to_string(run.join("../proxies"));
                ("200 OK", other.unwrap_or_else(|_| PROXIES.to_owned()))
            } else if path.starts_with("GET /proxies/") {
                ("200 OK", r#"{"delay":57}"#.to_owned())
            } else if path.starts_with("PUT /proxies/")
                // A file `stuck` names a member that is refused.
                && std::fs::read_to_string(run.join("../stuck")).is_ok_and(|m| body.contains(&m))
            {
                ("500 Internal Server Error", String::new())
            } else if path.starts_with("GET /group/") {
                ("200 OK", r#"{"via.t-aaaaaa":12}"#.to_owned())
            } else {
                ("204 No Content", String::new())
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    rx
}

fn iface(description: &str) -> Value {
    json!({"id": "OpkgTun0", "type": "OpkgTun", "description": description, "state": "up",
           "linkUp": true, "conf": "running", "address": "172.18.0.1", "kernel": "opkgtun0"})
}

/// The tunnel of `MODULES.md` §1 under these ids, each with this kernel device.
fn tunnels(list: &[(&str, Option<&str>)]) -> Value {
    let base: Value =
        serde_json::from_str(include_str!("../../awgm-proto/testdata/tunnel.json")).expect("json");
    Value::Array(
        list.iter()
            .map(|(id, kernel)| {
                let mut t = base.clone();
                t["id"] = json!(id);
                t["name"] = json!(format!("name of {id}"));
                t["link"] = kernel.map_or(Value::Null, |k| json!({"ndms": "X", "kernel": k}));
                t
            })
            .collect(),
    )
}

fn model(changes: Value) -> Value {
    let mut value = serde_json::to_value(crate::data::Model::default()).expect("serializes");
    for (key, change) in changes.as_object().expect("an object") {
        value[key] = change.clone();
    }
    value
}

fn one_rule() -> Value {
    model(json!({"rules": [{"ipCidrs": ["203.0.113.0/24"], "target": {"tunnel": "t-aaaaaa"}}]}))
}

fn alive(pid: &str) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(pid.parse().expect("a pid"), 0) == 0 }
}

fn right_time() -> (SystemTime, Instant) {
    (SystemTime::now(), Instant::now())
}

impl H {
    /// The right is nobody's; no tunnel is known but `t-aaaaaa`.
    async fn new() -> H {
        let d = TestDir::new("app");
        for dir in ["data", "run", "mod/bin"] {
            std::fs::create_dir_all(d.path().join(dir)).expect("a directory");
        }
        let script = d.script("shoes", SHOES);
        std::fs::rename(script, d.path().join("mod/bin/shoes")).expect("moved");
        let fake = FakeCore::start(&d.path().join("c.sock")).await;
        let p = |s: &str| d.path().join(s).to_string_lossy().into_owned();
        let env = HashMap::from([
            (ev::CORE_SOCK, p("c.sock")),
            (ev::MODULE_SOCK, p("m.sock")),
            (ev::MODULE_DIR, p("mod")),
            (ev::DATA_FILE, p("data/shoes.json")),
            (ev::RUN_DIR, p("run")),
            (ev::CORE_VERSION, VERSION.to_owned()),
        ]);
        let (tx, published) = mpsc::unbounded_channel();
        fake.on("POST", "/events", move |r| {
            let _ = r.body["resource"].as_str().filter(|r| *r != publish::CARD).map(|r| tx.send(r.to_owned()));
        });
        fake.rule("GET", "/exclusive", 200, json!({"group": "routing"}));
        fake.rule("POST", "/exclusive", 204, Value::Null);
        fake.rule("DELETE", "/exclusive", 204, Value::Null);
        fake.rule(
            "GET",
            "/tunnels",
            200,
            tunnels(&[("t-aaaaaa", Some("nwg0"))]),
        );
        fake.rule("GET", "/ndms/interfaces", 200, json!([]));
        fake.rule("GET", "/ndms/rci/ip/route", 200, json!([]));
        fake.rule("GET", "/ndms/rci/ipv6/route", 200, json!([]));
        // The addresses of B68 are there already: an enable has none to add.
        fake.rule("GET", "/ndms/rci/ntp", 200, json!({"server": NTP[..2]}));
        fake.rule(
            "POST",
            "/ndms/interfaces",
            201,
            json!({"id": "OpkgTun0", "kernel": "opkgtun0"}),
        );
        fake.rule("DELETE", "/ndms/interfaces", 204, Value::Null);
        fake.rule("POST", "/ndms/write", 200, json!({"replies": []}));
        let f = fake.clone();
        fake.on("POST", "/ndms/interfaces", move |_| {
            f.rule(
                "GET",
                "/ndms/interfaces",
                200,
                json!([iface("AWG Manager shoes [awgm:shoes/tun]")]),
            );
        });
        let streams = Streams::default();
        let controller = controller(d.path().join("run"), Arc::clone(&streams));
        H {
            d,
            fake,
            env,
            published,
            controller,
            streams,
            revision: std::cell::Cell::new(0),
            words: std::cell::Cell::new(0),
            clock: Arc::new(Mutex::new(Box::new(right_time))),
        }
    }

    /// The router was just started and no time server has answered yet.
    fn clock_unset(&self) {
        self.clock_at(|| (UNIX_EPOCH + Duration::from_secs(50), Instant::now()));
    }

    fn clock_at(&self, now: impl Fn() -> (SystemTime, Instant) + Send + 'static) {
        *self.clock.lock().expect("no panic") = Box::new(now);
    }

    /// Waits until shoes was started `count` times.
    async fn started_in_all(&mut self, count: usize) {
        while self.starts().len() < count {
            self.changed().await;
        }
    }

    /// Sends the event of a set clock and one of a tunnel, and waits until both
    /// are dealt with.
    async fn clock_set(&self) {
        self.fake.emit(CoreEvent::ClockSet {});
        self.events(1).await;
    }

    async fn holder() -> H {
        let h = H::new().await;
        h.hold();
        h
    }

    fn hold(&self) {
        self.fake.rule(
            "GET",
            "/exclusive",
            200,
            json!({"group": "routing", "holder": "shoes"}),
        );
    }

    fn path(&self, name: &str) -> PathBuf {
        self.d.path().join(name)
    }

    fn store(&self, model: &Value) {
        let data = json!({"schema": 1, "model": model, "owned": {"tun": null, "routes": []}});
        std::fs::write(self.path("data/shoes.json"), data.to_string()).expect("written");
    }

    fn data(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.path("data/shoes.json")).expect("a file"))
            .expect("json")
    }

    fn yaml(&self) -> String {
        std::fs::read_to_string(self.path("run/shoes.yaml")).expect("a configuration")
    }

    /// What shoes reports of its lists from now on: `(name, ipv4, omitted)`.
    /// The open streams are told.
    fn lists(&self, lists: &[(&str, &[String], u64)]) {
        let sets: Vec<Value> = lists
            .iter()
            .map(|(name, ipv4, omitted)| {
                json!({"name": name, "revision": "x", "omitted": omitted, "ipv4": ipv4, "ipv6": []})
            })
            .collect();
        self.revise(sets.into());
    }

    fn revise(&self, sets: Value) {
        let revision = self.revision.get() + 1;
        self.revision.set(revision);
        let answer = json!({"revision": revision.to_string(), "ruleSets": sets});
        // Whole at once: the module can be reading them.
        std::fs::write(self.path("sets.new"), answer.to_string()).expect("written");
        std::fs::rename(self.path("sets.new"), self.path("sets")).expect("moved");
        for stream in self.streams.lock().expect("no panic").iter() {
            notice(stream, revision);
        }
    }

    /// The route commands since the `from`-th command: `+` adds, `-` removes.
    fn route_changes(&self, from: usize) -> Vec<String> {
        self.commands()[from..]
            .iter()
            .filter_map(|c| {
                let route = &c["ip"]["route"];
                let sign = if route["no"] == true { '-' } else { '+' };
                let network = route["network"].as_str()?;
                Some(format!("{sign}{network}/{}", route["mask"].as_str()?))
            })
            .collect()
    }

    /// Waits until `wanted` holds of the state and nothing is left to write.
    async fn written(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        self.state_where(|s| wanted(s) && s["pendingRoutes"] == 0)
            .await
    }

    fn starts(&self) -> Vec<String> {
        let starts = std::fs::read_to_string(self.path("starts")).unwrap_or_default();
        starts.lines().map(str::to_owned).collect()
    }

    fn hups(&self) -> usize {
        std::fs::read_to_string(self.path("hups")).map_or(0, |s| s.lines().count())
    }

    fn spawn(&self) -> Running {
        let env = self.env.clone();
        let (stop, rx) = oneshot::channel::<()>();
        let firc = Firc {
            program: self.path("fircd"),
            config: self.path("firc.conf"),
            lock: self.path("fircd.lock"),
        };
        let clock = Arc::clone(&self.clock);
        let now = move || clock.lock().expect("no panic")();
        let task = tokio::spawn(run(move |k| env.get(k).cloned(), firc, now, async move {
            let _ = rx.await;
        }));
        Running { task, stop }
    }

    /// The module after its `POST /ready`.
    async fn started(&self) -> Running {
        let mut ready = self.hits("POST", "/ready");
        let mut m = self.spawn();
        tokio::select! {
            _ = ready.recv() => {}
            c = &mut m.task => panic!("the module ended before ready: {c:?}"),
        }
        m
    }

    fn hits(&self, method: &str, path: &str) -> mpsc::UnboundedReceiver<Recorded> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.fake.on(method, path, move |r| {
            let _ = tx.send(r.clone());
        });
        rx
    }

    fn requests(&self) -> Vec<String> {
        self.fake
            .requests()
            .iter()
            .map(|r| format!("{} {}", r.method, r.path))
            .collect()
    }

    fn count(&self, request: &str) -> usize {
        self.requests().iter().filter(|r| *r == request).count()
    }

    /// Every command of every `POST /ndms/write` so far.
    fn commands(&self) -> Vec<Value> {
        self.fake
            .requests()
            .iter()
            .filter(|r| r.path == "/ndms/write")
            .flat_map(|r| r.body["cmds"].as_array().expect("commands").clone())
            .collect()
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        version: Option<&str>,
        body: &str,
    ) -> (u16, Value) {
        let s = tokio::net::UnixStream::connect(self.path("m.sock"))
            .await
            .expect("the module listens");
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s))
            .await
            .expect("http");
        tokio::spawn(conn);
        let uri = format!("/api/m/shoes/{path}");
        let mut req = hyper::Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "localhost");
        if let Some(v) = version {
            req = req.header(HEADER_CORE_VERSION, v);
        }
        let req = req
            .body(Full::new(Bytes::from(body.to_owned())))
            .expect("a request");
        let resp = tx.send_request(req).await.expect("an answer");
        let status = resp.status().as_u16();
        let b = resp.into_body().collect().await.expect("a body").to_bytes();
        let body = if b.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&b).expect("json")
        };
        (status, body)
    }

    /// Sends a request whose answer is not waited for.
    fn ask(&self, method: &str, path: &str, body: &Value) -> UnixStream {
        let mut client = UnixStream::connect(self.path("m.sock")).expect("the module listens");
        let body = body.to_string();
        write!(
            client,
            "{method} /api/m/shoes/{path} HTTP/1.1\r\nhost: localhost\r\n\
             {HEADER_CORE_VERSION}: {VERSION}\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
        .expect("sent");
        client
    }

    /// The client goes away, and the module has seen it: the answer to a later
    /// request takes several turns of its loop.
    async fn hang_up(&self, client: UnixStream) {
        drop(client);
        for _ in 0..3 {
            assert_eq!(self.get("state").await.0, 200);
        }
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        self.call("GET", path, Some(VERSION), "").await
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.call("POST", path, Some(VERSION), &body.to_string())
            .await
    }

    async fn put_model(&self, model: &Value) -> (u16, Value) {
        self.call("PUT", "model", Some(VERSION), &model.to_string())
            .await
    }

    /// The state once `wanted` holds. A start of shoes ends with its readiness or
    /// its exit, and the publication of either is waited for. Otherwise the
    /// module has only what it was told before: when it is through with that and
    /// the state is still another one, the test fails. A test that expects
    /// something from outside waits for that first ([`H::settled`],
    /// [`H::listed`]).
    async fn state_where(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        let mut before = Value::Null;
        loop {
            let (status, state) = self.get("state").await;
            assert_eq!(status, 200, "{state}");
            if wanted(&state) {
                return state;
            }
            if state["running"] == true && state["ready"] == false {
                self.changed().await;
                continue;
            }
            let mut seen = state.clone();
            seen["ruleCacheError"].take();
            assert_ne!(seen, before, "nothing is left to change the state");
            before = seen;
            if state["running"] == true {
                self.heard().await;
            } else {
                self.events(1).await;
            }
        }
    }

    /// The next publication of the state.
    async fn changed(&mut self) {
        within("a publication of the state", async {
            while self.published.recv().await.expect("a publication") != "shoes.state" {}
        })
        .await;
    }

    /// Waits until the module has dealt with all it was told, by one more line of
    /// a shoes that serves. Unlike an event it gives no reason to converge.
    async fn heard(&mut self) {
        let word = format!("word-{}", self.words.replace(self.words.get() + 1));
        let line = format!(
            "Remote rule cache not saved for {word}: x; validated rules remain available in memory\n"
        );
        std::fs::write(self.path("say"), line).expect("written");
        let pid = self.starts().pop().expect("a shoes");
        // SAFETY: the shoes of this test, which has said that it is ready.
        unsafe { libc::kill(pid.parse().expect("a pid"), libc::SIGUSR1) };
        while self.get("state").await.1["ruleCacheError"]["list"] != word {
            self.changed().await;
        }
    }

    async fn serving(&mut self) -> Value {
        self.state_where(|s| s["ready"] == true).await
    }

    /// Sends `count` tunnel events and waits until the module has dealt with
    /// them: one more shows that the one before it is done.
    async fn events(&self, count: usize) {
        let mut seen = self.hits("GET", "/exclusive");
        for _ in 0..=count {
            self.fake.emit(CoreEvent::TunnelChanged {
                id: "t-aaaaaa".parse().expect("an id"),
            });
        }
        for _ in 0..=count {
            within("a convergence", seen.recv())
                .await
                .expect("a convergence");
        }
    }

    /// Waits until the module has read the status of shoes `reads` more times
    /// and has dealt with the last answer: a start takes one, a reload two.
    async fn settled(&self, reads: usize) {
        for _ in 0..reads {
            self.asked("GET /configs").await;
        }
        self.events(1).await;
    }

    /// Waits until the module has asked the controller for this.
    async fn asked(&self, wanted: &str) {
        within(wanted, async {
            while !self.controller.try_iter().any(|(r, _)| r == wanted) {
                tokio::task::yield_now().await;
            }
        })
        .await;
    }

    /// Waits until the ranges of the lists as they are now are with the module: it
    /// reads them again when that is done, for a new revision of the same.
    async fn listed(&mut self) {
        self.serving().await;
        let followed = !self.streams.lock().expect("no panic").is_empty();
        assert!(followed, "the lists are not followed");
        self.listed_now().await;
        let sets = std::fs::read(self.path("sets")).expect("the lists");
        let sets: Value = serde_json::from_slice(&sets).expect("json");
        self.revise(sets["ruleSets"].clone());
        self.listed_now().await;
    }

    /// Waits until the module was answered with the lists as they are now. A read
    /// of what was there before does not count.
    async fn listed_now(&self) {
        let now = self.revision.get();
        within("a read of the lists", async {
            while !(self.controller.try_iter())
                .any(|(r, said)| r == "GET /shoes/rule-sets" && said.parse() == Ok(now))
            {
                tokio::task::yield_now().await;
            }
        })
        .await;
    }
}

// B38. Mutations: another resource in the manifest or the code, a right more
// or less, another title, lock, page or menu item: red.
#[test]
fn b38_the_manifest_matches_the_code() {
    let m = Manifest::parse(&stamp(include_bytes!("../manifest.json"), VERSION).expect("stamps"))
        .expect("valid");
    assert_eq!(m.name.as_str(), NAME);
    assert_eq!(m.bin, env!("CARGO_PKG_NAME"));
    assert_eq!(m.resources, [manager::MODEL, manager::STATE, manager::CARD]);
    assert_eq!(
        m.capabilities,
        [
            Capability::TunnelsRead,
            Capability::NdmsRead,
            Capability::NdmsWrite
        ]
    );
    assert_eq!(m.schema, SCHEMA);
    let v: Value = serde_json::from_slice(include_bytes!("../manifest.json")).expect("json");
    assert_eq!(
        v["executors"],
        json!([{"name": "shoes", "path": "bin/shoes"}])
    );
    assert_eq!(
        v["exclusive"],
        json!({"group": "routing", "locks": [{"path": "/tmp/firc/fircd.lock", "title": "FIRC"}]})
    );
    let lock = &v["exclusive"]["locks"][0];
    assert_eq!(Firc::default().lock.to_str(), lock["path"].as_str());
    assert_eq!(crate::firc::TITLE, lock["title"]);
    assert_eq!(
        v["menu"],
        json!([{"section": "rules", "id": "engine", "href": "/engine/shoes",
                "label": {"ru": "Маршрутизация", "en": "Routing"}, "order": 10}])
    );
    // The user looks for the component by the name of its page.
    assert_eq!(v["title"], v["menu"][0]["label"]);
    assert_eq!(m.ui.routes, ["/engine/shoes"]);
}

// B39, B43. Without the right nothing is started or made; the socket is 0600
// before `ready`.
#[tokio::test]
async fn b39_start_order_without_the_right() {
    let h = H::new().await;
    let sock = h.path("m.sock");
    std::fs::write(&sock, b"old").expect("written");
    let (tx, mut seen) = mpsc::unbounded_channel();
    h.fake.on("POST", "/ready", move |_| {
        let m = std::fs::metadata(&sock)
            .ok()
            .map(|m| (m.file_type().is_socket(), m.permissions().mode() & 0o777));
        let _ = tx.send(m);
    });
    let m = h.started().await;
    assert_eq!(seen.try_recv().expect("ready"), Some((true, 0o600)));
    assert_eq!(
        h.requests(),
        [
            "GET /events",
            "GET /exclusive",
            "GET /ndms/interfaces",
            "POST /ready"
        ]
    );
    assert_eq!(m.stop().await, exit::OK);
    assert!(h.starts().is_empty());
    assert!(!h.path("data/shoes.json").exists());
}

// B49, B52: the DNS address for clients is there before the first enable and
// after a disable, without an interface.
#[tokio::test]
async fn b52_the_dns_address_is_told_while_routing_is_off() {
    let h = H::new().await;
    let m = h.started().await;
    give_the_right(&h);
    for enabled in [false, true] {
        if enabled {
            assert_eq!(h.post("enable", json!({})).await.0, 204);
            assert!(h.get("state").await.1["interface"].is_object());
            assert_eq!(h.post("disable", json!({})).await.0, 204);
        }
        let state = h.get("state").await.1;
        assert_eq!(
            (&state["running"], &state["interface"]),
            (&json!(false), &Value::Null)
        );
        assert_eq!(state["clientDns"], "172.18.0.2");
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B39. SIGTERM stops shoes and leaves the interface, the routes and the right.
#[tokio::test]
async fn b39_stop_leaves_the_interface_and_the_right() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    assert!(alive(&h.starts()[0]));
    assert_eq!(m.stop().await, exit::OK);
    assert!(!alive(&h.starts()[0]));
    assert!(!h.requests().iter().any(|r| r.starts_with("DELETE")));
    assert!(h.commands().iter().all(|c| c["ip"]["route"]["no"] != true));
}

// B39. A request whose body never comes does not hold the exit up. Mutation:
// `server.close().await`: the test hangs.
#[tokio::test]
async fn b39_a_request_in_flight_does_not_delay_the_exit() {
    let h = H::new().await;
    let m = h.started().await;
    let mut client = UnixStream::connect(h.path("m.sock")).expect("the module listens");
    write!(
        client,
        "PUT /api/m/shoes/model HTTP/1.1\r\nhost: localhost\r\n{HEADER_CORE_VERSION}: {VERSION}\r\n\
         content-length: 2\r\nexpect: 100-continue\r\n\r\n"
    )
    .expect("sent");
    // The answer comes when the handler asks for the body.
    let (client, asked) = tokio::task::spawn_blocking(move || {
        let mut asked = [0; 25];
        client.read_exact(&mut asked).expect("an answer");
        (client, asked)
    })
    .await
    .expect("no panic");
    assert_eq!(&asked, b"HTTP/1.1 100 Continue\r\n\r\n");
    assert_eq!(m.stop().await, exit::OK);
    drop(client);
}

// B39. Exit codes.
#[tokio::test]
async fn b39_exit_codes() {
    let h = H::new().await;
    let get = |k: &str| {
        if k == ev::MODULE_SOCK {
            None
        } else {
            h.env.get(k).cloned()
        }
    };
    assert_eq!(
        run(get, Firc::default(), right_time, std::future::pending()).await,
        exit::CONFIG
    );
    for bytes in [
        &br#"{"schema":1,"model":"#[..],
        br#"{"schema":2}"#,
        br#"{"schema":1,"enabled":true}"#,
    ] {
        std::fs::write(h.path("data/shoes.json"), bytes).expect("written");
        let get = |k: &str| h.env.get(k).cloned();
        assert_eq!(
            run(get, Firc::default(), right_time, std::future::pending()).await,
            exit::CONFIG
        );
        assert_eq!(
            std::fs::read(h.path("data/shoes.json")).expect("a file"),
            bytes
        );
    }
    assert!(h.requests().is_empty());
    std::fs::remove_file(h.path("data/shoes.json")).expect("removed");
    for (status, code) in [(409, exit::CONFIG), (500, exit::CORE_GONE)] {
        h.fake.rule(
            "POST",
            "/ready",
            status,
            json!({"code": "x", "message": "m"}),
        );
        assert_eq!(h.spawn().task.await.expect("no panic"), code, "{status}");
    }
    h.fake.rule("POST", "/ready", 204, Value::Null);
    let m = h.started().await;
    h.fake.refuse_events(true);
    h.fake.drop_events();
    assert_eq!(m.task.await.expect("no panic"), exit::CORE_GONE);
}

// B40: a line of shoes keeps its own prefix.
#[test]
fn b40_lines_of_shoes_are_journal_lines() {
    let (tx, rx) = std::sync::mpsc::channel();
    let host = manager::test_host(tx);
    awgm_proto::log::take_lines();
    host.log("I shoes: Servers ready");
    assert_eq!(awgm_proto::log::take_lines(), ["I shoes: Servers ready"]);
    assert!(rx.try_recv().is_err());
}

// B43, B50, B51: the holder gets the interface, set up as 2.x does, shoes on it
// and, once shoes answers, the routes, each written down before it is asked for.
#[tokio::test]
async fn b50_b51_the_holder_brings_up_the_interface_shoes_and_routes() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let (tx, mut at_write) = mpsc::unbounded_channel();
    let data = h.path("data/shoes.json");
    h.fake.on("POST", "/ndms/write", move |r| {
        let _ = tx.send((
            r.body.clone(),
            std::fs::read_to_string(&data).expect("a file"),
        ));
    });
    let m = h.started().await;
    let state = h.serving().await;
    assert_eq!(
        state["interface"],
        json!({"id": "OpkgTun0", "kernel": "opkgtun0"})
    );
    assert_eq!(state["clientDns"], "172.18.0.2");
    assert_eq!(state["right"]["held"], true);
    assert_eq!(state["engine"]["version"], "0.3.8-awgm.4");
    assert_eq!(state["missing"], json!(["desyncReset", "bandwidthTest"]));
    assert!(h.yaml().contains("device_name: \"opkgtun0\""));
    assert!(h.yaml().contains("bind_interface: \"nwg0\""));
    let create = h
        .fake
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.path == "/ndms/interfaces")
        .expect("made");
    assert_eq!(
        create.body,
        json!({"class": "OpkgTun", "ownId": "tun", "description": "AWG Manager shoes"})
    );

    // The IPv4 settings, the IPv6 ones and the rest.
    let mut cmds = Vec::new();
    for _ in 0..3 {
        let (write, _) = at_write.try_recv().expect("the settings");
        cmds.extend(write["cmds"].as_array().expect("commands").clone());
    }
    let setup = json!({ "cmds": cmds });
    let set = |v: Value| json!({"interface": {"OpkgTun0": v}});
    let parse = |line: &str| json!({ "parse": line });
    assert_eq!(
        setup["cmds"],
        json!([
            set(json!({"security-level": {"public": true}})),
            set(json!({"ip": {"address": {"no": true}}})),
            set(json!({"ip": {"address": {"address": "172.18.0.1", "mask": "255.255.255.252"}}})),
            set(json!({"ipv6": {"address": [{"no": true}, {"block": "fdfe:dcba:9876::1/128"}]}})),
            parse("access-list _WEBADMIN_OpkgTun0 permit ip 0.0.0.0 0.0.0.0 0.0.0.0 0.0.0.0"),
            parse("interface OpkgTun0 ip access-group _WEBADMIN_OpkgTun0 in"),
            parse("access-list _WEBADMIN_OpkgTun0 auto-delete"),
            parse("ipv6 access-list _WEBADMIN_OpkgTun0 permit ipv6 ::/0 ::/0"),
            parse("interface OpkgTun0 ipv6 access-group _WEBADMIN_OpkgTun0 in"),
            parse("ipv6 access-list _WEBADMIN_OpkgTun0 auto-delete"),
            set(json!({"ip": {"mtu": 1500, "tcp": {"adjust-mss": {"pmtu": true}}}})),
            set(json!({"up": true})),
        ])
    );
    let (routes, at) = at_write.try_recv().expect("the routes");
    assert_eq!(routes["cmds"].as_array().expect("commands").len(), 3);
    let at: Value = serde_json::from_str(&at).expect("json");
    let all = json!(["198.18.0.0/15", "203.0.113.0/24", "fc00::/18"]);
    assert_eq!(at["owned"], json!({"tun": "OpkgTun0", "routes": all, "ntp": []}));

    // A change of the model: the route that is gone is removed, the new one added.
    h.settled(1).await;
    let before = h.commands().len();
    let changed = model(json!({"rules": [{"ipCidrs": ["192.0.2.0/24"], "target": "block"}]}));
    assert_eq!(h.put_model(&changed).await.0, 204);
    h.settled(2).await;
    let new = h.commands().split_off(before);
    assert_eq!(
        new,
        [
            json!({"ip": {"route": {"interface": "OpkgTun0", "no": true, "network": "203.0.113.0", "mask": "255.255.255.0"}}}),
            json!({"ip": {"route": {"interface": "OpkgTun0", "auto": true, "reject": true, "network": "192.0.2.0", "mask": "255.255.255.0", "comment": "awgm shoes"}}}),
        ]
    );
    assert_eq!(
        h.data()["owned"]["routes"],
        json!(["192.0.2.0/24", "198.18.0.0/15", "fc00::/18"])
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B43: a busy lock and a lock that cannot be opened keep shoes off; the module
// keeps serving.
#[tokio::test]
async fn b43_a_lock_keeps_shoes_off() {
    let h = H::new().await;
    h.fake.rule(
        "GET",
        "/exclusive",
        409,
        json!({"code": "conflict", "message": "busy", "details": {"lock": "FIRC"}}),
    );
    let m = h.started().await;
    let state = h.get("state").await.1;
    assert_eq!(
        state["right"],
        json!({"held": true, "holder": "shoes", "lock": "FIRC", "error": null})
    );
    assert_eq!(
        (&state["lastError"]["code"], &state["running"]),
        (&json!("shoes.lock_held"), &json!(false))
    );
    h.fake.rule(
        "GET",
        "/exclusive",
        500,
        json!({"code": "internal", "message": "cannot open"}),
    );
    h.events(1).await;
    let state = h.get("state").await.1;
    assert_eq!(state["lastError"]["code"], "shoes.right_unavailable");
    assert_eq!(state["right"]["error"], "cannot open");
    assert!(h.starts().is_empty());
    assert_eq!(h.count("POST /ndms/interfaces"), 0);
    assert_eq!(h.get("model").await.0, 200);
    assert_eq!(m.stop().await, exit::OK);
}

// B43: the right is lost: shoes stops, the routes and the interface go.
#[tokio::test]
async fn b43_losing_the_right_removes_everything() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    h.serving().await;
    h.fake.rule(
        "GET",
        "/exclusive",
        200,
        json!({"group": "routing", "holder": "other"}),
    );
    let before = h.commands().len();
    h.events(1).await;
    assert!(!alive(&h.starts()[0]));
    let gone = h.commands().split_off(before);
    assert_eq!(gone.len(), 3, "{gone:?}");
    assert!(
        gone.iter()
            .all(|c| c["ip"]["route"]["no"] == true || c["ipv6"]["route"]["no"] == true)
    );
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 1);
    assert_eq!(h.data()["owned"], json!({"tun": null, "routes": [], "ntp": []}));
    let state = h.get("state").await.1;
    assert_eq!(state["running"], false);
    assert_eq!(state["right"]["holder"], "other");
    assert_eq!(m.stop().await, exit::OK);
}

// B44: what keeps enable from starting shoes is passed on.
#[tokio::test]
async fn b44_enable_passes_refusals_on() {
    let h = H::new().await;
    let m = h.started().await;
    std::fs::rename(h.path("mod/bin/shoes"), h.path("kept")).expect("moved");
    let (status, body) = h.post("enable", json!({})).await;
    assert_eq!((status, &body["code"]), (409, &json!("shoes.not_ready")));
    assert_eq!(h.count("POST /exclusive"), 0);
    std::fs::rename(h.path("kept"), h.path("mod/bin/shoes")).expect("moved");
    for (status, details) in [
        (409, json!({"holder": "other"})),
        (409, json!({"lock": "FIRC"})),
        (500, Value::Null),
    ] {
        let mut answer = json!({"code": "conflict", "message": "no"});
        if !details.is_null() {
            answer["details"] = details;
        }
        h.fake.rule("POST", "/exclusive", status, answer.clone());
        assert_eq!(h.post("enable", json!({})).await, (status, answer));
    }
    assert!(h.starts().is_empty());
    assert_eq!(h.count("POST /ndms/interfaces"), 0);
    assert_eq!(m.stop().await, exit::OK);
}

// B49: while an enable brings shoes up the state says so, and nothing of the
// attempt before; a start that failed is not a start that goes on.
#[tokio::test]
async fn b49_a_start_is_told_from_a_failure() {
    let mut h = H::new().await;
    let m = h.started().await;
    let told = |s: &Value| {
        let held = s["right"]["held"].clone();
        json!([held, s["running"], s["starting"], s["lastError"]["code"]])
    };
    let answer = json!({"code": "internal", "message": "no"});
    h.fake.rule("POST", "/exclusive", 500, answer);
    assert_eq!(h.post("enable", json!({})).await.0, 500);
    let state = h.get("state").await.1;
    assert_eq!(told(&state), json!([false, false, false, null]));

    h.fake.rule("POST", "/exclusive", 204, Value::Null);
    give_the_right(&h);
    std::fs::write(h.path("refuse"), "bad\n").expect("written");
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    let state = h.get("state").await.1;
    let failed = json!([true, false, false, "shoes.config"]);
    assert_eq!(told(&state), failed);

    // The right is taken, shoes is not there yet.
    std::fs::remove_file(h.path("refuse")).expect("removed");
    std::fs::write(h.path("pause"), "").expect("written");
    let (answer, state) = tokio::join!(h.post("enable", json!({})), async {
        within("a check", async {
            while !h.path("paused").exists() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        let state = h.get("state").await.1;
        std::fs::remove_file(h.path("paused")).expect("removed");
        state
    });
    assert_eq!(answer.0, 204);
    assert_eq!(told(&state), json!([true, false, true, null]));
    let state = h.serving().await;
    assert_eq!(told(&state), json!([true, true, false, null]));
    assert_eq!(m.stop().await, exit::OK);
}

// B44: enable takes the right and starts; disable gives it back only when shoes
// is gone and the routes and the interface are removed.
#[tokio::test]
async fn b44_enable_then_disable() {
    let mut h = H::new().await;
    let m = h.started().await;
    let f = h.fake.clone();
    h.fake.on("POST", "/exclusive", move |_| {
        f.rule(
            "GET",
            "/exclusive",
            200,
            json!({"group": "routing", "holder": "shoes"}),
        );
    });
    assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
    h.serving().await;
    let pid = h.starts()[0].clone();
    let (tx, mut at_free) = mpsc::unbounded_channel();
    let f = h.fake.clone();
    h.fake.on("DELETE", "/exclusive", move |_| {
        let done: Vec<String> = f
            .requests()
            .iter()
            .map(|r| format!("{} {}", r.method, r.path))
            .collect();
        let _ = tx.send((alive(&pid), done));
    });
    assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
    let (running, done) = at_free.try_recv().expect("the right is given back");
    assert!(!running);
    assert!(
        done.contains(&"DELETE /ndms/interfaces/OpkgTun0".to_owned()),
        "{done:?}"
    );
    assert_eq!(
        h.commands()
            .iter()
            .filter(|c| c["ip"]["route"]["no"] == true)
            .count(),
        1
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B44: what cannot be removed keeps the right, and nothing starts shoes again.
#[tokio::test]
async fn b44_a_failed_teardown_keeps_the_right() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    h.fake.rule(
        "DELETE",
        "/ndms/interfaces",
        502,
        json!({"code": "ndms_rejected", "message": "no"}),
    );
    let (status, body) = h.post("disable", json!({})).await;
    assert_eq!(
        (status, &body["code"]),
        (502, &json!("shoes.teardown_failed"))
    );
    assert_eq!(h.count("DELETE /exclusive"), 0);
    h.events(1).await;
    h.fake.rule("DELETE", "/ndms/interfaces", 204, Value::Null);
    assert_eq!(h.post("disable", json!({})).await.0, 204);
    assert_eq!(h.starts().len(), 1);
    assert_eq!(h.count("DELETE /exclusive"), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B44: a disable that could not give the right back is not undone by an event.
// Enable ends that state, and so does finding the right gone.
#[tokio::test]
async fn b44_a_right_not_given_back_starts_nothing() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    let refusal = json!({"code": "internal", "message": "no"});
    h.fake.rule("DELETE", "/exclusive", 500, refusal);
    assert_ne!(h.post("disable", json!({})).await.0, 204);
    h.events(1).await;
    assert_eq!(h.starts().len(), 1);
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    h.serving().await;
    assert_eq!(h.starts().len(), 2);

    assert_ne!(h.post("disable", json!({})).await.0, 204);
    h.fake
        .rule("GET", "/exclusive", 200, json!({"group": "routing"}));
    h.events(1).await;
    h.hold();
    h.events(0).await;
    h.serving().await;
    assert_eq!(h.starts().len(), 3);
    assert_eq!(m.stop().await, exit::OK);
}

// B45: a status that could not be read is read again on the next event, without
// a restart or a reload.
#[tokio::test]
async fn b45_a_failed_status_read_is_repeated_on_the_next_event() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    std::fs::write(h.path("run/unread"), "").expect("written");
    let m = h.started().await;
    let state = h
        .state_where(|s| s["ready"] == true || !s["lastError"].is_null())
        .await;
    assert_eq!(state["lastError"]["code"], "shoes.controller");
    assert_eq!(state["ready"], false);
    h.events(1).await;
    let (_, state) = h.get("state").await;
    assert_eq!(state["ready"], true, "{state}");
    assert_eq!(state["lastError"], Value::Null);
    assert_eq!((h.starts().len(), h.hups()), (1, 0));
    assert!(h.commands().iter().any(|c| c["ip"]["route"].is_object()));
    assert_eq!(m.stop().await, exit::OK);
}

/// [`one_rule`] with other addresses.
fn other_rule() -> Value {
    let mut other = one_rule();
    other["rules"][0]["ipCidrs"] = json!(["198.51.100.0/24"]);
    other
}

/// [`one_list`] with other addresses and without its list.
fn no_list() -> Value {
    let mut other = one_list();
    other["rules"][0]["ipCidrs"] = json!(["198.51.100.0/24"]);
    other["rules"][0]["ruleSets"] = json!([]);
    other["ruleSets"] = json!([]);
    other
}

const REJECTED: &str = "Reload rejected; current servers retained: x\n";

impl H {
    /// A shoes that serves [`one_rule`]: its state and the commands so far.
    async fn served(&mut self) -> (Value, usize) {
        self.serving().await;
        self.settled(1).await;
        let state = self.written(|s| s["ready"] == true).await;
        (state, self.commands().len())
    }

    /// Ends the change streams of the lists from the side of shoes. The module
    /// opens one more, unless that was just done.
    async fn cut(&self) {
        let streams = std::mem::take(&mut *self.streams.lock().expect("no panic"));
        tokio::task::spawn_blocking(move || {
            for mut stream in streams {
                stream.shutdown(std::net::Shutdown::Write).expect("closed");
                // To its end, which comes when the module has let go of it too.
                stream.set_read_timeout(Some(LIMIT)).expect("a limit");
                // A notice it did not read makes that a reset.
                match stream.read_to_end(&mut Vec::new()) {
                    Err(e) if e.kind() != std::io::ErrorKind::ConnectionReset => {
                        panic!("the module does not let go of the stream: {e}")
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("no panic");
    }

    /// Ends the change stream and the one the module opens then. Both have the
    /// lists as they are.
    async fn lose_the_lists(&mut self) {
        while self.controller.try_recv().is_ok() {}
        self.cut().await;
        self.listed_now().await;
        self.cut().await;
        self.state_where(|s| s["ruleListsError"]["code"] == "lost")
            .await;
    }

    fn signal(&self, signal: libc::c_int) {
        let pid = self.starts().pop().expect("a shoes");
        // SAFETY: the shoes of this test.
        unsafe { libc::kill(pid.parse().expect("a pid"), signal) };
    }

    /// Sends the model and waits until the module has converged to it and once
    /// more by an event. The convergence of the change is not taken for one of
    /// an event: that would be left over.
    async fn saved(&self, model: &Value) {
        let mut seen = self.hits("GET", "/exclusive");
        assert_eq!(self.put_model(model).await.0, 204);
        within("a convergence", seen.recv())
            .await
            .expect("a convergence");
        self.events(1).await;
    }

    /// Sends the model and waits until the module has dealt with the first
    /// read of the status after shoes said that it is through. No event.
    async fn reloaded(&mut self, model: &Value) -> Value {
        assert_eq!(self.put_model(model).await.0, 204);
        self.asked("GET /configs").await;
        self.asked("GET /configs").await;
        self.heard().await;
        self.get("state").await.1
    }
}

// B45: while the outcome of a reload was not read, its model is not taken for
// the one shoes runs. The next event reads it: here a refusal.
#[tokio::test]
async fn b45_an_unread_refusal_is_read_on_the_next_event() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    let (served, before) = h.served().await;
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    // The read before the signal gets its answer.
    std::fs::write(h.path("run/unread"), "1").expect("written");
    let state = h.reloaded(&other_rule()).await;
    assert_eq!(state["lastError"]["code"], "shoes.controller");
    for _ in 0..2 {
        h.events(1).await;
        let state = h.written(|_| true).await;
        assert_eq!(state["lastError"]["code"], "shoes.refused");
        assert_eq!(state["ready"], true);
        assert_eq!(state["applied"], served["applied"]);
        assert_eq!(h.route_changes(before), Vec::<String>::new());
        assert!(!h.yaml().contains("198.51.100"), "{}", h.yaml());
    }
    assert_eq!((h.starts().len(), h.hups()), (1, 1));
    assert_eq!(m.stop().await, exit::OK);
}

// B45, B49: and here shoes took it: the routes follow then, and `applied` tells
// that the delay history is gone.
#[tokio::test]
async fn b45_an_unread_reload_is_read_on_the_next_event() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    let (served, before) = h.served().await;
    std::fs::write(h.path("run/unread"), "1").expect("written");
    let state = h.reloaded(&other_rule()).await;
    assert_eq!(state["lastError"]["code"], "shoes.controller");
    assert_eq!(h.route_changes(before), Vec::<String>::new());
    h.events(1).await;
    let state = h.written(|_| true).await;
    assert_eq!(state["lastError"], Value::Null);
    assert_ne!(state["applied"], served["applied"]);
    let routes = [format!("-203.0.113.0/{C}"), format!("+198.51.100.0/{C}")];
    assert_eq!(h.route_changes(before), routes);
    assert_eq!((h.starts().len(), h.hups()), (1, 1));
    assert_eq!(m.stop().await, exit::OK);
}

// B45, B49: an attempt that was for an older file says nothing of the model, and
// neither does an event: no routes and no number until shoes has read it, and
// why the attempt failed stays in the state.
#[tokio::test]
async fn b45_a_model_shoes_has_not_read_is_not_taken() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    let (served, before) = h.served().await;
    std::fs::write(h.path("waits"), "").expect("written");
    let line = REJECTED.replace(": x", ": rule bootstrap ads: HTTP 404");
    std::fs::write(h.path("reject"), line).expect("written");
    let mut state = h.reloaded(&other_rule()).await;
    for _ in 0..2 {
        assert_eq!(state["lastError"]["code"], "shoes.rule_list");
        assert_eq!(state["applied"], served["applied"]);
        assert_eq!(h.route_changes(before), Vec::<String>::new());
        h.events(1).await;
        state = h.written(|_| true).await;
    }
    std::fs::remove_file(h.path("reject")).expect("removed");
    std::fs::remove_file(h.path("waits")).expect("removed");
    // The line that ends the attempt for the new file.
    h.signal(libc::SIGHUP);
    h.settled(1).await;
    let state = h.written(|_| true).await;
    assert_eq!(state["lastError"], Value::Null);
    assert_ne!(state["applied"], served["applied"]);
    let routes = [format!("-203.0.113.0/{C}"), format!("+198.51.100.0/{C}")];
    assert_eq!(h.route_changes(before), routes);
    assert_eq!(m.stop().await, exit::OK);
}

// B45, B59: with a refused model the routes go on following the lists of the one
// shoes runs.
#[tokio::test]
async fn b45_the_lists_are_followed_for_the_model_shoes_runs() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &ranges(&["192.0.2.0/24"]), 0)]);
    let m = h.started().await;
    h.listed().await;
    h.written(|s| !s["ruleLists"][0].is_null()).await;
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    while h.controller.try_recv().is_ok() {}
    let before = h.commands().len();
    let state = h.reloaded(&no_list()).await;
    assert_eq!(state["lastError"]["code"], "shoes.refused");
    h.lists(&[("ads", &ranges(&["192.0.2.0/24", "100.0.0.0/24"]), 0)]);
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["ranges"] == 2).await;
    assert_eq!(state["lastError"]["code"], "shoes.refused");
    assert_eq!(h.route_changes(before), [format!("+100.0.0.0/{C}")]);
    assert_eq!(m.stop().await, exit::OK);
}

// B45, B59: with a refused model a lost stream of the lists is opened again for
// the one that runs, by an event and by a reload of shoes itself, and a route
// that failed is tried again. The refusal stays what the state tells.
#[tokio::test]
async fn b59_the_lists_of_the_model_shoes_runs_are_followed_again() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &ranges(&["192.0.2.0/24"]), 0)]);
    let m = h.started().await;
    h.listed().await;
    h.written(|s| !s["ruleLists"][0].is_null()).await;
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    while h.controller.try_recv().is_ok() {}
    let state = h.reloaded(&no_list()).await;
    assert_eq!(state["lastError"]["code"], "shoes.refused");
    std::fs::remove_file(h.path("reject")).expect("removed");

    for (event, range) in [(true, "100.0.0.0"), (false, "101.0.0.0")] {
        let before = h.commands().len();
        h.lose_the_lists().await;
        h.lists(&[("ads", &ranges(&[&format!("{range}/24")]), 0)]);
        if event {
            h.events(1).await;
        } else {
            while h.controller.try_recv().is_ok() {}
            h.signal(libc::SIGHUP);
            h.asked("GET /configs").await;
            h.heard().await;
        }
        h.listed().await;
        let added = format!("+{range}/{C}");
        let state = h.written(|s| s["ruleListsError"].is_null()).await;
        assert!(h.route_changes(before).contains(&added), "{range}");
        assert_eq!(state["lastError"]["code"], "shoes.refused");
    }

    let no = json!({"code": "ndms_rejected", "message": "no"});
    h.fake.rule("POST", "/ndms/write", 502, no);
    h.lists(&[("ads", &ranges(&["102.0.0.0/24"]), 0)]);
    h.listed().await;
    // The removal before it failed too: that some addresses go direct says more.
    // Each notice of the lists begins both writes anew, so either error can be
    // there in between.
    let mut state = h.get("state").await.1;
    while state["routesError"]["code"] != "notAdded" {
        h.changed().await;
        state = h.get("state").await.1;
    }
    assert_ne!(state["pendingRoutes"], 0);
    assert_eq!(state["lastError"]["code"], "shoes.refused");
    h.fake
        .rule("POST", "/ndms/write", 200, json!({"replies": []}));
    h.events(1).await;
    let state = h.written(|s| s["pendingRoutes"] == 0).await;
    assert_eq!(state["routesError"], Value::Null);
    assert_eq!(state["lastError"]["code"], "shoes.refused");
    assert_eq!(m.stop().await, exit::OK);
}

// B45: a crash after a refusal does not take its reason away once shoes serves
// again. When shoes stays stopped, that is what the state tells.
#[tokio::test]
async fn b45_a_refusal_outlives_a_crash_of_shoes() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    let (served, _) = h.served().await;
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    let refused = h.reloaded(&other_rule()).await;
    assert_eq!(refused["lastError"]["code"], "shoes.refused");
    std::fs::remove_file(h.path("reject")).expect("removed");
    h.signal(libc::SIGKILL);
    h.settled(1).await;
    let state = h.written(|s| s["ready"] == true).await;
    assert_eq!(state["lastError"], refused["lastError"]);
    assert_ne!(state["applied"], served["applied"]);
    assert_eq!(h.starts().len(), 2);

    std::fs::write(h.path("fail"), "shoes: broken\n").expect("written");
    h.signal(libc::SIGKILL);
    while h.get("state").await.1["running"] == true {
        h.changed().await;
    }
    for _ in 0..2 {
        let state = h.get("state").await.1;
        assert_eq!(state["lastError"]["code"], "shoes.exited");
        h.events(1).await;
    }
    assert_eq!(h.starts().len(), 3);
    assert_eq!(m.stop().await, exit::OK);
}

// B45, B48: the list that failed a reload is still named when the outcome of the
// reload is read later.
#[tokio::test]
async fn b48_a_list_is_named_although_the_outcome_was_not_read() {
    let mut h = H::holder().await;
    h.store(&no_list());
    let m = h.started().await;
    h.served().await;
    let line = REJECTED.replace(": x", ": rule bootstrap ads: HTTP 404");
    std::fs::write(h.path("reject"), line).expect("written");
    std::fs::write(h.path("run/unread"), "1").expect("written");
    let unread = h.reloaded(&one_list()).await;
    assert_eq!(unread["lastError"]["ruleList"]["tag"], "ads");
    h.events(1).await;
    let state = h.get("state").await.1;
    assert_eq!(state["lastError"], unread["lastError"]);
    // The refusal was read: the refused file is replaced.
    assert!(!h.yaml().contains("lists.example"), "{}", h.yaml());
    assert_eq!(m.stop().await, exit::OK);
}

// B46: a refusal of a configuration that waited says nothing of a later one that
// did not pass the check: its error stays, and it is not checked again.
#[tokio::test]
async fn b46_an_older_refusal_does_not_replace_a_failed_check() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    h.served().await;
    std::fs::write(h.path("waits"), "").expect("written");
    h.reloaded(&other_rule()).await;
    std::fs::write(h.path("refuse"), "shoes: no\n").expect("written");
    let moved = tunnels(&[("t-aaaaaa", Some("nwg7"))]);
    h.fake.rule("GET", "/tunnels", 200, moved);
    h.events(1).await;
    let state = h.get("state").await.1;
    assert_eq!(state["lastError"]["code"], "shoes.config");
    // A second check would let it through.
    std::fs::remove_file(h.path("refuse")).expect("removed");
    std::fs::remove_file(h.path("waits")).expect("removed");
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    h.signal(libc::SIGHUP);
    h.settled(1).await;
    assert_eq!(h.get("state").await.1["lastError"], state["lastError"]);
    assert_eq!(h.hups(), 2);
    assert!(h.yaml().contains("203.0.113"), "{}", h.yaml());
    assert_eq!(m.stop().await, exit::OK);
}

/// The convergences from now on get no tunnels from the core while `down` is
/// set. The check of a model that is saved gets them.
fn tunnels_down(h: &H) -> Arc<std::sync::atomic::AtomicBool> {
    let down = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (f, d) = (h.fake.clone(), Arc::clone(&down));
    h.fake.on("GET", "/exclusive", move |_| {
        let no = json!({"code": "internal", "message": "no"});
        if d.load(std::sync::atomic::Ordering::SeqCst) {
            f.rule("GET", "/tunnels", 500, no);
        } else {
            let there = tunnels(&[("t-aaaaaa", Some("nwg0"))]);
            f.rule("GET", "/tunnels", 200, there);
        }
    });
    down
}

// B45: why a model was refused is said of another one that gives the same
// configuration, and not of one that has its own reason not to be sent.
#[tokio::test]
async fn b45_a_refusal_is_not_said_of_a_later_model() {
    let mut h = H::holder().await;
    let mut model = no_list();
    h.store(&model);
    let m = h.started().await;
    h.served().await;
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    model["rules"][0]["ipCidrs"] = json!(["192.0.2.0/24"]);
    let refused = h.reloaded(&model).await;
    assert_eq!(refused["lastError"]["code"], "shoes.refused");
    std::fs::remove_file(h.path("reject")).expect("removed");

    // Fake DNS is off, so shoes does not get the range.
    model["fakeIp"]["ipv4Range"] = json!("198.18.0.0/16");
    h.saved(&model).await;
    assert_eq!(h.get("state").await.1["lastError"], refused["lastError"]);
    assert_eq!(h.hups(), 1);

    // The convergence that is left over has the tunnels: it is not to meet the
    // model that comes now.
    h.heard().await;
    let down = tunnels_down(&h);
    model["rules"][0]["ipCidrs"] = json!(["203.0.113.0/24"]);
    h.saved(&model).await;
    assert_eq!(h.get("state").await.1["lastError"]["code"], "shoes.core");
    assert_eq!(h.hups(), 1);

    down.store(false, std::sync::atomic::Ordering::SeqCst);
    while h.controller.try_recv().is_ok() {}
    h.events(1).await;
    h.settled(2).await;
    assert_eq!(h.get("state").await.1["lastError"], Value::Null);
    assert_eq!(h.hups(), 2);
    assert_eq!(m.stop().await, exit::OK);
}

// B45: nor is what became of a model that waited, taken or refused, an answer to
// why the later one was not sent.
#[tokio::test]
async fn b45_an_older_outcome_does_not_hide_why_a_model_was_not_sent() {
    for refused in [false, true] {
        let mut h = H::holder().await;
        h.store(&one_rule());
        let m = h.started().await;
        h.served().await;
        std::fs::write(h.path("waits"), "").expect("written");
        h.reloaded(&other_rule()).await;
        tunnels_down(&h);
        h.saved(&no_list()).await;
        if refused {
            std::fs::write(h.path("reject"), REJECTED).expect("written");
        }
        std::fs::remove_file(h.path("waits")).expect("removed");
        while h.controller.try_recv().is_ok() {}
        h.signal(libc::SIGHUP);
        h.asked("GET /configs").await;
        h.heard().await;
        let state = h.get("state").await.1;
        assert_eq!(state["lastError"]["code"], "shoes.core", "{refused}");
        // The outcome was read: the live file is the accepted one.
        assert_eq!(h.yaml().contains("198.51.100"), !refused);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B37, B46: a crash during a reload brings the accepted configuration back, and
// its answer is none for the model that was given up. The lists are followed
// again for the one that runs.
#[tokio::test]
async fn b46_a_given_up_reload_is_not_taken_after_the_restart() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &ranges(&["192.0.2.0/24"]), 0)]);
    let m = h.started().await;
    h.listed().await;
    let served = h.written(|s| !s["ruleLists"][0].is_null()).await;
    while h.controller.try_recv().is_ok() {}
    let before = h.commands().len();
    std::fs::write(h.path("waits"), "").expect("written");
    h.reloaded(&no_list()).await;
    // Of the shoes that is killed: they get no notice of what is there later.
    let old = std::mem::take(&mut *h.streams.lock().expect("no panic"));
    while h.controller.try_recv().is_ok() {}
    h.signal(libc::SIGKILL);
    h.settled(1).await;
    h.lists(&[("ads", &ranges(&["192.0.2.0/24", "100.0.0.0/24"]), 0)]);
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["ranges"] == 2).await;
    assert_eq!(state["lastError"]["code"], "shoes.exited");
    assert_ne!(state["applied"], served["applied"]);
    assert!(!h.yaml().contains("198.51.100"), "{}", h.yaml());
    assert_eq!(h.route_changes(before), [format!("+100.0.0.0/{C}")]);
    assert_eq!(h.starts().len(), 2);
    drop(old);
    assert_eq!(m.stop().await, exit::OK);
}

// B46, B49: a reload shoes makes of itself is another generation, which gets a
// number although its line was for no reload of the module. It says nothing of
// the model refused before, read at once or on the next event.
#[tokio::test]
async fn b46_a_refusal_outlives_a_reload_of_shoes_itself() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    let (served, _) = h.served().await;
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    let mut last = h.reloaded(&other_rule()).await;
    assert_eq!(last["applied"], served["applied"]);
    std::fs::remove_file(h.path("reject")).expect("removed");
    for unread in [false, true] {
        if unread {
            std::fs::write(h.path("run/unread"), "").expect("written");
        }
        std::fs::write(h.path("again"), "").expect("written");
        h.signal(libc::SIGHUP);
        h.settled(1).await;
        let state = h.written(|_| true).await;
        assert_eq!(state["lastError"]["code"], "shoes.refused");
        assert_ne!(state["applied"], last["applied"]);
        last = state;
    }
    assert_eq!(m.stop().await, exit::OK);
}

/// A stand-in `fircd`: notes its arguments, then does `body`.
fn fircd(h: &H, body: &str) {
    let script =
        h.d.script("fircd.sh", &format!("echo \"$*\" >> \"$0.runs\"\n{body}"));
    std::fs::rename(script, h.path("fircd")).expect("moved");
}

fn fircd_runs(h: &H) -> Vec<String> {
    let runs = std::fs::read_to_string(h.path("fircd.runs")).unwrap_or_default();
    runs.lines().map(str::to_owned).collect()
}

/// `POST /exclusive` makes shoes the holder.
fn give_the_right(h: &H) {
    let f = h.fake.clone();
    h.fake.on("POST", "/exclusive", move |_| {
        let holder = json!({"group": "routing", "holder": "shoes"});
        f.rule("GET", "/exclusive", 200, holder);
    });
}

// B55: with the right free the router is released of FIRC before the right is
// taken.
#[tokio::test]
async fn b55_firc_is_released_before_the_right_is_taken() {
    let mut h = H::new().await;
    fircd(&h, "exit 0");
    let m = h.started().await;
    give_the_right(&h);
    let (tx, mut at_post) = mpsc::unbounded_channel();
    let runs = h.path("fircd.runs");
    h.fake.on("POST", "/exclusive", move |_| {
        let _ = tx.send(std::fs::read_to_string(&runs).unwrap_or_default());
    });
    assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
    let config = h.path("firc.conf");
    assert_eq!(
        at_post.try_recv().expect("the right is taken"),
        format!("--config {} --release\n", config.display())
    );
    h.serving().await;
    assert_eq!(m.stop().await, exit::OK);
}

// B55: a right that somebody holds, shoes included, is left alone.
#[tokio::test]
async fn b55_a_held_right_runs_no_release() {
    for holder in ["shoes", "firc"] {
        let h = H::new().await;
        fircd(&h, "exit 1");
        let held = json!({"group": "routing", "holder": holder});
        h.fake.rule("GET", "/exclusive", 200, held);
        let m = h.started().await;
        assert_eq!(h.post("enable", json!({})).await.0, 204, "{holder}");
        assert_eq!(h.count("POST /exclusive"), 1);
        assert_eq!(fircd_runs(&h), Vec::<String>::new());
        assert_eq!(m.stop().await, exit::OK);
    }
}

async fn refused_by_fircd(body: Option<&str>, status: u16, code: &str, message: &str) {
    let h = H::new().await;
    let status_1 = code == "shoes.firc_not_released";
    match body {
        Some(body) => fircd(&h, body),
        // There, and not executable.
        None => std::fs::write(h.path("fircd"), "").expect("written"),
    }
    let m = h.started().await;
    let (got, answer) = h.post("enable", json!({})).await;
    assert_eq!((got, &answer["code"]), (status, &json!(code)), "{answer}");
    assert!(
        answer["message"].as_str().expect("text").contains(message),
        "{answer}"
    );
    assert_eq!(h.count("POST /exclusive"), 0);
    // It stays in the state, an event after it included. That FIRC was not
    // released is over when FIRC stops, which is no event: only the answer has it.
    let error = json!({"code": code, "message": answer["message"], "ruleList": null});
    let kept = if status_1 { Value::Null } else { error };
    assert_eq!(h.get("state").await.1["lastError"], kept);
    h.events(1).await;
    assert_eq!(h.get("state").await.1["lastError"], kept);
    assert!(h.starts().is_empty());
    assert_eq!(m.stop().await, exit::OK);
}

#[tokio::test]
async fn b55_status_1_does_not_enable() {
    refused_by_fircd(
        Some("exit 1"),
        409,
        "shoes.firc_not_released",
        "fircd still runs",
    )
    .await;
}

#[tokio::test]
async fn b55_status_2_asks_to_update_firc() {
    refused_by_fircd(
        Some("exit 2"),
        409,
        "shoes.firc_outdated",
        "FIRC has no --release command: update FIRC",
    )
    .await;
}

#[tokio::test]
async fn b55_another_status_does_not_enable() {
    refused_by_fircd(Some("exit 3"), 502, "shoes.firc_release_failed", "3").await;
}

#[tokio::test]
async fn b55_a_signal_does_not_enable() {
    refused_by_fircd(
        Some("kill -9 $$"),
        502,
        "shoes.firc_release_failed",
        "signal 9",
    )
    .await;
}

#[tokio::test]
async fn b55_a_failed_spawn_does_not_enable() {
    refused_by_fircd(None, 502, "shoes.firc_release_failed", "could not be run").await;
}

/// Runs until the file `go` is there, or its own file is not: a test that fails
/// leaves no process behind. Its process id is in `fircd.pid`.
const SLOW_FIRCD: &str = r#"echo $$ > "$0.pid"
while [ -f "$0" ] && [ ! -f "$(dirname "$0")/go" ]; do sleep 0.02; done"#;

/// The process id of a [`SLOW_FIRCD`] that has started.
async fn slow_fircd_pid(h: &H) -> String {
    loop {
        match std::fs::read_to_string(h.path("fircd.pid")) {
            Ok(pid) if pid.ends_with('\n') => return pid.trim().to_owned(),
            _ => tokio::task::yield_now().await,
        }
    }
}

// B55: the command holds neither the API nor a second enable, which waits for
// the same run; a disable answers the enables, and the command goes on.
#[tokio::test]
async fn b55_the_api_answers_while_fircd_runs() {
    let h = H::new().await;
    fircd(&h, SLOW_FIRCD);
    let m = h.started().await;
    give_the_right(&h);
    // Each command publishes the state once the manager has taken it.
    let mut taken = h.hits("POST", "/events");
    let (first, second, ()) = tokio::join!(
        h.post("enable", json!({})),
        h.post("enable", json!({})),
        async {
            taken.recv().await.expect("the first enable");
            taken.recv().await.expect("the second enable");
            slow_fircd_pid(&h).await;
            assert_eq!(h.get("state").await.0, 200);
            assert_eq!(h.post("disable", json!({})).await.0, 204);
        }
    );
    for (status, body) in [first, second] {
        assert_eq!(
            (status, &body["code"]),
            (409, &json!("shoes.enable_cancelled"))
        );
    }
    assert_eq!(fircd_runs(&h).len(), 1);
    let pid = slow_fircd_pid(&h).await;
    assert!(alive(&pid));
    std::fs::write(h.path("go"), "").expect("written");
    while alive(&pid) {
        tokio::task::yield_now().await;
    }
    assert_eq!(h.post("disable", json!({})).await.0, 204);
    assert_eq!(h.count("POST /exclusive"), 0);
    assert_eq!(m.stop().await, exit::OK);
}

/// [`SLOW_FIRCD`] with the lock of FIRC, as `fircd` takes it for `--release`.
/// It ends as if a `fircd` ran.
fn locking_fircd(h: &H) {
    let lock = "exec 9>\"$(dirname \"$0\")/fircd.lock\"; flock -n 9 || exit 3";
    fircd(h, &format!("{lock}\n{SLOW_FIRCD}\nexit 1"));
}

// B49, B55: `fircd --release` holds the lock of FIRC, and that is no FIRC that
// runs: neither while an enable waits for it nor after a disable. Its end is
// published, and a lock is said again from then on.
#[tokio::test]
async fn b49_the_own_release_is_not_a_running_firc() {
    let h = H::new().await;
    locking_fircd(&h);
    let m = h.started().await;
    let lock = std::fs::File::create(h.path("fircd.lock")).expect("made");
    let right = async || h.get("state").await.1["right"].clone();
    let free = json!({"held": false, "holder": null, "lock": null, "error": null});
    let mut firc = free.clone();
    firc["lock"] = json!("FIRC");
    let go = h.path("go");
    let mut told = h.hits("POST", "/events");
    let ((status, body), ()) = tokio::join!(h.post("enable", json!({})), async {
        told.recv().await.expect("the enable is taken");
        slow_fircd_pid(&h).await;
        assert!(lock.try_lock().is_err());
        assert_eq!(right().await, free);
        std::fs::write(&go, "").expect("written");
    });
    assert_eq!((status, &body["code"]), (409, &json!("shoes.firc_not_released")));
    lock.lock().expect("a free lock");
    assert_eq!(right().await, firc);
    lock.unlock().expect("unlocked");

    std::fs::remove_file(&go).expect("removed");
    std::fs::remove_file(h.path("fircd.pid")).expect("removed");
    let ((status, _), pid) = tokio::join!(h.post("enable", json!({})), async {
        let pid = slow_fircd_pid(&h).await;
        assert_eq!(h.post("disable", json!({})).await.0, 204);
        pid
    });
    assert_eq!(status, 409);
    assert!(lock.try_lock().is_err());
    assert_eq!(right().await, free);
    while told.try_recv().is_ok() {}
    std::fs::write(&go, "").expect("written");
    while alive(&pid) {
        tokio::task::yield_now().await;
    }
    lock.lock().expect("a free lock");
    while right().await != firc {
        tokio::task::yield_now().await;
    }
    h.events(0).await;
    assert_eq!(told.try_recv().expect("published").body["resource"], "shoes.state");
    assert_eq!(m.stop().await, exit::OK);
}

// B55: SIGTERM does not wait for the command.
#[tokio::test]
async fn b55_stop_does_not_wait_for_fircd() {
    let h = H::new().await;
    fircd(&h, SLOW_FIRCD);
    let m = h.started().await;
    let (enable, (pid, code)) = tokio::join!(h.post("enable", json!({})), async {
        let pid = slow_fircd_pid(&h).await;
        (pid, m.stop().await)
    });
    assert_eq!(code, exit::OK);
    assert_eq!(enable.0, 503, "{}", enable.1);
    assert_eq!(h.count("POST /exclusive"), 0);
    assert!(alive(&pid));
    std::fs::write(h.path("go"), "").expect("written");
    while alive(&pid) {
        tokio::task::yield_now().await;
    }
}

// B56: shoes is told to keep the lists beside the data file, and the files of
// a list that left the model are removed once shoes runs without it.
#[tokio::test]
async fn b56_files_of_a_removed_list_are_removed() {
    let mut h = H::holder().await;
    let list = json!({"tag": "ads", "url": "https://lists.example/a.srs", "format": "srs",
                      "updateInterval": null, "via": null});
    let with = model(json!({"ruleSets": [list], "ruleCacheDir": "shoes-rules",
                            "rules": [{"ruleSets": ["ads"], "target": "block"}]}));
    h.store(&with);
    let dir = h.path("data/shoes-rules");
    std::fs::create_dir(&dir).expect("made");
    let set = serde_json::from_value(list).expect("a list");
    let used = format!("{}.rules", crate::rulelist::identity(&set));
    let old = format!("{}.rules", "0".repeat(64));
    let sidecar = format!("{old}.shoes-update.lock");
    for name in [&used, &old, &sidecar, &"owner.lock".to_owned()] {
        std::fs::write(dir.join(name), "x").expect("written");
    }
    let m = h.started().await;
    h.serving().await;
    let line = format!("rule_cache_dir: \"{}\"", dir.display());
    assert!(h.yaml().contains(&line), "{}", h.yaml());
    assert!(dir.join(&used).exists() && dir.join("owner.lock").exists());
    assert!(!dir.join(&old).exists() && !dir.join(&sidecar).exists());
    h.settled(1).await;
    let none = model(json!({"ruleCacheDir": "shoes-rules"}));
    assert_eq!(h.put_model(&none).await.0, 204);
    h.settled(2).await;
    assert!(!dir.join(&used).exists());
    assert!(dir.join("owner.lock").exists());
    // Without a cache, which takes a restart, the module's directory goes whole.
    assert_eq!(h.put_model(&model(json!({}))).await.0, 204);
    h.settled(1).await;
    assert!(!dir.exists());
    assert_eq!(m.stop().await, exit::OK);
}

// B56: a disk without room for another copy runs shoes without the cache and
// says so. The copy that makes it so is a sparse file of 8 TiB.
#[tokio::test]
async fn b56_a_full_disk_runs_without_the_cache() {
    let mut h = H::holder().await;
    let mut with = one_rule();
    with["ruleCacheDir"] = json!("lists");
    h.store(&with);
    std::fs::create_dir(h.path("data/lists")).expect("made");
    let huge = std::fs::File::create(h.path("data/lists/huge")).expect("made");
    huge.set_len(1 << 43).expect("a sparse file");
    let m = h.started().await;
    let state = h.serving().await;
    assert_eq!(state["ruleCacheError"]["code"], "noSpace");
    assert_eq!(state["ruleCacheError"]["list"], Value::Null);
    let why = state["ruleCacheError"]["message"].as_str().expect("said");
    assert!(why.contains("not enough free space"), "{why}");
    assert!(!h.yaml().contains("rule_cache_dir"), "{}", h.yaml());
    // An event does not look again: the file is gone and nothing restarts.
    std::fs::remove_file(h.path("data/lists/huge")).expect("removed");
    h.events(1).await;
    assert_eq!(h.starts().len(), 1);
    // Another configuration does.
    with["rules"] = json!([]);
    assert_eq!(h.put_model(&with).await.0, 204);
    h.settled(2).await;
    assert_eq!(h.serving().await["ruleCacheError"], Value::Null);
    assert!(h.yaml().contains("rule_cache_dir"), "{}", h.yaml());
    assert_eq!(m.stop().await, exit::OK);
}

// B56: what shoes says it could not keep is in the state. Said on a reload: the
// lines of one are read in order, and the readiness of a start comes by another
// way than its lines (B58).
#[tokio::test]
async fn b56_a_list_not_kept_is_said() {
    let mut h = H::holder().await;
    std::fs::write(
        h.path("unsaved"),
        "Remote rule cache not saved for ads: No space left on device (os error 28); \
         validated rules remain available in memory\n",
    )
    .expect("written");
    let m = h.started().await;
    h.serving().await;
    assert_eq!(h.put_model(&one_rule()).await.0, 204);
    // One read of the start, two of the reload.
    h.settled(3).await;
    let state = h.get("state").await.1;
    assert_eq!(
        state["ruleCacheError"],
        json!({"code": "notSaved", "list": "ads",
               "message": "the rule list ads was not kept on disk: No space left on device (os error 28)"})
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B45, B47: a link that appears or goes changes the configuration and reloads
// it; an event that changes nothing does not.
#[tokio::test]
async fn b45_b47_tunnel_events_reconfigure_only_on_a_difference() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    h.fake
        .rule("GET", "/tunnels", 200, tunnels(&[("t-aaaaaa", None)]));
    let m = h.started().await;
    let state = h.serving().await;
    assert_eq!(state["unavailableTunnels"], json!(["t-aaaaaa"]));
    assert!(h.yaml().contains("bind_interface: \"awgm.nolink\""));
    h.events(2).await;
    assert_eq!(h.hups(), 0);
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        tunnels(&[("t-aaaaaa", Some("nwg7"))]),
    );
    h.events(1).await;
    let state = h.get("state").await.1;
    assert_eq!(state["unavailableTunnels"], json!([]));
    assert!(h.yaml().contains("bind_interface: \"nwg7\""));
    h.events(1).await;
    assert_eq!(h.starts().len(), 1);
    // Deleted in the core: still not direct.
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.events(1).await;
    let state = h.get("state").await.1;
    assert_eq!(state["unavailableTunnels"], json!(["t-aaaaaa"]));
    assert!(h.yaml().contains("bind_interface: \"awgm.nolink\""));
    assert!(h.yaml().contains("client_chain: \"via.t-aaaaaa\""));
    assert_eq!(m.stop().await, exit::OK);
}

// B49: a reload is published although nothing else of the state changes, with
// another number; so is a new run of shoes. A refused reload has neither.
// Mutations: `applied` that never grows, does so on a start only, on a reload
// only, or on each read of the status: red.
#[tokio::test]
async fn b49_a_reload_with_the_same_state_is_published() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    let mut state = h.serving().await;
    h.settled(1).await;
    let mut other = one_rule();
    other["rules"][0]["domains"] = json!(["a.example"]);
    while h.published.try_recv().is_ok() {}
    assert_eq!(h.put_model(&other).await.0, 204);
    h.settled(2).await;
    let published: Vec<String> = std::iter::from_fn(|| h.published.try_recv().ok()).collect();
    assert_eq!(published, ["shoes.model", "shoes.state"]);
    let mut reloaded = h.get("state").await.1;
    let first = state["applied"].take();
    let second = reloaded["applied"].take();
    assert!(first.is_u64() && second.is_u64(), "{first} {second}");
    assert_ne!(first, second);
    assert_eq!(state, reloaded);

    // SAFETY: the shoes of this test.
    unsafe { libc::kill(h.starts()[0].parse().expect("a pid"), libc::SIGKILL) };
    h.settled(1).await;
    assert_eq!(h.starts().len(), 2);
    let state = h.get("state").await.1;
    assert_eq!(state["ready"], true);
    assert_ne!(state["applied"], second);

    // The controller tells of a refusal from the first reload on.
    std::fs::remove_file(h.path("hups")).expect("removed");
    std::fs::write(
        h.path("reject"),
        "Reload rejected; current servers retained: x\n",
    )
    .expect("written");
    assert_eq!(h.put_model(&one_rule()).await.0, 204);
    h.settled(2).await;
    let refused = h.get("state").await.1;
    assert_eq!(refused["lastError"]["code"], "shoes.refused");
    assert_eq!(refused["applied"], state["applied"]);
    assert_eq!(m.stop().await, exit::OK);
}

// B46: a configuration shoes does not take stays unsent, and what was said of it
// is past once the running one is wanted again.
#[tokio::test]
async fn b46_an_error_ends_with_the_configuration_it_was_about() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    h.serving().await;
    std::fs::write(h.path("refuse"), "shoes: no\n").expect("written");
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        tunnels(&[("t-aaaaaa", Some("nwg7"))]),
    );
    h.events(1).await;
    let state = h.get("state").await.1;
    assert_eq!(state["lastError"]["code"], "shoes.config");
    assert_eq!(state["running"], true);
    assert!(h.yaml().contains("\"nwg0\""));
    // Events do not send it again, although shoes would take it now.
    std::fs::remove_file(h.path("refuse")).expect("removed");
    h.events(2).await;
    assert!(h.yaml().contains("\"nwg0\""));
    assert_eq!(h.hups(), 0);
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        tunnels(&[("t-aaaaaa", Some("nwg0"))]),
    );
    h.events(1).await;
    assert_eq!(h.get("state").await.1["lastError"], Value::Null);
    assert_eq!(h.starts().len(), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B46, B48: a start that fails is restarted once and then left alone; the list
// it failed on is named. A new model is tried.
#[tokio::test]
async fn b46_b48_a_failed_list_is_named_and_not_retried() {
    let mut h = H::holder().await;
    let url = "https://user:pw@lists.example/a.srs?token=secret";
    let set =
        json!({"tag": "ads", "url": url, "format": "srs", "updateInterval": null, "via": null});
    let stored =
        model(json!({"ruleSets": [set], "rules": [{"ruleSets": ["ads"], "target": "block"}]}));
    h.store(&stored);
    std::fs::write(
        h.path("fail"),
        format!("shoes: rule bootstrap ads: GET {url}: 404; no direct fallback\n"),
    )
    .expect("written");
    let m = h.started().await;
    // What shoes says is taken before its exit.
    let state = h.state_where(|s| s["running"] == false).await;
    assert_eq!(state["lastError"]["code"], "shoes.rule_list");
    let list = &state["lastError"]["ruleList"];
    assert_eq!(
        *list,
        json!({"tag": "ads", "url": "https://lists.example/a.srs", "via": null})
    );
    let message = state["lastError"]["message"].as_str().expect("text");
    assert!(
        message.contains("through a tunnel") && message.contains("404"),
        "{message}"
    );
    // Nothing said that a route is in the way.
    assert!(!message.contains("direct rule"), "{message}");
    assert!(!state.to_string().contains("secret"), "{state}");
    h.events(3).await;
    assert_eq!(h.starts().len(), 2);
    std::fs::remove_file(h.path("fail")).expect("removed");
    assert_eq!(h.put_model(&one_rule()).await.0, 204);
    let state = h.serving().await;
    assert_eq!(state["lastError"], Value::Null);
    assert_eq!(h.starts().len(), 3);
    assert_eq!(m.stop().await, exit::OK);
}

// B48: the lines of shoes 0.3.8-awgm.4 for a route that stays in the way are read
// as any other, and the state says what helps. The second one comes when the
// rejecting route stands beside the route into the TUN.
#[tokio::test]
async fn b48_a_refused_route_to_a_list_is_said() {
    for reason in [
        "the route to 198.51.100.10:8000 is refused: No route to host (os error 113)",
        "the route to 198.51.100.10:8000 leads into shoes' own TUN and no default route avoids it",
    ] {
        let mut h = H::holder().await;
        h.store(&one_list());
        std::fs::write(
            h.path("fail"),
            format!(
                "shoes: Could not validate config files [\"/x/shoes.yaml\"]: rule bootstrap ads: \
                 {reason}; no direct fallback\n"
            ),
        )
        .expect("written");
        let m = h.started().await;
        let state = h.state_where(|s| s["running"] == false).await;
        assert_eq!(state["lastError"]["code"], "shoes.rule_list");
        assert_eq!(state["lastError"]["ruleList"]["tag"], "ads");
        let message = state["lastError"]["message"].as_str().expect("text");
        assert!(
            message.contains(reason) && message.contains("direct rule"),
            "{message}"
        );
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B48: a reload that shoes rejects names the list too, and stays said when the
// refusal of the file is learnt.
#[tokio::test]
async fn b48_a_list_that_fails_a_reload_is_named() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    h.serving().await;
    std::fs::write(
        h.path("reject"),
        "Reload rejected; current servers retained: rule bootstrap ads: HTTP 404\n",
    )
    .expect("written");
    let list = |tag: &str| {
        json!({"tag": tag, "url": "https://lists.example/a.srs?t=secret", "format": "srs",
               "updateInterval": null, "via": "t-aaaaaa"})
    };
    let with = model(json!({"ruleSets": [list("zz"), list("ads")],
                            "rules": [{"ruleSets": ["zz"], "target": "block"}]}));
    assert_eq!(h.put_model(&with).await.0, 204);
    // One read of the start, two of the reload.
    h.settled(3).await;
    let state = h.get("state").await.1;
    assert_eq!(state["lastError"]["code"], "shoes.rule_list");
    assert_eq!(
        state["lastError"]["ruleList"],
        json!({"tag": "ads", "url": "https://lists.example/a.srs", "via": "t-aaaaaa"})
    );
    let message = state["lastError"]["message"].as_str().expect("text");
    assert!(message.contains("Check the tunnel"), "{message}");
    // The refusal is learnt by now: the refused file is replaced.
    assert!(!h.yaml().contains("lists.example"), "{}", h.yaml());
    assert_eq!(m.stop().await, exit::OK);
}

/// A rule that sends the list `ads` into a tunnel, with a rule by address.
fn one_list() -> Value {
    model(json!({
        "ruleSets": [{"tag": "ads", "url": "https://lists.example/a.srs", "format": "srs",
                      "updateInterval": null, "via": null}],
        "rules": [{"ipCidrs": ["203.0.113.0/24"], "ruleSets": ["ads"],
                   "target": {"tunnel": "t-aaaaaa"}}],
        "fakeIp": {"enabled": false, "ipv4Range": "198.18.0.0/15", "ipv6Range": null}
    }))
}

fn ranges(list: &[&str]) -> Vec<String> {
    list.iter().map(|r| (*r).to_owned()).collect()
}

const C: &str = "255.255.255.0";

// B59, B60: the ranges of a list are routed, a change of the list writes only
// the difference, and a list the model drops loses its routes.
#[tokio::test]
async fn b59_b60_routes_follow_the_lists() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &ranges(&["192.0.2.0/24", "10.1.0.0/16"]), 7)]);
    let m = h.started().await;
    h.listed().await;
    let state = h.written(|s| !s["ruleLists"][0].is_null()).await;
    assert_eq!(
        state["ruleLists"],
        json!([{"tag": "ads", "ranges": 2, "unrouted": 1, "omitted": 7, "routes": 1,
                "overLimit": false}])
    );
    assert_eq!(state["ruleListsError"], Value::Null);
    assert_eq!(state["lastError"], Value::Null);
    // The rule's own range does not wait for the list.
    assert_eq!(
        h.route_changes(0),
        [format!("+203.0.113.0/{C}"), format!("+192.0.2.0/{C}")]
    );
    assert_eq!(
        h.data()["owned"]["routes"],
        json!(["192.0.2.0/24", "203.0.113.0/24"])
    );

    let before = h.commands().len();
    h.lists(&[("ads", &ranges(&["198.51.100.0/24", "192.0.2.0/24"]), 0)]);
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["omitted"] == 0).await;
    assert_eq!(state["ruleLists"][0]["unrouted"], 0);
    assert_eq!(h.route_changes(before), [format!("+198.51.100.0/{C}")]);

    let before = h.commands().len();
    h.lists(&[("ads", &ranges(&["198.51.100.0/24"]), 0)]);
    h.listed().await;
    h.written(|s| s["ruleLists"][0]["ranges"] == 1).await;
    assert_eq!(h.route_changes(before), [format!("-192.0.2.0/{C}")]);

    let before = h.commands().len();
    assert_eq!(h.put_model(&one_rule()).await.0, 204);
    // Fake DNS is on in this one, which takes a restart.
    h.settled(1).await;
    h.written(|s| s["ruleLists"] == json!([])).await;
    let changes = h.route_changes(before);
    assert!(
        changes.contains(&format!("-198.51.100.0/{C}")),
        "{changes:?}"
    );
    assert!(
        !changes.iter().any(|c| c.contains("203.0.113")),
        "{changes:?}"
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B59: a module that starts again waits for the lists, and does not take their
// routes away first.
#[tokio::test]
async fn b59_a_restart_keeps_the_routes_of_the_lists() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &ranges(&["192.0.2.0/24"]), 0)]);
    let m = h.started().await;
    h.listed().await;
    h.written(|s| !s["ruleLists"][0].is_null()).await;
    assert_eq!(m.stop().await, exit::OK);
    let before = h.commands().len();
    let m = h.started().await;
    h.listed().await;
    h.written(|s| !s["ruleLists"][0].is_null()).await;
    let changes = h.route_changes(before);
    assert!(!changes.iter().any(|c| c.starts_with('-')), "{changes:?}");
    assert_eq!(
        h.data()["owned"]["routes"],
        json!(["192.0.2.0/24", "203.0.113.0/24"])
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B59: ranges that cannot be read do not stop shoes and are said in the state;
// the next reason to converge follows the lists again. So does the end of the
// stream, which leaves the routes as they are.
#[tokio::test]
async fn b59_lists_that_cannot_be_followed_are_said_and_followed_again() {
    let mut h = H::holder().await;
    h.store(&one_list());
    let m = h.started().await;
    let state = h.written(|s| s["ready"] == true).await;
    assert_eq!(state["running"], true);
    assert_eq!(state["lastError"], Value::Null);
    let error = &state["ruleListsError"];
    assert_eq!((&error["code"], &error["list"]), (&json!("notOpened"), &Value::Null));
    assert!(error["message"].as_str().expect("text").contains("not followed"));
    assert_eq!(h.route_changes(0), [format!("+203.0.113.0/{C}")]);

    h.lists(&[("ads", &ranges(&["192.0.2.0/24"]), 0)]);
    h.events(1).await;
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["ranges"] == 1).await;
    assert_eq!(state["ruleListsError"], Value::Null);

    let before = h.commands().len();
    h.lose_the_lists().await;
    let state = h.written(|s| !s["ruleListsError"].is_null()).await;
    assert_eq!(state["ruleListsError"]["code"], "lost");
    assert_eq!(state["running"], true);
    assert_eq!(h.route_changes(before), Vec::<String>::new());
    h.lists(&[("ads", &ranges(&["198.51.100.0/24"]), 3)]);
    h.events(1).await;
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["omitted"] == 3).await;
    assert_eq!(state["ruleListsError"], Value::Null);
    assert_eq!(
        h.route_changes(before),
        [format!("-192.0.2.0/{C}"), format!("+198.51.100.0/{C}")]
    );
    assert_eq!(h.starts().len(), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B59: with a shoes that goes on, one failed read and one lost stream are made up
// for at once, without any event. Mutation: the loss waits for a reason to
// converge: red.
#[tokio::test]
async fn b59_the_lists_are_followed_on_after_one_loss() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &ranges(&["192.0.2.0/24"]), 0)]);
    std::fs::write(h.path("unlisted"), "1").expect("written");
    let m = h.started().await;
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["ranges"] == 1).await;
    assert_eq!(state["ruleListsError"], Value::Null);

    // A change of the lists allows the next.
    let mut all = ranges(&["192.0.2.0/24"]);
    for range in ["100.0.0.0", "102.0.0.0"] {
        h.cut().await;
        // The module opens it on its own time.
        within("a new stream", async {
            while h.streams.lock().expect("no panic").is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        all.push(format!("{range}/24"));
        h.lists(&[("ads", &all, 0)]);
        h.listed().await;
        let state = h.written(|s| s["ruleLists"][0]["ranges"] == all.len()).await;
        assert_eq!(state["ruleListsError"], Value::Null);
        assert!(h.route_changes(0).contains(&format!("+{range}/{C}")));
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B59: lists that cannot be read are not asked for on and on: once more, and then
// on the next reason to converge. Mutation: no end to the tries: red.
#[tokio::test]
async fn b59_lists_that_stay_unread_are_asked_for_twice() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &ranges(&["192.0.2.0/24"]), 0)]);
    std::fs::write(h.path("unlisted"), "12345").expect("written");
    let m = h.started().await;
    // The reads are in the module's own time, which no line of shoes tells.
    while h.get("state").await.1["ruleListsError"]["code"] != "lost" {
        h.changed().await;
    }
    let left = std::fs::read(h.path("unlisted")).expect("a file");
    assert_eq!(left.len(), 3);
    std::fs::write(h.path("unlisted"), "").expect("written");
    h.events(1).await;
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["ranges"] == 1).await;
    assert_eq!(state["ruleListsError"], Value::Null);
    assert_eq!(m.stop().await, exit::OK);
}

// B59: a restart of shoes by the module ends the stream of the shoes before, whose
// end is then no loss: nothing is asked of a shoes that is still on its way.
// Mutation: the stream left to its end: red.
#[tokio::test]
async fn b59_a_restart_by_the_module_lets_go_of_the_lists() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &ranges(&["192.0.2.0/24"]), 0)]);
    let m = h.started().await;
    h.listed().await;
    std::fs::write(h.path("slow"), "").expect("written");
    let mut other = one_list();
    other["fakeIp"]["enabled"] = json!(true);
    h.saved(&other).await;
    // The shoes before is gone and the new one does not answer.
    std::fs::remove_file(h.path("sets")).expect("removed");
    h.cut().await;
    h.events(1).await;
    let state = h.get("state").await.1;
    assert_eq!((&state["starting"], &state["ready"]), (&json!(true), &json!(false)));
    assert_eq!(state["ruleListsError"], Value::Null);

    h.lists(&[("ads", &ranges(&["198.51.100.0/24"]), 3)]);
    std::fs::remove_file(h.path("slow")).expect("removed");
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["omitted"] == 3).await;
    assert_eq!(state["ruleListsError"], Value::Null);
    assert_eq!(h.streams.lock().expect("no panic").len(), 1);
    assert_eq!(h.starts().len(), 2);
    assert_eq!(m.stop().await, exit::OK);
}

// B59: what a stream that was let go of still says is nobody's: it neither
// changes the ranges nor opens another stream. Told to the manager itself, which
// takes its messages in order. Mutation: no look at the number: red.
#[tokio::test]
async fn b59_an_old_stream_is_not_listened_to() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &ranges(&["192.0.2.0/24"]), 0)]);
    let env = Env::read(|k| h.env.get(k).cloned()).expect("an environment");
    let store = awgm_store::load(env.data_file.clone(), SCHEMA, |w| log::warn(w));
    let shared = Arc::new(Mutex::new(Shared::default()));
    let setup = Setup {
        core: Core::from_env(&env, NAME.parse().expect("a name")),
        store: store.expect("the data"),
        shared: Arc::clone(&shared),
        engine: Arc::new(Engine::new(h.path("mod/bin/shoes"))),
        run_dir: h.path("run"),
        data_dir: h.path("data"),
        secret: secret().expect("a secret"),
        firc: Firc {
            program: h.path("fircd"),
            config: h.path("firc.conf"),
            lock: h.path("fircd.lock"),
        },
        now: Box::new(right_time),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    manager::spawn(setup, tx.clone(), rx).expect("a thread");
    tx.send(Msg::Converge).expect("sent");
    let told = || {
        let shared = manager::lock(&shared);
        (shared.snapshot.rule_lists.clone(), shared.snapshot.rule_lists_error.clone())
    };
    while told().0.is_empty() {
        h.changed().await;
    }
    let before = told();
    assert_eq!((before.0[0].ranges, &before.1), (1, &None));

    // The streams are numbered from 1.
    let nets = ["198.51.100.0/24", "100.64.0.0/24"].map(|n| Net::parse(n).expect("a range"));
    let list = ListRanges {
        ranges: nets.to_vec(),
        omitted: 0,
    };
    let lists = Lists::from([("ads".to_owned(), list)]);
    for told in [Ok(lists), Err(ControllerError::Ended)] {
        tx.send(Msg::Lists { watch: 0, told }).expect("sent");
    }
    let (done, through) = oneshot::channel();
    tx.send(Msg::Initial(done)).expect("sent");
    within("the end of the messages", through).await.expect("an answer");
    assert_eq!(told(), before);
    let opened = h.controller.try_iter();
    assert_eq!(opened.filter(|(r, _)| r == "GET /shoes/rule-sets/changes").count(), 1);

    let (done, stopped) = oneshot::channel();
    tx.send(Msg::Shutdown(done)).expect("sent");
    within("the stop", stopped).await.expect("an answer");
}

/// `count` single addresses, no two of which merge.
fn grown(count: usize) -> Vec<String> {
    (0..count)
        .map(|i| format!("100.{}.{}.{}/32", i / 32768, i / 128 % 256, i % 128 * 2))
        .collect()
}

// B62: the state has the limit as a number, before any list is left out too,
// and says of a list only that it is over it.
#[tokio::test]
async fn b62_the_limit_is_a_number_in_the_state() {
    let mut h = H::new().await;
    h.store(&one_list());
    h.lists(&[("ads", &grown(2001), 0)]);
    let m = h.started().await;
    assert_eq!(h.get("state").await.1["listRouteLimit"], 2000);
    give_the_right(&h);
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    h.listed().await;
    let state = h.written(|s| !s["ruleLists"][0].is_null()).await;
    assert_eq!(
        state["ruleLists"],
        json!([{"tag": "ads", "ranges": 2001, "unrouted": 0, "omitted": 0, "routes": 2001,
                "overLimit": true}])
    );
    assert_eq!(state["listRouteLimit"], 2000);
    assert_eq!(m.stop().await, exit::OK);
}

// B62: a list that outgrows the limit on a refresh loses all its routes, and
// the state says so; written addresses keep theirs.
#[tokio::test]
async fn b62_a_list_that_outgrows_the_limit_loses_its_routes() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &grown(2), 0)]);
    let m = h.started().await;
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["ranges"] == 2).await;
    assert_eq!(state["ruleLists"][0]["routes"], 2);
    assert_eq!(state["listsOverLimit"], json!([]));

    let before = h.commands().len();
    let more = crate::data::LIST_ROUTE_LIMIT + 1;
    h.lists(&[("ads", &grown(more), 0)]);
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["ranges"] == more).await;
    assert_eq!(state["ruleLists"][0]["overLimit"], true);
    assert_eq!(state["ruleLists"][0]["routes"], more);
    // What a page needs for its warning, without going through the lists.
    assert_eq!(
        state["listsOverLimit"],
        json!([{"tag": "ads", "routes": more}])
    );
    assert_eq!(
        h.route_changes(before),
        ["-100.0.0.0/255.255.255.255", "-100.0.0.2/255.255.255.255"]
    );
    assert_eq!(h.data()["owned"]["routes"], json!(["203.0.113.0/24"]));
    assert_eq!(state["running"], true);
    assert_eq!(m.stop().await, exit::OK);
}

/// A router that keeps its routes. It answers `no such route` for the removal
/// of one it does not have, or an error of its own if `strange`; and the next
/// `broken` writes that add stop half way and fail.
#[derive(Clone, Default)]
struct Router {
    table: Arc<Mutex<std::collections::BTreeSet<String>>>,
    broken: Arc<std::sync::atomic::AtomicUsize>,
    strange: Arc<std::sync::atomic::AtomicBool>,
    /// Destinations an addition of which is refused, each by its index.
    refuses: Arc<Mutex<std::collections::BTreeSet<String>>>,
}

impl Router {
    fn serve(h: &H) -> Router {
        let router = Router::default();
        let (this, fake) = (router.clone(), h.fake.clone());
        h.fake.on("POST", "/ndms/write", move |r| {
            let none = Vec::new();
            let tolerate = r.body["tolerate"].as_array().unwrap_or(&none);
            let cmds = r.body["cmds"].as_array().expect("commands");
            let (ok, refused) = this.apply(cmds, tolerate);
            let (status, body) = if !refused.is_empty() {
                let errors: Vec<Value> = refused
                    .iter()
                    .map(|i| json!({"index": i, "message": "file exists"}))
                    .collect();
                let body = json!({"code": "ndms_rejected", "message": "refused",
                                  "details": {"errors": errors}});
                (502, body)
            } else if ok {
                (200, json!({"replies": []}))
            } else {
                (502, json!({"code": "ndms", "message": "refused"}))
            };
            fake.rule("POST", "/ndms/write", status, body);
        });
        router
    }

    fn apply(&self, cmds: &[Value], tolerate: &[Value]) -> (bool, Vec<usize>) {
        use std::sync::atomic::Ordering::SeqCst;
        let routes: Vec<&Value> = cmds
            .iter()
            .map(|c| &c["ip"]["route"])
            .filter(|r| r.is_object())
            .collect();
        let adds = routes.iter().any(|r| r["no"].is_null());
        let broken = adds
            && self
                .broken
                .fetch_update(SeqCst, SeqCst, |n| n.checked_sub(1))
                .is_ok();
        let count = if broken {
            routes.len().div_ceil(2)
        } else {
            routes.len()
        };
        let tolerated = !self.strange.load(SeqCst) && tolerate.iter().any(|t| t == "no such route");
        let mut table = self.table.lock().expect("no panic");
        let mut ok = !broken;
        let mut refused = Vec::new();
        let refuses = self.refuses.lock().expect("no panic");
        for (index, route) in routes[..count].iter().enumerate() {
            let text = |key: &str| route[key].as_str().expect("an address").to_owned();
            let name = format!("{}/{}", text("network"), text("mask"));
            if route["no"] == true {
                ok &= table.remove(&name) || tolerated;
            } else if refuses.contains(&name) {
                refused.push(index);
            } else {
                table.insert(name);
            }
        }
        (ok, refused)
    }

    fn table(&self) -> Vec<String> {
        let table = self.table.lock().expect("no panic");
        table.iter().cloned().collect()
    }
}

fn routed(nets: &[&str]) -> Vec<String> {
    nets.iter().map(|n| format!("{n}/{C}")).collect()
}

// B61: a write that fails can have been applied in part. Those routes are
// removed once they are not wanted.
#[tokio::test]
async fn b61_what_a_failed_write_may_have_added_is_removed() {
    let mut h = H::holder().await;
    // Only the list's ranges, so that the first write is of them.
    let mut listed = one_list();
    listed["rules"][0]["ipCidrs"] = json!([]);
    h.store(&listed);
    h.lists(&[(
        "ads",
        &ranges(&["45.0.0.0/24", "45.0.2.0/24", "45.0.4.0/24"]),
        0,
    )]);
    let router = Router::serve(&h);
    router.broken.store(usize::MAX, std::sync::atomic::Ordering::SeqCst);
    let m = h.started().await;
    h.listed().await;
    h.state_where(|s| s["routesError"]["code"] == "notAdded").await;
    assert_eq!(router.table(), routed(&["45.0.0.0", "45.0.2.0"]));

    let without = model(json!({
        "rules": [{"ipCidrs": ["203.0.113.0/24"], "target": {"tunnel": "t-aaaaaa"}}],
        "fakeIp": {"enabled": false, "ipv4Range": "198.18.0.0/15", "ipv6Range": null}
    }));
    router.broken.store(0, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(h.put_model(&without).await.0, 204);
    h.settled(2).await;
    h.written(|_| true).await;
    assert_eq!(router.table(), routed(&["203.0.113.0"]));
    assert_eq!(h.data()["owned"]["routes"], json!(["203.0.113.0/24"]));
    assert_eq!(m.stop().await, exit::OK);
}

// B61: removals that were made are not made again because the additions after
// them failed.
#[tokio::test]
async fn b61_a_failed_addition_does_not_repeat_the_removals() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &ranges(&["45.0.0.0/24"]), 0)]);
    let router = Router::serve(&h);
    router
        .strange
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let m = h.started().await;
    h.listed().await;
    h.written(|s| s["ruleLists"][0]["ranges"] == 1).await;

    router.broken.store(usize::MAX, std::sync::atomic::Ordering::SeqCst);
    h.lists(&[("ads", &ranges(&["45.0.2.0/24"]), 0)]);
    h.listed().await;
    h.state_where(|s| s["routesError"]["code"] == "notAdded").await;
    router.broken.store(0, std::sync::atomic::Ordering::SeqCst);
    h.events(1).await;
    h.written(|_| true).await;
    assert_eq!(router.table(), routed(&["203.0.113.0", "45.0.2.0"]));
    assert_eq!(m.stop().await, exit::OK);
}

// B61: a removal the router refuses does not hold the additions back, and the
// route stays recorded.
#[tokio::test]
async fn b61_a_refused_removal_does_not_hold_back_the_additions() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &ranges(&["45.0.0.0/24"]), 0)]);
    let router = Router::serve(&h);
    router
        .strange
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let m = h.started().await;
    h.listed().await;
    h.written(|s| s["ruleLists"][0]["ranges"] == 1).await;

    // Somebody else removed it.
    router
        .table
        .lock()
        .expect("no panic")
        .remove(&format!("45.0.0.0/{C}"));
    h.lists(&[("ads", &ranges(&["45.0.2.0/24"]), 0)]);
    h.listed().await;
    let state = h
        .state_where(|s| s["routesError"]["code"] == "notRemoved" && s["pendingRoutes"] == 1)
        .await;
    assert_eq!(state["running"], true);
    assert_eq!(router.table(), routed(&["203.0.113.0", "45.0.2.0"]));
    assert_eq!(
        h.data()["owned"]["routes"],
        json!(["203.0.113.0/24", "45.0.0.0/24", "45.0.2.0/24"])
    );
    router
        .table
        .lock()
        .expect("no panic")
        .insert(format!("45.0.0.0/{C}"));
    assert_eq!(m.stop().await, exit::OK);
}

// B51: a route of the module that the data file does not know, after a reset of
// the settings, is taken over: removed when unwanted, and on a disable. One of
// somebody else stays.
#[tokio::test]
async fn b51_routes_without_a_record_are_taken_over() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([iface("AWG Manager shoes [awgm:shoes/tun]")]),
    );
    let entry = |host: &str, comment: &str| json!({"host": host, "interface": "OpkgTun0", "comment": comment});
    h.fake.rule(
        "GET",
        "/ndms/rci/ip/route",
        200,
        json!([entry("192.0.2.7", "awgm shoes"), entry("192.0.2.8", "mine")]),
    );
    h.fake.rule("GET", "/ndms/rci/ipv6/route", 200, json!([]));
    let m = h.started().await;
    h.written(|s| s["ready"] == true).await;
    let removed: Vec<String> = h
        .route_changes(0)
        .into_iter()
        .filter(|c| c.starts_with('-'))
        .collect();
    assert_eq!(removed, ["-192.0.2.7/255.255.255.255"]);
    let before = h.commands().len();
    assert_eq!(h.post("disable", Value::Null).await.0, 204);
    // The fake still has it, as a router would after a refused removal.
    let removed = h.route_changes(before);
    assert!(
        removed.contains(&"-192.0.2.7/255.255.255.255".to_owned()),
        "{removed:?}"
    );
    assert!(
        !removed.iter().any(|c| c.contains("192.0.2.8")),
        "{removed:?}"
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B61: a route the router refuses holds no other one back, in its own write or
// a later one, and is asked for again on the next reason to converge.
#[tokio::test]
async fn b61_a_refused_route_holds_no_other_back() {
    let mut h = H::holder().await;
    h.store(&one_list());
    // Every other /32 and more than one write; the first is the refused one.
    let many: Vec<String> = (0..150)
        .map(|i| format!("45.0.0.{}/32", i * 2 % 256))
        .take(128)
        .chain((0..22).map(|i| format!("45.0.1.{}/32", i * 2)))
        .collect();
    h.lists(&[("ads", &many, 0)]);
    let router = Router::serve(&h);
    let bad = "45.0.0.0/255.255.255.255".to_owned();
    router.refuses.lock().expect("no panic").insert(bad.clone());
    let m = h.started().await;
    h.listed().await;
    let state = h
        .state_where(|s| s["ruleLists"][0]["ranges"] == 150 && s["pendingRoutes"] == 1)
        .await;
    let error = &state["routesError"];
    assert_eq!((&error["code"], &error["list"]), (&json!("notAdded"), &Value::Null));
    assert!(!error["message"].as_str().expect("text").is_empty());
    assert_eq!(state["lastError"], Value::Null);
    // The written range and all of the list but one.
    assert_eq!(router.table().len(), 1 + 149);
    assert!(!router.table().contains(&bad));

    router.refuses.lock().expect("no panic").clear();
    h.events(1).await;
    let state = h.written(|_| true).await;
    assert_eq!(state["routesError"], Value::Null);
    assert!(router.table().contains(&bad));
    assert_eq!(m.stop().await, exit::OK);
}

// B61: a write that fails as a whole while the next step is on its way already is
// made good by that step, and the error goes with it.
#[tokio::test]
async fn b61_a_step_that_was_on_its_way_ends_the_error() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let mut h = H::holder().await;
    let mut model = no_list();
    // Two writes.
    let many: Vec<String> = (0..150)
        .map(|i| format!("45.0.{}.{}/32", i / 100, i % 100 * 2))
        .collect();
    model["rules"][0]["ipCidrs"] = json!(many);
    h.store(&model);
    // Of the writes of routes those before the readiness fail, and then the
    // second one.
    let writes = Arc::new(AtomicUsize::new(0));
    let slow = h.path("slow");
    let (fake, count, held) = (h.fake.clone(), Arc::clone(&writes), slow.clone());
    h.fake.on("POST", "/ndms/write", move |r| {
        let cmds = r.body["cmds"].as_array().expect("commands");
        let routes = cmds.iter().any(|c| c["ip"]["route"].is_object());
        if routes && (held.exists() || count.fetch_add(1, SeqCst) == 1) {
            let no = json!({"code": "ndms_timeout", "message": "late"});
            fake.rule("POST", "/ndms/write", 504, no);
        } else {
            fake.rule("POST", "/ndms/write", 200, json!({"replies": []}));
        }
    });
    std::fs::write(&slow, "").expect("written");
    let m = h.started().await;
    within("a start", async {
        while !h.path("slowed").exists() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    // The readiness finds a reason to converge waiting for it: the routes are
    // begun twice in one go.
    h.events(1).await;
    // The second time for what the last event left to do.
    h.heard().await;
    h.heard().await;
    let state = h.get("state").await.1;
    assert_eq!(state["routesError"]["code"], "notAdded");
    std::fs::remove_file(&slow).expect("removed");
    let state = h.written(|s| s["ready"] == true).await;
    assert_eq!(state["routesError"], Value::Null);
    assert_eq!(writes.load(SeqCst), 3);
    assert_eq!(m.stop().await, exit::OK);
}

// B61: many routes are written a batch at a time, and a disable that comes
// during the writing is not kept waiting until the end of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b61_routes_are_written_in_batches_between_commands() {
    let h = H::holder().await;
    h.store(&one_list());
    // Every other /32, so that none merge.
    let many: Vec<String> = (0..950)
        .map(|i| format!("192.0.{}.{}/32", i / 128, i % 128 * 2))
        .collect();
    h.lists(&[("ads", &many, 0)]);
    let (first, mut written) = mpsc::unbounded_channel();
    let (go, gate) = std::sync::mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    h.fake.on("POST", "/ndms/write", move |r| {
        if r.body["cmds"][0]["ip"]["route"].is_object() {
            let _ = first.send(());
            // Holds the first batch until the disable is on its way, without
            // holding the worker's I/O with it.
            tokio::task::block_in_place(|| {
                let _ = gate.lock().expect("no panic").recv();
            });
        }
    });
    let m = h.started().await;
    written.recv().await.expect("the first batch");
    let (disabled, _) = tokio::join!(h.post("disable", Value::Null), async {
        let mut freed = h.hits("GET", "/ndms/interfaces");
        // The request is in the module before the batch is let go.
        while h.get("state").await.0 != 200 {}
        drop(go);
        freed.recv().await
    });
    assert_eq!(disabled.0, 204, "{disabled:?}");
    let batches: Vec<usize> = h
        .fake
        .requests()
        .iter()
        .filter(|r| r.path == "/ndms/write")
        .filter(|r| r.body["cmds"][0]["ip"]["route"]["no"].is_null())
        .filter(|r| r.body["cmds"][0]["ip"]["route"].is_object())
        .map(|r| r.body["cmds"].as_array().expect("commands").len())
        .collect();
    assert!(batches.iter().all(|n| *n <= 100), "{batches:?}");
    assert!(
        batches.iter().sum::<usize>() < 951,
        "all was written before the disable: {batches:?}"
    );
    assert_eq!(h.data()["owned"], json!({"tun": null, "routes": [], "ntp": []}));
    let state = h.get("state").await.1;
    assert_eq!((&state["interface"], &state["pendingRoutes"]), (&Value::Null, &json!(0)));
    assert_eq!(m.stop().await, exit::OK);
}

// B63: shoes that never starts leaves what the rules send into a tunnel
// rejected, not direct, and the state says which. Without the sync before
// shoes answers nothing is written here: red.
#[tokio::test]
async fn b63_a_start_that_fails_still_rejects() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let router = Router::serve(&h);
    std::fs::write(h.path("fail"), "shoes: no\n").expect("written");
    let m = h.started().await;
    let state = h.written(|s| s["running"] == false).await;
    assert_eq!(state["lastError"]["code"], "shoes.exited");
    // The pools of Fake DNS are routes too.
    let all = json!(["198.18.0.0/15", "203.0.113.0/24", "fc00::/18"]);
    assert_eq!(state["blocked"], all);
    assert!(router.table().contains(&routed(&["203.0.113.0"])[0]));
    let added: Vec<Value> = h
        .commands()
        .into_iter()
        .filter(|c| c["ip"]["route"].is_object())
        .collect();
    assert!(!added.is_empty());
    assert!(
        added.iter().all(|c| c["ip"]["route"]["reject"] == true),
        "{added:?}"
    );

    std::fs::remove_file(h.path("fail")).expect("removed");
    let changed = model(json!({"rules": [{"ipCidrs": ["192.0.2.0/24"],
                                           "target": {"tunnel": "t-aaaaaa"}}]}));
    assert_eq!(h.put_model(&changed).await.0, 204);
    let state = h.serving().await;
    assert_eq!(state["blocked"], json!([]));
    assert_eq!(m.stop().await, exit::OK);
}

// B63, B58: shoes may wait for the way into its TUN before it says it is ready
// (0.3.8-awgm.4), so the link and the routes are there while it starts.
#[tokio::test]
async fn b63_the_link_and_the_routes_do_not_wait_for_a_ready_shoes() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let router = Router::serve(&h);
    std::fs::write(h.path("slow"), "").expect("written");
    let m = h.started().await;
    let route = routed(&["203.0.113.0"]).remove(0);
    h.events(1).await;
    assert!(router.table().contains(&route), "{:?}", router.table());
    let state = h.get("state").await.1;
    let told = json!([state["running"], state["starting"], state["ready"]]);
    assert_eq!(told, json!([true, true, false]));
    assert!(state["interface"].is_object(), "{state}");
    let up = h
        .commands()
        .into_iter()
        .any(|c| c["interface"]["OpkgTun0"]["up"] == true);
    assert!(up, "{:?}", h.commands());
    std::fs::remove_file(h.path("slow")).expect("removed");
    h.serving().await;
    assert_eq!(m.stop().await, exit::OK);
}

// B63: shoes killed twice stays stopped, and its routes stay.
#[tokio::test]
async fn b63_routes_stay_when_shoes_dies_for_good() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let router = Router::serve(&h);
    let m = h.started().await;
    let state = h.written(|s| s["ready"] == true).await;
    assert_eq!(state["blocked"], json!([]));
    std::fs::write(h.path("fail"), "shoes: no\n").expect("written");
    h.events(1).await;
    while h.published.try_recv().is_ok() {}
    let pid: i32 = h.starts()[0].parse().expect("a pid");
    // SAFETY: the shoes of this test.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    h.changed().await;
    let state = h.state_where(|s| s["running"] == false).await;
    assert_eq!(state["starting"], false);
    // The pools of Fake DNS are routes too.
    let all = json!(["198.18.0.0/15", "203.0.113.0/24", "fc00::/18"]);
    assert_eq!(state["blocked"], all);
    assert!(router.table().contains(&routed(&["203.0.113.0"])[0]));
    assert!(!h.route_changes(0).iter().any(|c| c.starts_with('-')));
    assert_eq!(m.stop().await, exit::OK);
}

// B63: a list that was not read in this run keeps what an earlier one routed,
// and it is added again, rejecting. A recorded route without it, from an
// earlier version of the module, gets it the same way.
#[tokio::test]
async fn b63_a_list_not_read_keeps_its_routes() {
    let mut h = H::holder().await;
    let mut data = json!({"schema": 1, "model": one_list(),
                          "owned": {"tun": "OpkgTun0", "routes": []}});
    data["owned"]["routes"] = json!(["203.0.113.0/24", "45.0.0.0/24"]);
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
    let router = Router::serve(&h);
    std::fs::write(
        h.path("fail"),
        "shoes: rule bootstrap ads: 404; no direct fallback\n",
    )
    .expect("written");
    let m = h.started().await;
    let state = h.written(|s| s["running"] == false).await;
    assert_eq!(state["lastError"]["ruleList"]["tag"], "ads");
    assert_eq!(state["blocked"], json!(["203.0.113.0/24", "45.0.0.0/24"]));
    assert_eq!(router.table(), routed(&["203.0.113.0", "45.0.0.0"]));
    assert!(!h.route_changes(0).iter().any(|c| c.starts_with('-')));
    assert_eq!(m.stop().await, exit::OK);
}

// B64: a disable removes the routes, then the interface.
#[tokio::test]
async fn b64_routes_go_before_the_interface() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let _router = Router::serve(&h);
    let m = h.started().await;
    h.written(|s| s["ready"] == true).await;
    assert_eq!(h.post("disable", json!({})).await.0, 204);
    let requests = h.fake.requests();
    let removal = requests
        .iter()
        .position(|r| r.body["cmds"][0]["ip"]["route"]["no"] == true)
        .expect("a removal");
    let delete = requests
        .iter()
        .position(|r| r.method == "DELETE" && r.path.starts_with("/ndms/interfaces"))
        .expect("the interface is removed");
    assert!(removal < delete);
    assert_eq!(m.stop().await, exit::OK);
}

// B64: a disable that could not remove the routes, or not read which there are,
// leaves the interface and the right; repeated, it finishes. Mutations: an error
// of either one is dropped in `teardown`: red.
#[tokio::test]
async fn b64_disable_keeps_the_interface_and_the_right_of_a_route_that_stays() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    h.written(|s| s["ready"] == true).await;
    let no = json!({"code": "ndms_rejected", "message": "no"});
    let late = json!({"code": "ndms_timeout", "message": "late"});
    let empty = || json!([]);
    let done = json!({"replies": []});
    for (method, path, status, refusal, works) in [
        ("POST", "/ndms/write", 502, &no, done),
        ("GET", "/ndms/rci/ip/route", 502, &no, empty()),
        ("GET", "/ndms/rci/ip/route", 504, &late, empty()),
        ("GET", "/ndms/rci/ipv6/route", 504, &late, empty()),
    ] {
        h.fake.rule(method, path, status, refusal.clone());
        let (status, body) = h.post("disable", json!({})).await;
        assert_eq!(
            (status, &body["code"]),
            (502, &json!("shoes.teardown_failed")),
            "{path}"
        );
        assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 0, "{path}");
        assert_eq!(h.count("DELETE /exclusive"), 0, "{path}");
        assert_eq!(h.data()["owned"]["tun"], "OpkgTun0", "{path}");
        h.fake.rule(method, path, 200, works);
    }
    // Firmware without IPv6.
    h.fake.rule("GET", "/ndms/rci/ipv6/route", 502, no);
    assert_eq!(h.post("disable", json!({})).await.0, 204);
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 1);
    assert_eq!(h.count("DELETE /exclusive"), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B64: after a reset of the settings only the router knows the routes. While it
// does not say, the interface stays. Mutation: the error of the read is dropped
// in `network`: red.
#[tokio::test]
async fn b64_uninstall_keeps_the_interface_when_the_routes_are_not_read() {
    let h = H::holder().await;
    installed(&h, Value::Null);
    std::fs::remove_file(h.path("data/shoes.json")).expect("removed");
    let late = json!({"code": "ndms_timeout", "message": "late"});
    h.fake.rule("GET", "/ndms/rci/ip/route", 504, late);
    assert_eq!(uninstall(&h).await, 1);
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 0);

    let route = json!([{"host": "192.0.2.7", "interface": "OpkgTun0", "comment": "awgm shoes"}]);
    h.fake.rule("GET", "/ndms/rci/ip/route", 200, route);
    assert_eq!(uninstall(&h).await, exit::OK);
    assert_eq!(h.route_changes(0), ["-192.0.2.7/255.255.255.255"]);
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 1);
}

// B64: an interface whose routes were not removed stays (F758).
#[tokio::test]
async fn b64_uninstall_keeps_the_interface_of_a_route_that_stays() {
    let h = H::holder().await;
    installed(&h, Value::Null);
    let no = json!({"code": "ndms_rejected", "message": "no"});
    h.fake.rule("POST", "/ndms/write", 502, no);
    assert_eq!(uninstall(&h).await, 1);
    assert!(
        !h.requests()
            .iter()
            .any(|r| r.starts_with("DELETE /ndms/interfaces")),
        "{:?}",
        h.requests()
    );
    assert_eq!(h.data()["owned"]["tun"], "OpkgTun0");
}

// B65: the model of the review is accepted, and the state says that its rule
// routes nothing.
#[tokio::test]
async fn b65_the_state_names_what_is_not_routed() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    let direct = model(json!({
        "rules": [{"ipCidrs": ["1.0.0.0/8"], "target": {"tunnel": "t-aaaaaa"}}]
    }));
    assert_eq!(h.put_model(&direct).await.0, 204);
    // One read of the start, two of the reload.
    h.settled(3).await;
    let state = h.state_where(|s| s["unrouted"] != json!([])).await;
    assert_eq!(state["unrouted"][0]["rule"], 0);
    assert_eq!(state["unrouted"][0]["ranges"], json!(["1.0.0.0/8"]));
    assert_eq!(state["unrouted"][0]["code"], "dnsServer");
    assert_eq!(m.stop().await, exit::OK);
}

// B2: `shoes -V` is run once for a binary, whatever asks, and again for a
// replaced one.
#[tokio::test]
async fn b2_the_version_is_asked_once_per_binary() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    h.events(3).await;
    assert_eq!(h.get("state").await.0, 200);
    assert_eq!(h.get("state").await.0, 200);
    let asked = || {
        std::fs::read_to_string(h.path("asked"))
            .expect("asked")
            .len()
    };
    assert_eq!(asked(), 1);
    // As an update does: another file under the same name.
    let next = h.d.script("next", SHOES);
    std::fs::rename(next, h.path("mod/bin/shoes")).expect("replaced");
    assert_eq!(h.get("state").await.0, 200);
    assert_eq!(asked(), 2);
    assert_eq!(m.stop().await, exit::OK);
}

// B44, B49: why an enable was refused, and why the right was not given back,
// stay in the state.
#[tokio::test]
async fn b49_the_reasons_of_refusals_are_in_the_state() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    let no = json!({"code": "internal", "message": "the core says no"});
    h.fake.rule("DELETE", "/exclusive", 500, no);
    assert_ne!(h.post("disable", json!({})).await.0, 204);
    let state = h.get("state").await.1;
    assert_eq!(
        state["lastError"]["code"], "shoes.right_not_freed",
        "{state}"
    );
    let message = state["lastError"]["message"].as_str().expect("text");
    assert!(message.contains("the core says no"), "{message}");

    std::fs::remove_file(h.path("mod/bin/shoes")).expect("removed");
    assert_eq!(h.post("enable", json!({})).await.0, 409);
    let state = h.get("state").await.1;
    assert_eq!(state["lastError"]["code"], "shoes.not_ready", "{state}");
    assert_eq!(state["lastError"]["message"], "Absent");
    assert_eq!(m.stop().await, exit::OK);
}

// B42: what is refused leaves the file as it was.
#[tokio::test]
async fn b42_a_bad_model_is_not_written() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    assert_eq!(h.put_model(&one_rule()).await.0, 204);
    let kept = h.data()["model"].clone();
    let mut unknown = one_rule();
    unknown["colour"] = json!(1);
    let (status, body) = h.put_model(&unknown).await;
    assert_eq!((status, &body["code"]), (400, &json!("invalid_body")));
    let stranger = model(json!({"fallback": {"tunnel": "t-zzzzzz"}}));
    let no_group = model(json!({"fallback": {"group": "none"}}));
    let no_set = model(json!({"rules": [{"ruleSets": ["x"], "target": "block"}]}));
    for bad in [&stranger, &no_group, &no_set] {
        let (status, body) = h.put_model(bad).await;
        assert_eq!(
            (status, &body["code"]),
            (400, &json!("shoes.invalid_model")),
            "{body}"
        );
    }
    assert_eq!(
        h.put_model(&no_set).await.1["details"],
        json!({"field": "rules[0].ruleSets"})
    );
    std::fs::write(h.path("refuse"), "shoes: no such thing\n").expect("written");
    let (status, body) = h
        .put_model(&model(json!({"dnsServers": ["udp://9.9.9.9"]})))
        .await;
    assert_eq!(
        (status, &body["code"]),
        (400, &json!("shoes.invalid_model"))
    );
    assert!(
        body["message"]
            .as_str()
            .expect("text")
            .contains("no such thing"),
        "{body}"
    );
    assert_eq!(h.data()["model"], kept);
    // A tunnel that is stored and was deleted since stays valid.
    std::fs::remove_file(h.path("refuse")).expect("removed");
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let mut again = one_rule();
    again["dnsServers"] = json!(["udp://9.9.9.9"]);
    assert_eq!(h.put_model(&again).await.0, 204);
    let (status, read) = h.get("model").await;
    assert_eq!(
        (status, &read["dnsServers"], &read["rules"][0]["ipCidrs"]),
        (200, &again["dnsServers"], &again["rules"][0]["ipCidrs"])
    );
    assert_eq!(h.data()["model"], read);
    assert_eq!(m.stop().await, exit::OK);
}

// B10, B41: titles are kept with the model, without the spaces around them, and
// a change of them alone does not touch shoes.
#[tokio::test]
async fn b41_a_title_is_given_back_and_shoes_is_left_alone() {
    let mut h = H::holder().await;
    let mut titled = one_list();
    titled["groups"] = json!([{"tag": "auto", "kind": "selector", "members": ["t-aaaaaa"]}]);
    h.store(&titled);
    let m = h.started().await;
    h.serving().await;
    titled["groups"][0]["title"] = json!("  Для телевизора ");
    titled["ruleSets"][0]["title"] = json!("Реклама");
    assert_eq!(h.put_model(&titled).await.0, 204);
    let read = h.get("model").await.1;
    assert_eq!(read["groups"][0]["title"], "Для телевизора");
    assert_eq!(read["ruleSets"][0]["title"], "Реклама");
    assert_eq!(h.data()["model"], read);
    // The convergence of the model is one of those it waits for.
    h.events(1).await;
    assert_eq!((h.starts().len(), h.hups()), (1, 0));
    assert_eq!(m.stop().await, exit::OK);
}

// B42: a title is 1-64 characters without the spaces around it, none of them a
// control one; what is refused is named and not written.
#[tokio::test]
async fn b42_bad_title_is_refused() {
    let h = H::new().await;
    let m = h.started().await;
    let mut titled = one_list();
    titled["groups"] = json!([{"tag": "a", "kind": "selector", "members": ["t-aaaaaa"]},
                              {"tag": "b", "kind": "selector", "members": ["t-aaaaaa"]}]);
    let long = "ы".repeat(65);
    for (list, index) in [("groups", 1), ("ruleSets", 0)] {
        for bad in ["", " \t ", &long, "a\nb"] {
            let mut model = titled.clone();
            model[list][index]["title"] = json!(bad);
            let (status, body) = h.put_model(&model).await;
            assert_eq!(
                (status, &body["code"], &body["details"]),
                (
                    400,
                    &json!("shoes.invalid_model"),
                    &json!({"field": format!("{list}[{index}].title")})
                ),
                "{bad:?}: {body}"
            );
        }
    }
    assert!(!h.path("data/shoes.json").exists());
    titled["groups"][1]["title"] = json!(format!(" {} ", "ы".repeat(64)));
    titled["ruleSets"][0]["title"] = json!("x");
    assert_eq!(h.put_model(&titled).await, (204, Value::Null));
    assert_eq!(m.stop().await, exit::OK);
}

// B42: a refusal names the place in the model, one row for each of them; the
// page finds the field by it. What `shoes check` refuses has no place.
#[tokio::test]
async fn b42_refusals_name_the_field() {
    let h = H::new().await;
    let m = h.started().await;
    let known = json!({"tunnel": "t-aaaaaa"});
    let stranger = json!({"tunnel": "t-zzzzzz"});
    let rule = |changes: Value| {
        let mut second = json!({"domains": ["b.example"], "target": known});
        for (key, change) in changes.as_object().expect("an object") {
            second[key] = change.clone();
        }
        json!({"rules": [{"domains": ["a.example"], "target": known}, second]})
    };
    let group = |tag: &str, members: &[&str]| {
        json!({"groups": [{"tag": "first", "kind": "selector", "members": ["t-aaaaaa"]},
                          {"tag": tag, "kind": "fallback", "members": members}]})
    };
    let list = |changes: Value| {
        let mut second = json!({"tag": "b", "url": "https://e.example/b", "format": "srs"});
        for (key, change) in changes.as_object().expect("an object") {
            second[key] = change.clone();
        }
        json!({"ruleSets": [{"tag": "a", "url": "https://e.example/a", "format": "srs"}, second]})
    };
    let pools = |v4: &str, v6: &str| json!({"fakeIp": {"enabled": true, "ipv4Range": v4, "ipv6Range": v6}});
    let rewrite = |first: &str, pattern: &str, addresses: &[&str]| {
        json!({"rewrites": [{"pattern": first, "addresses": ["192.0.2.1"]},
                            {"pattern": pattern, "addresses": addresses}]})
    };
    let v6 = "fc00::/18";
    let v4 = "198.18.0.0/15";
    let mut often = list(json!({"updateInterval": "1h"}));
    often["ruleCacheDir"] = json!("lists");
    let refused = [
        (rule(json!({"target": {"group": "none"}})), "rules[1].target"),
        (rule(json!({"target": stranger})), "rules[1].target"),
        (json!({"fallback": {"group": "none"}}), "fallback"),
        (json!({"fallback": stranger}), "fallback"),
        (rule(json!({"domains": []})), "rules[1]"),
        (rule(json!({"domains": ["a b"]})), "rules[1].domains"),
        (rule(json!({"domainSuffixes": ["a b"]})), "rules[1].domainSuffixes"),
        (rule(json!({"ipCidrs": ["1.2.3.4/33"]})), "rules[1].ipCidrs"),
        (rule(json!({"sources": ["x"]})), "rules[1].sources"),
        (rule(json!({"ruleSets": ["none"]})), "rules[1].ruleSets"),
        (group("second", &["t-aaaaaa", "t-zzzzzz"]), "groups[1].members"),
        (group("second", &[]), "groups[1]"),
        (group("second", &["t-aaaaaa", "t-aaaaaa"]), "groups[1]"),
        (group("first", &["t-aaaaaa"]), "groups[1]"),
        (group("t-aaaaaa", &["t-aaaaaa"]), "groups[1]"),
        (group("a b", &["t-aaaaaa"]), "groups[1]"),
        (list(json!({"via": "t-zzzzzz"})), "ruleSets[1].via"),
        (list(json!({"tag": "a"})), "ruleSets[1]"),
        (list(json!({"url": "file:///b"})), "ruleSets[1]"),
        (often, "ruleSets[1].updateInterval"),
        (json!({"dnsServers": []}), "dnsServers"),
        (json!({"dnsServers": ["1.1.1.1"]}), "dnsServers"),
        (pools("x", v6), "fakeIp.ipv4Range"),
        (pools("198.18.0.0/31", v6), "fakeIp.ipv4Range"),
        // One value in both: right for the first, wrong for the second.
        (pools(v4, v4), "fakeIp.ipv6Range"),
        (rewrite("a.example", "*", &["192.0.2.2"]), "rewrites[1]"),
        (rewrite("a.example", "a.example", &[]), "rewrites[1]"),
        (
            rewrite("a.example", "b.example", &["192.0.2.2", "192.0.2.300"]),
            "rewrites[1].addresses",
        ),
        (
            rewrite("a*.example.com", "*bcd.example.com", &["192.0.2.2"]),
            "rewrites[1]",
        ),
        (json!({"ruleCacheDir": "../x"}), "ruleCacheDir"),
    ];
    for (changes, field) in refused {
        let (status, body) = h.put_model(&model(changes.clone())).await;
        assert_eq!(
            (status, &body["code"], &body["details"]),
            (400, &json!("shoes.invalid_model"), &json!({"field": field})),
            "{changes}: {body}"
        );
    }
    std::fs::write(h.path("refuse"), "shoes: no such thing\n").expect("written");
    let (status, body) = h.put_model(&one_rule()).await;
    assert_eq!(
        (status, &body["code"], &body["details"]),
        (400, &json!("shoes.invalid_model"), &json!({"stage": "check"})),
        "{body}"
    );
    assert!(!h.path("data/shoes.json").exists());
    assert_eq!(m.stop().await, exit::OK);
}

// B49: the page shows the choice of a selector whether shoes runs or not: the
// one the user made while the group has it, else the first member.
#[tokio::test]
async fn b49_choices_are_in_the_state_without_shoes() {
    let h = H::new().await;
    let groups = |auto: &[&str]| {
        model(json!({"groups": [
            {"tag": "auto", "kind": "selector", "members": auto},
            {"tag": "untouched", "kind": "selector", "members": ["t-bbbbbb", "t-aaaaaa"]},
            {"tag": "best", "kind": "urlTest", "members": ["t-aaaaaa"]}
        ]}))
    };
    let data = json!({"schema": 1, "model": groups(&["t-aaaaaa", "t-bbbbbb"]),
                      "owned": {"tun": null, "routes": []},
                      "choices": {"auto": "t-bbbbbb", "best": "t-aaaaaa", "gone": "t-aaaaaa"}});
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
    let m = h.started().await;
    let state = h.get("state").await.1;
    assert_eq!((&state["right"]["held"], &state["running"]), (&json!(false), &json!(false)));
    assert_eq!(
        state["choices"],
        json!({"auto": "t-bbbbbb", "untouched": "t-bbbbbb"})
    );
    assert_eq!(h.put_model(&groups(&["t-aaaaaa"])).await.0, 204);
    assert_eq!(
        h.get("state").await.1["choices"],
        json!({"auto": "t-aaaaaa", "untouched": "t-bbbbbb"})
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B49: a FIRC that runs is said before an enable: from its lock, without
// taking the right or running `fircd`. Whoever holds the right, the core has
// the lock then, and it is not a FIRC.
#[tokio::test]
async fn b49_a_running_firc_is_said_without_the_right() {
    let h = H::new().await;
    fircd(&h, "exit 0");
    let m = h.started().await;
    let right = async || h.get("state").await.1["right"].clone();
    let free = json!({"held": false, "holder": null, "lock": null, "error": null});
    assert_eq!(right().await, free);
    let lock = std::fs::File::create(h.path("fircd.lock")).expect("made");
    assert_eq!(right().await, free);
    lock.lock().expect("a free lock");
    assert_eq!(
        right().await,
        json!({"held": false, "holder": null, "lock": "FIRC", "error": null})
    );
    for holder in ["shoes", "firc"] {
        let held = json!({"group": "routing", "holder": holder});
        h.fake.rule("GET", "/exclusive", 200, held);
        assert_eq!(
            right().await,
            json!({"held": holder == "shoes", "holder": holder, "lock": null, "error": null})
        );
    }
    let nobody = json!({"group": "routing"});
    h.fake.rule("GET", "/exclusive", 200, nobody);
    lock.unlock().expect("unlocked");
    assert_eq!(right().await, free);
    // What cannot be read is not a FIRC that does not run: a link to itself.
    std::fs::remove_file(h.path("fircd.lock")).expect("removed");
    std::os::unix::fs::symlink("fircd.lock", h.path("fircd.lock")).expect("made");
    let unread = right().await;
    assert_eq!((&unread["held"], &unread["lock"]), (&json!(false), &Value::Null));
    let why = unread["error"].as_str().expect("said");
    assert!(why.starts_with("the lock of FIRC was not read: "), "{why}");
    assert_eq!(h.count("POST /exclusive"), 0);
    assert_eq!(fircd_runs(&h), Vec::<String>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B50: an interface removed from outside is made again, with its routes, and
// shoes started on it.
#[tokio::test]
async fn b50_a_destroyed_interface_is_made_again() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    h.fake.rule("GET", "/ndms/interfaces", 200, json!([]));
    h.fake.emit(CoreEvent::IfaceChanged {
        id: "OpkgTun5".into(),
        hook: HookName::IfDestroyed,
    });
    h.fake.emit(CoreEvent::IfaceChanged {
        id: "OpkgTun0".into(),
        hook: HookName::IfDestroyed,
    });
    // Until the manager is done with it, the state is still that of before.
    h.events(1).await;
    h.serving().await;
    assert_eq!(h.starts().len(), 2);
    assert_eq!(h.count("POST /ndms/interfaces"), 2);
    assert_eq!(
        h.commands()
            .iter()
            .filter(|c| c["ip"]["route"]["auto"] == true)
            .count(),
        2
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B50: the interface is the one the core's creation names, whatever its list
// says; what is recorded is removed even when the list does not have it, and an
// interface that is no longer the module's does not stop a disable.
#[tokio::test]
async fn b50_the_core_names_the_interface() {
    let mut h = H::holder().await;
    h.fake.rule(
        "POST",
        "/ndms/interfaces",
        409,
        json!({"code": "conflict", "message": "exists", "details": {"id": "OpkgTun4"}}),
    );
    let m = h.started().await;
    let state = h.serving().await;
    assert_eq!(
        state["interface"],
        json!({"id": "OpkgTun4", "kernel": "opkgtun4"})
    );
    assert_eq!(h.data()["owned"]["tun"], "OpkgTun4");
    h.fake.rule("GET", "/ndms/interfaces", 200, json!([]));
    h.fake.rule(
        "DELETE",
        "/ndms/interfaces",
        403,
        json!({"code": "not_owned", "message": "foreign"}),
    );
    assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun4"), 1);
    assert_eq!(h.count("DELETE /exclusive"), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B34: the run directory is empty at every start of the module, so the choice
// of a selector is in the data file and shoes gets it from there. A choice
// stays while its group is not in the model.
#[tokio::test]
async fn b34_a_choice_survives_a_restart_of_the_module() {
    use std::os::unix::fs::PermissionsExt;
    let mut h = H::holder().await;
    let grouped = model(json!({
        "groups": [{"tag": "auto", "kind": "selector", "members": ["t-aaaaaa", "t-bbbbbb"]}],
        "fallback": {"group": "auto"}
    }));
    h.store(&grouped);
    let m = h.started().await;
    h.serving().await;
    assert_eq!(
        std::fs::read_to_string(h.path("given")).expect("written"),
        ""
    );
    let choice = json!({"group": "auto", "tunnel": "t-bbbbbb"});
    assert_eq!(h.post("select", choice).await.0, 204);
    assert_eq!(h.data()["choices"], json!({"auto": "t-bbbbbb"}));
    assert_eq!(m.stop().await, exit::OK);

    // As the core does before a start.
    std::fs::remove_dir_all(h.path("run")).expect("removed");
    std::fs::create_dir(h.path("run")).expect("made");
    std::fs::remove_file(h.path("given")).expect("removed");
    h.controller = controller(h.path("run"), Arc::clone(&h.streams));
    let m = h.started().await;
    h.serving().await;
    let given = std::fs::read_to_string(h.path("given")).expect("written");
    assert_eq!(
        serde_json::from_str::<Value>(&given).expect("json"),
        json!({"version": 1, "selected": {"auto": "via.t-bbbbbb"}})
    );
    let mode = std::fs::metadata(h.path("run/selections.json"))
        .expect("there")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);

    assert_eq!(h.put_model(&one_rule()).await.0, 204);
    assert_eq!(h.data()["choices"], json!({"auto": "t-bbbbbb"}));
    assert_eq!(m.stop().await, exit::OK);
}

// B53: tunnels by id, the choice of a group without `via.`, tests and selection.
#[tokio::test]
async fn b53_nodes_delay_and_select() {
    let mut h = H::holder().await;
    h.store(&model(json!({
        "groups": [{"tag": "auto", "kind": "selector", "members": ["t-aaaaaa", "t-bbbbbb"]},
                   {"tag": "best", "kind": "urlTest", "members": ["t-aaaaaa"]}],
        "fallback": {"group": "auto"}
    })));
    let m = h.started().await;
    h.serving().await;
    let (status, nodes) = h.get("nodes").await;
    assert_eq!(status, 200, "{nodes}");
    assert_eq!(
        nodes["tunnels"],
        json!([{"id": "t-aaaaaa", "name": "name of t-aaaaaa", "delayMs": 41},
               {"id": "t-bbbbbb", "name": null, "delayMs": null}])
    );
    assert_eq!(
        nodes["groups"][0],
        json!({"tag": "auto", "kind": "selector", "now": "t-aaaaaa", "members": ["t-aaaaaa", "t-bbbbbb"]})
    );
    assert!(!nodes.to_string().contains("via."));
    assert_eq!(
        h.post("delay", json!({"tunnel": "t-aaaaaa"})).await,
        (200, json!({"outcome": "ok", "delayMs": 57}))
    );
    assert_eq!(
        h.post(
            "delay",
            json!({"group": "auto", "url": "http://x.example/"})
        )
        .await,
        (200, json!({"members": {"t-aaaaaa": 12}}))
    );
    assert_eq!(h.post("delay", json!({"tunnel": "t-zzzzzz"})).await.0, 404);
    assert_eq!(h.post("delay", json!({})).await.0, 400);
    while h.controller.try_recv().is_ok() {}
    assert_eq!(
        h.post("select", json!({"group": "auto", "tunnel": "t-bbbbbb"}))
            .await,
        (204, Value::Null)
    );
    assert_eq!(
        h.controller.try_recv().expect("a request"),
        (
            "PUT /proxies/auto".to_owned(),
            r#"{"name":"via.t-bbbbbb"}"#.to_owned()
        )
    );
    let (status, body) = h
        .post("select", json!({"group": "best", "tunnel": "t-aaaaaa"}))
        .await;
    assert_eq!(
        (status, &body["code"]),
        (400, &json!("shoes.not_selectable"))
    );
    assert_eq!(
        h.post("select", json!({"group": "auto", "tunnel": "t-zzzzzz"}))
            .await
            .0,
        404
    );
    assert_eq!(h.post("disable", json!({})).await.0, 204);
    let (status, body) = h.get("nodes").await;
    assert_eq!((status, &body["code"]), (409, &json!("shoes.not_running")));
    assert_eq!(m.stop().await, exit::OK);
}

// B53: another window learns of a choice: there is nothing else to tell it.
#[tokio::test]
async fn b53_select_publishes_state() {
    let mut h = H::holder().await;
    h.store(&model(json!({
        "fakeIp": {"enabled": false, "ipv4Range": "198.18.0.0/15", "ipv6Range": null},
        "groups": [{"tag": "auto", "kind": "selector", "members": ["t-aaaaaa", "t-bbbbbb"]}]
    })));
    let m = h.started().await;
    h.serving().await;
    h.events(1).await;
    // What another window reads when it is told.
    let (tx, mut told) = mpsc::unbounded_channel();
    let data = h.path("data/shoes.json");
    h.fake.on("POST", "/events", move |r| {
        let data: Value =
            serde_json::from_slice(&std::fs::read(&data).expect("a file")).expect("json");
        let _ = tx.send((r.body["resource"].clone(), data["choices"].clone()));
    });
    let choice = json!({"group": "auto", "tunnel": "t-bbbbbb"});
    assert_eq!(h.post("select", choice).await.0, 204);
    assert_eq!(
        told.try_recv(),
        Ok((json!("shoes.state"), json!({"auto": "t-bbbbbb"})))
    );
    assert_eq!(
        h.get("state").await.1["choices"],
        json!({"auto": "t-bbbbbb"})
    );
    assert_eq!(m.stop().await, exit::OK);
}

/// Selectors of two tunnels, `t-bbbbbb` chosen.
fn chosen(h: &H) {
    let data = json!({"schema": 1, "owned": {"tun": null, "routes": []},
        "choices": {"auto": "t-bbbbbb"},
        "model": model(json!({
            "groups": [{"tag": "auto", "kind": "selector", "members": ["t-aaaaaa", "t-bbbbbb"]}]
        }))});
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
}

// B34: a choice that cannot be written is taken back in shoes, so the state
// says what is in use; when shoes refuses that, the answer says so.
#[tokio::test]
async fn b34_a_choice_that_is_not_written_is_undone() {
    let mut h = H::holder().await;
    chosen(&h);
    let m = h.started().await;
    h.serving().await;
    // Nothing can be renamed onto a directory that is not empty.
    std::fs::remove_file(h.path("data/shoes.json")).expect("removed");
    std::fs::create_dir_all(h.path("data/shoes.json/x")).expect("made");
    while h.controller.try_recv().is_ok() {}
    let first = json!({"group": "auto", "tunnel": "t-aaaaaa"});
    let put = |tunnel: &str| ("PUT /proxies/auto".to_owned(), json!({"name": format!("via.{tunnel}")}).to_string());
    let (status, body) = h.post("select", first.clone()).await;
    assert_eq!((status, &body["code"]), (500, &json!("internal")), "{body}");
    let message = body["message"].as_str().expect("text");
    assert!(message.contains("t-bbbbbb stays in use"), "{message}");
    let sent: Vec<_> = h.controller.try_iter().collect();
    assert_eq!(sent, [put("t-aaaaaa"), put("t-bbbbbb")]);
    assert_eq!(h.get("state").await.1["choices"], json!({"auto": "t-bbbbbb"}));

    std::fs::write(h.path("stuck"), "via.t-bbbbbb").expect("written");
    let (status, body) = h.post("select", first).await;
    assert_eq!((status, &body["code"]), (500, &json!("shoes.choice_not_kept")), "{body}");
    let message = body["message"].as_str().expect("text");
    assert!(message.contains("t-aaaaaa is in use until"), "{message}");
    assert_eq!(m.stop().await, exit::OK);
}

// B34: a choice waits until the one before it is written, so that shoes and the
// file end with the same one.
#[tokio::test]
async fn b34_choices_are_made_one_at_a_time() {
    let mut h = H::holder().await;
    chosen(&h);
    let m = h.started().await;
    h.serving().await;
    let choose = |tunnel: &str| h.post("select", json!({"group": "auto", "tunnel": tunnel}));
    std::fs::write(h.path("hold"), "").expect("written");
    let (one, other) = tokio::join!(choose("t-aaaaaa"), async {
        h.asked("PUT /proxies/auto").await;
        // The answer to the first comes when the second is in the module.
        let (other, ()) = tokio::join!(choose("t-bbbbbb"), async {
            for _ in 0..3 {
                assert_eq!(h.get("state").await.0, 200);
            }
            std::fs::remove_file(h.path("hold")).expect("removed");
        });
        other
    });
    assert_eq!((one.0, other.0), (204, 204));
    let at_put: Value =
        serde_json::from_slice(&std::fs::read(h.path("at_put")).expect("a file")).expect("json");
    assert_eq!(at_put["choices"], json!({"auto": "t-aaaaaa"}));
    assert_eq!(h.data()["choices"], json!({"auto": "t-bbbbbb"}));
    assert_eq!(m.stop().await, exit::OK);
}

// B66: a client that goes away while shoes takes the choice leaves the choice
// in the file and the state published. The stop waits for it, so nothing here
// waits for ever.
#[tokio::test]
async fn b66_a_choice_does_not_need_its_client() {
    let mut h = H::holder().await;
    chosen(&h);
    let m = h.started().await;
    h.serving().await;
    h.events(1).await;
    while h.published.try_recv().is_ok() {}
    std::fs::write(h.path("hold"), "").expect("written");
    let client = h.ask("POST", "select", &json!({"group": "auto", "tunnel": "t-aaaaaa"}));
    h.asked("PUT /proxies/auto").await;
    h.hang_up(client).await;
    assert!(h.published.try_recv().is_err());
    std::fs::remove_file(h.path("hold")).expect("removed");
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(h.data()["choices"], json!({"auto": "t-aaaaaa"}));
    assert_eq!(h.published.try_recv().expect("published"), "shoes.state");
}

// B66: the same for a model, whose client goes while shoes checks it.
#[tokio::test]
async fn b66_a_model_does_not_need_its_client() {
    let mut h = H::new().await;
    let m = h.started().await;
    while h.published.try_recv().is_ok() {}
    std::fs::write(h.path("pause"), "").expect("written");
    let client = h.ask("PUT", "model", &one_rule());
    while !h.path("paused").exists() {
        tokio::task::yield_now().await;
    }
    h.hang_up(client).await;
    std::fs::remove_file(h.path("paused")).expect("removed");
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(h.data()["model"]["rules"][0]["ipCidrs"], json!(["203.0.113.0/24"]));
    assert_eq!(h.published.try_recv().expect("published"), "shoes.model");
}

// B66: a disable whose client went before its turn came is carried out, the
// right given back.
#[tokio::test]
async fn b66_a_disable_does_not_need_its_client() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    h.serving().await;
    // The manager is at the check of another configuration.
    std::fs::write(h.path("pause"), "").expect("written");
    let other = tunnels(&[("t-aaaaaa", Some("nwg7"))]);
    h.fake.rule("GET", "/tunnels", 200, other);
    h.fake.emit(CoreEvent::TunnelChanged {
        id: "t-aaaaaa".parse().expect("an id"),
    });
    while !h.path("paused").exists() {
        tokio::task::yield_now().await;
    }
    let client = h.ask("POST", "disable", &json!({}));
    h.hang_up(client).await;
    std::fs::remove_file(h.path("paused")).expect("removed");
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(h.count("DELETE /exclusive"), 1);
    assert_eq!(h.data()["owned"], json!({"tun": null, "routes": [], "ntp": []}));
}

// B66: shoes is stopped while a change is waited for, not after it: a controller
// that does not answer would keep the module longer than the core allows.
#[tokio::test]
async fn b66_a_stop_does_not_leave_shoes_until_the_change_is_done() {
    let mut h = H::holder().await;
    chosen(&h);
    let m = h.started().await;
    h.serving().await;
    std::fs::write(h.path("hold"), "").expect("written");
    let client = h.ask("POST", "select", &json!({"group": "auto", "tunnel": "t-aaaaaa"}));
    h.asked("PUT /proxies/auto").await;
    m.stop.send(()).expect("runs");
    let pid = h.starts().pop().expect("a shoes");
    while alive(&pid) {
        tokio::task::yield_now().await;
    }
    std::fs::remove_file(h.path("hold")).expect("removed");
    assert_eq!(m.task.await.expect("no panic"), exit::OK);
    assert_eq!(h.data()["choices"], json!({"auto": "t-aaaaaa"}));
    drop(client);
}

// B66: a stop waits for a change that has begun, whose client learns that it was
// made, and takes no new one.
#[tokio::test]
async fn b66_a_stop_waits_for_a_change_that_has_begun() {
    let h = H::new().await;
    let m = h.started().await;
    std::fs::write(h.path("pause"), "").expect("written");
    let client = h.ask("PUT", "model", &one_rule());
    while !h.path("paused").exists() {
        tokio::task::yield_now().await;
    }
    m.stop.send(()).expect("runs");
    for _ in 0..3 {
        assert_eq!(h.get("state").await.0, 200);
    }
    assert!(!m.task.is_finished());
    let other = model(json!({}));
    let ((status, body), ()) = tokio::join!(h.put_model(&other), async {
        for _ in 0..3 {
            assert_eq!(h.get("state").await.0, 200);
        }
        std::fs::remove_file(h.path("paused")).expect("removed");
    });
    assert_eq!((status, &body["code"]), (503, &json!("unavailable")), "{body}");
    assert_eq!(m.task.await.expect("no panic"), exit::OK);
    assert_eq!(h.data()["model"]["rules"][0]["ipCidrs"], json!(["203.0.113.0/24"]));
    let answer = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        BufReader::new(client).read_line(&mut line).map(|_| line)
    });
    let line = answer.await.expect("no panic").expect("an answer");
    assert_eq!(line, "HTTP/1.1 204 No Content\r\n");
}

// B53: a group checks its members under their `via.` names, `POST delay` a
// tunnel under its own; the delay is that of the latest test of both.
#[tokio::test]
async fn b53_delay_comes_from_group_checks() {
    let mut h = H::holder().await;
    let members = ["t-aaaaaa", "t-bbbbbb", "t-cccccc", "t-dddddd"];
    h.store(&model(json!({
        "groups": [{"tag": "best", "kind": "urlTest", "members": members}]
    })));
    let node = |tests: &[(&str, u16)]| {
        let history: Vec<Value> = tests
            .iter()
            .map(|(second, delay)| {
                json!({"time": format!("2026-12-24T10:00:{second}+00:00"), "delay": delay})
            })
            .collect();
        json!({"type": "Direct", "history": history})
    };
    let proxies = json!({"proxies": {
        "t-aaaaaa": node(&[]), "via.t-aaaaaa": node(&[("01", 80), ("02", 42)]),
        "t-bbbbbb": node(&[("01", 80)]), "via.t-bbbbbb": node(&[("01.5", 43)]),
        "t-cccccc": node(&[("03", 44)]), "via.t-cccccc": node(&[("02.123456", 80)]),
        // The latest test failed.
        "t-dddddd": node(&[("01", 80)]), "via.t-dddddd": node(&[("02", 0)])
    }});
    std::fs::write(h.path("proxies"), proxies.to_string()).expect("written");
    let m = h.started().await;
    h.serving().await;
    let nodes = h.get("nodes").await.1;
    let delays: Vec<&Value> = nodes["tunnels"]
        .as_array()
        .expect("tunnels")
        .iter()
        .map(|t| &t["delayMs"])
        .collect();
    assert_eq!(delays, [&json!(42), &json!(43), &json!(44), &Value::Null]);
    assert_eq!(m.stop().await, exit::OK);
}

// B54.
#[tokio::test]
async fn b54_another_version_is_refused() {
    let h = H::new().await;
    let m = h.started().await;
    for version in [Some("0.0.0"), None] {
        let (status, body) = h.call("POST", "enable", version, "").await;
        assert_eq!((status, &body["code"]), (409, &json!("version_mismatch")));
    }
    assert_eq!(h.count("POST /exclusive"), 0);
    assert_eq!(m.stop().await, exit::OK);
}

// Only `log.rs` prints. Mutation: `eprintln!` elsewhere: red.
#[test]
fn prints_only_via_log() {
    let prints = |code: &str| {
        ["println", "eprintln", "print", "eprint", "dbg"]
            .iter()
            .any(|m| code.contains(&format!("{m}!(")))
    };
    assert!(prints(&format!("{}!(1)", "dbg")));
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for entry in std::fs::read_dir(src).expect("src") {
        let path = entry.expect("an entry").path();
        // Stand-in scripts of the tests are not the module.
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .expect("a name")
            .to_owned();
        if name.ends_with(".rs") && name != "log.rs" && name != "testdir.rs" {
            let code = std::fs::read_to_string(&path).expect("text");
            let code = code.split("#[cfg(test)]").next().expect("a first part");
            assert!(!prints(code), "{name}");
        }
    }
}

/// Runs `bin uninstall` with the environment of the module.
async fn uninstall(h: &H) -> u8 {
    crate::uninstall(|k| h.env.get(k).cloned()).await
}

/// A model with one list, the file of that list, and what the module made.
fn installed(h: &H, cache: Value) -> String {
    let list = json!({"tag": "ads", "url": "https://lists.example/a.srs", "format": "srs",
                      "updateInterval": null, "via": null});
    let set = serde_json::from_value(list.clone()).expect("a list");
    let data = json!({"schema": 1,
                      "model": model(json!({"ruleSets": [list], "ruleCacheDir": cache})),
                      "owned": {"tun": "OpkgTun0", "routes": ["203.0.113.0/24"]}});
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([iface("AWG Manager shoes [awgm:shoes/tun]")]),
    );
    format!("{}.rules", crate::rulelist::identity(&set))
}

fn fill(dir: &std::path::Path, names: &[&str]) {
    std::fs::create_dir_all(dir).expect("made");
    for name in names {
        std::fs::write(dir.join(name), "x").expect("written");
    }
}

// B57: the routes, the interface and the lists go; the right and the events of
// the core are not touched; a second run has nothing to do.
#[tokio::test]
async fn b57_uninstall_removes_what_is_outside_the_module() {
    let h = H::holder().await;
    let used = installed(&h, json!("shoes-rules"));
    let dir = h.path("data/shoes-rules");
    fill(&dir, &[&used, "owner.lock"]);
    assert_eq!(uninstall(&h).await, exit::OK);
    assert!(!dir.exists());
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 1);
    let commands = h.commands();
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert_eq!(commands[0]["ip"]["route"]["no"], true);
    assert_eq!(h.data()["owned"], json!({"tun": null, "routes": [], "ntp": []}));

    h.fake.rule("GET", "/ndms/interfaces", 200, json!([]));
    assert_eq!(uninstall(&h).await, exit::OK);
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 1);
    assert_eq!(h.commands().len(), 1);
    let requests = h.requests();
    assert!(
        requests.iter().all(|r| r.contains(" /ndms/")),
        "{requests:?}"
    );
}

// B57: each batch of removed routes leaves the record at once, so a cleanup
// that was cut short goes on where it stopped.
#[tokio::test]
async fn b57_a_cut_short_uninstall_goes_on_where_it_stopped() {
    let h = H::holder().await;
    installed(&h, Value::Null);
    let routes: Vec<String> = (0..250).map(|i| format!("192.0.2.{i}/32")).collect();
    let mut data = h.data();
    data["owned"]["routes"] = json!(routes);
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
    let writes = std::sync::atomic::AtomicUsize::new(0);
    let fake = h.fake.clone();
    // The second batch fails, and the interface stays.
    h.fake.on("POST", "/ndms/write", move |_| {
        if writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            fake.rule(
                "POST",
                "/ndms/write",
                504,
                json!({"code": "x", "message": "x"}),
            );
        }
    });
    let busy = json!({"code": "x", "message": "x"});
    h.fake.rule("DELETE", "/ndms/interfaces", 504, busy);
    assert_eq!(uninstall(&h).await, 1);
    assert_eq!(h.data()["owned"]["routes"], json!(routes[100..]));

    h.fake
        .rule("POST", "/ndms/write", 200, json!({"replies": []}));
    h.fake.rule("DELETE", "/ndms/interfaces", 204, Value::Null);
    let before = h.commands().len();
    assert_eq!(uninstall(&h).await, exit::OK);
    let left = &h.commands()[before..];
    assert_eq!(left.len(), 150);
    assert_eq!(left[0]["ip"]["route"]["network"], "192.0.2.100");
    assert_eq!(h.data()["owned"], json!({"tun": null, "routes": [], "ntp": []}));
}

// B56: a directory the model names inside the module's own one is in use, and
// only what shoes left above it goes.
#[tokio::test]
async fn b56_a_directory_inside_the_modules_own_one_stays() {
    let mut h = H::holder().await;
    let mut with = one_rule();
    with["ruleCacheDir"] = json!("shoes-rules/mine");
    h.store(&with);
    let own = h.path("data/shoes-rules");
    let old = format!("{}.rules", "0".repeat(64));
    fill(&own, &[&old, "owner.lock"]);
    fill(&own.join("mine"), &["owner.lock", "notes.txt"]);
    let m = h.started().await;
    h.serving().await;
    assert!(!own.join(&old).exists());
    assert!(own.join("mine/owner.lock").exists() && own.join("mine/notes.txt").exists());
    h.settled(1).await;
    // Without a cache the named directory is left as it is.
    assert_eq!(h.put_model(&model(json!({}))).await.0, 204);
    h.settled(1).await;
    assert!(!own.join("owner.lock").exists());
    assert!(own.join("mine/owner.lock").exists() && own.join("mine/notes.txt").exists());
    assert_eq!(m.stop().await, exit::OK);
}

// B57: the same at uninstall: of the named directory only the model's lists go.
#[tokio::test]
async fn b57_a_named_directory_inside_the_default_one_keeps_the_rest() {
    let h = H::new().await;
    let own = h.path("data/shoes-rules");
    let used = installed(&h, json!("shoes-rules/mine"));
    let old = format!("{}.rules", "0".repeat(64));
    fill(&own, &[&old, "owner.lock"]);
    fill(&own.join("mine"), &[&used, "notes.txt"]);
    assert_eq!(uninstall(&h).await, exit::OK);
    assert!(!own.join(&old).exists() && !own.join("mine").join(&used).exists());
    assert!(own.join("mine/notes.txt").exists());
}

// B57: of a directory the user named, only the files of the model's lists go.
#[tokio::test]
async fn b57_a_named_directory_keeps_what_is_not_the_models() {
    let h = H::new().await;
    let dir = h.path("lists");
    let used = installed(&h, json!(dir.to_str().expect("text")));
    let other = format!("{}.rules", "0".repeat(64));
    fill(&dir, &[&used, &other, "owner.lock", "notes.txt"]);
    assert_eq!(uninstall(&h).await, exit::OK);
    assert!(!dir.join(&used).exists());
    for kept in [other.as_str(), "owner.lock", "notes.txt"] {
        assert!(dir.join(kept).exists(), "{kept}");
    }
}

// B57: what cannot be removed is a failure, and the rest still goes. The next
// run finishes.
#[tokio::test]
async fn b57_what_is_left_is_a_failure() {
    let h = H::new().await;
    let used = installed(&h, json!("shoes-rules"));
    let dir = h.path("data/shoes-rules");
    fill(&dir, &[&used]);
    let no = json!({"code": "ndms_rejected", "message": "no"});
    h.fake.rule("DELETE", "/ndms/interfaces", 502, no.clone());
    assert_eq!(uninstall(&h).await, 1);
    assert!(!dir.exists());
    assert_eq!(h.data()["owned"]["tun"], "OpkgTun0");
    h.fake.rule("DELETE", "/ndms/interfaces", 204, Value::Null);
    assert_eq!(uninstall(&h).await, exit::OK);
    assert_eq!(h.data()["owned"]["tun"], Value::Null);

    // The list of interfaces cannot be read.
    h.fake.rule("GET", "/ndms/interfaces", 502, no.clone());
    assert_eq!(uninstall(&h).await, 1);

    // Routes of an interface that is not the module's any more.
    installed(&h, json!(null));
    h.fake.rule("GET", "/ndms/interfaces", 200, json!([]));
    h.fake.rule("POST", "/ndms/write", 502, no);
    assert_eq!(uninstall(&h).await, 1);
}

// B57: a data file that cannot be read does not keep the module installed: the
// interface has the label and the default directory its name.
#[tokio::test]
async fn b57_a_broken_data_file_still_cleans() {
    let h = H::new().await;
    installed(&h, json!("shoes-rules"));
    std::fs::write(h.path("data/shoes.json"), "{").expect("written");
    let dir = h.path("data/shoes-rules");
    fill(&dir, &["owner.lock"]);
    assert_eq!(uninstall(&h).await, exit::OK);
    assert!(!dir.exists());
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 1);
    assert_eq!(
        std::fs::read(h.path("data/shoes.json")).expect("a file"),
        b"{"
    );
}

/// The time servers of B68 in their order: the two addresses, then the names of
/// the router itself.
const NTP: [&str; 4] = [
    "89.109.251.21",
    "194.190.168.1",
    "1.ntp.keenetic.ru",
    "2.ntp.keenetic.ru",
];

/// The time servers of a router that takes the commands as a KN-1810 with 5.2.2
/// does: `no` without a server, or with one under another key, takes them all;
/// one that is there cannot be added and one that is not cannot be removed.
#[derive(Clone)]
struct Clock {
    fake: FakeCore,
    servers: Arc<Mutex<Vec<String>>>,
    instead: Arc<Mutex<Option<Instead>>>,
    /// What the router has under `ntp` beside the servers.
    settings: Arc<Mutex<Value>>,
}

/// What comes before one write, and the answer to it when it is not carried out.
type Instead = Box<dyn FnOnce(&Clock) -> Option<(u16, Value)> + Send>;

/// No answer: the router may have carried the write out.
fn silent() -> Option<(u16, Value)> {
    Some((
        504,
        json!({"code": "ndms_timeout", "message": "no answer"}),
    ))
}

/// The router refused the whole request over HTTP: the core names command 0.
fn refused_whole() -> Option<(u16, Value)> {
    let details = json!({"errors": [{"index": 0, "message": "HTTP 500"}]});
    let no = json!({"code": "ndms_rejected", "message": "no", "details": details});
    Some((502, no))
}

impl Clock {
    fn new(h: &H, servers: &[&str]) -> Clock {
        let clock = Clock {
            fake: h.fake.clone(),
            servers: Arc::default(),
            instead: Arc::default(),
            settings: Arc::new(Mutex::new(json!({}))),
        };
        clock.set(servers);
        let c = clock.clone();
        h.fake.on("POST", "/ndms/write", move |r| c.write(r));
        clock
    }

    fn set(&self, servers: &[&str]) {
        *self.servers.lock().expect("no panic") = servers.iter().map(|s| (*s).into()).collect();
        self.show();
    }

    fn next_write(&self, instead: impl FnOnce(&Clock) -> Option<(u16, Value)> + Send + 'static) {
        *self.instead.lock().expect("no panic") = Some(Box::new(instead));
    }

    fn there(&self) -> Vec<String> {
        self.servers.lock().expect("no panic").clone()
    }

    fn show(&self) {
        let there = self.there();
        let mut tree = self.settings.lock().expect("no panic").clone();
        if !there.is_empty() {
            tree["server"] = json!(there);
        }
        self.fake.rule("GET", "/ndms/rci/ntp", 200, tree);
    }

    fn write(&self, request: &Recorded) {
        let commands = request.body["cmds"].as_array().expect("commands");
        let ok = (200, json!({"replies": []}));
        if commands.iter().all(|c| c["ntp"].is_null()) {
            return self.fake.rule("POST", "/ndms/write", ok.0, ok.1);
        }
        let instead = self.instead.lock().expect("no panic").take();
        if let Some((status, body)) = instead.and_then(|instead| instead(self)) {
            return self.fake.rule("POST", "/ndms/write", status, body);
        }
        let mut errors = Vec::new();
        for (index, command) in commands.iter().enumerate() {
            let entries = match &command["ntp"]["server"] {
                Value::Array(list) => list.clone(),
                one => vec![one.clone()],
            };
            let mut servers = self.servers.lock().expect("no panic");
            for entry in entries {
                let at = |name: &str| servers.iter().position(|s| s == name);
                match (entry["server"].as_str(), entry["no"] == true) {
                    (None, true) => servers.clear(),
                    (None, false) => {}
                    (Some(name), no) => match (at(name), no) {
                        (Some(at), true) => drop(servers.remove(at)),
                        (None, false) => servers.push(name.to_owned()),
                        (Some(_), false) => {
                            errors.push(json!({"index": index, "message": "already exists"}));
                        }
                        (None, true) => {
                            errors.push(json!({"index": index, "message": "not found"}));
                        }
                    },
                }
            }
        }
        self.show();
        if errors.is_empty() {
            self.fake.rule("POST", "/ndms/write", ok.0, ok.1);
        } else {
            let no = json!({"code": "ndms_rejected", "message": "no", "details": {"errors": errors}});
            self.fake.rule("POST", "/ndms/write", 502, no);
        }
    }
}

/// The commands about time servers: those that add and those that remove.
fn ntp_commands(h: &H) -> (Vec<Value>, Vec<Value>) {
    let all = h.commands().into_iter().filter(|c| !c["ntp"].is_null());
    all.partition(|c| !c.to_string().contains("\"no\""))
}

fn ntp_entry(server: &str) -> Value {
    json!({"ntp": {"server": [{"server": server}]}})
}

fn ntp_removal(server: &str) -> Value {
    json!({"ntp": {"server": [{"server": server, "no": true}]}})
}

fn owned_ntp(h: &H) -> Value {
    h.data()["owned"]["ntp"].clone()
}

/// Which write of the data file it has: each is a new file under its name.
fn data_file(h: &H) -> (u64, i64, i64) {
    let file = std::fs::metadata(h.path("data/shoes.json")).expect("a file");
    (file.ino(), file.mtime(), file.mtime_nsec())
}

// B68: with no servers of the user's the names of the router come after the two
// addresses, before shoes is started, and each is recorded before it is asked
// for. Mutations: the record after the write, no names, the step after the
// convergence: red.
#[tokio::test]
async fn b68_enable_adds_the_time_servers() {
    let mut h = H::new().await;
    let clock = Clock::new(&h, &[]);
    let m = h.started().await;
    give_the_right(&h);
    let (tx, mut at_write) = mpsc::unbounded_channel();
    let (data, fake) = (h.path("data/shoes.json"), h.fake.clone());
    h.fake.on("POST", "/ndms/write", move |r| {
        if !r.body["cmds"][0]["ntp"].is_null() {
            let data = std::fs::read(&data).unwrap_or_default();
            let data: Value = serde_json::from_slice(&data).unwrap_or_default();
            let mut before = fake.requests().into_iter();
            let made = before.any(|r| r.method == "POST" && r.path == "/ndms/interfaces");
            let _ = tx.send((data["owned"]["ntp"].clone(), made));
        }
    });
    assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
    assert_eq!(clock.there(), NTP);
    assert_eq!(
        at_write.try_recv().expect("a write"),
        (json!(NTP), false),
        "recorded, and the interface is not made yet"
    );
    h.serving().await;
    assert_eq!(ntp_commands(&h), (NTP.map(ntp_entry).to_vec(), vec![]));

    // Enabled once more there is nothing to add.
    assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
    assert_eq!(ntp_commands(&h).0.len(), 4);
    assert_eq!(owned_ntp(&h), json!(NTP));
    assert_eq!(m.stop().await, exit::OK);
}

// B68: servers of the user's stay, and only the addresses that are missing come
// beside them. One the user has is not recorded: a disable leaves it. Mutations:
// the names always, or what is there not left out: red.
#[tokio::test]
async fn b68_the_users_time_servers_stay() {
    for (own, added) in [
        (vec!["ntp.example"], &NTP[..2]),
        (vec![NTP[0]], &NTP[1..2]),
        (vec![NTP[1], NTP[0]], &[]),
    ] {
        let h = H::new().await;
        let clock = Clock::new(&h, &own);
        let m = h.started().await;
        give_the_right(&h);
        assert_eq!(h.post("enable", json!({})).await.0, 204);
        assert_eq!(clock.there(), [&own[..], added].concat());
        assert_eq!(owned_ntp(&h), json!(added));
        assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
        assert_eq!(clock.there(), own);
        assert_eq!(owned_ntp(&h), json!([]));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B68: a removal names its server, in the one form that takes nothing else. What
// the user removed is not asked for. Mutations: `no` without the server or with
// it under another key, a removal of all that is recorded: red.
#[tokio::test]
async fn b68_a_disable_removes_only_what_is_recorded_and_there() {
    let h = H::new().await;
    let clock = Clock::new(&h, &[]);
    let m = h.started().await;
    give_the_right(&h);
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    clock.set(&["ntp.example", NTP[1], NTP[2], "pool.example"]);
    assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
    assert_eq!(clock.there(), ["ntp.example", "pool.example"]);
    assert_eq!(
        ntp_commands(&h).1,
        [ntp_removal(NTP[1]), ntp_removal(NTP[2])]
    );
    assert_eq!(owned_ntp(&h), json!([]));
    assert_eq!(m.stop().await, exit::OK);
}

// B68: neither an event nor a restart of the module adds what the user removed,
// or asks for the servers at all; the record stays. The next enable adds it.
// Mutation: the step in the convergence: red.
#[tokio::test]
async fn b68_only_an_enable_adds_time_servers() {
    let mut h = H::new().await;
    let clock = Clock::new(&h, &[]);
    let m = h.started().await;
    give_the_right(&h);
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    clock.set(&NTP[1..]);
    h.serving().await;
    h.events(1).await;
    assert_eq!(m.stop().await, exit::OK);
    let m = h.started().await;
    h.events(1).await;
    assert_eq!(h.count("GET /ndms/rci/ntp"), 1);
    assert_eq!(clock.there(), NTP[1..]);
    assert_eq!(owned_ntp(&h), json!(NTP));

    assert_eq!(h.post("enable", json!({})).await.0, 204);
    assert_eq!(ntp_commands(&h).0.len(), 5);
    let mut there = clock.there();
    there.sort();
    let mut all = NTP.to_vec();
    all.sort_unstable();
    assert_eq!(there, all);
    let recorded: Vec<String> = serde_json::from_value(owned_ntp(&h)).expect("a list");
    assert_eq!(recorded.len(), 4);
    assert_eq!(m.stop().await, exit::OK);
}

// B68: routing does not depend on the time servers. An adding that did not come to
// its end is said in the state, is recorded as what the router has of it, and is
// done again on the next reason to converge, once, when the router did not answer.
// One the user adds in between stays the user's. Mutations: no second try, a try at
// every event, the failure passed on, not said, the record as asked for: red.
#[tokio::test]
async fn b68_an_adding_that_failed_is_done_again() {
    let unread: fn(&H, &Clock) = |h, _| {
        let no = json!({"code": "unavailable", "message": "no"});
        h.fake.rule("GET", "/ndms/rci/ntp", 503, no);
    };
    let unanswered: fn(&H, &Clock) = |_, clock| clock.next_write(|_| silent());
    for fails in [unread, unanswered] {
        for (own, added) in [(vec![], &NTP[..]), (vec![NTP[0]], &NTP[1..2])] {
            let mut h = H::new().await;
            let clock = Clock::new(&h, &[]);
            let m = h.started().await;
            give_the_right(&h);
            fails(&h, &clock);
            assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
            let state = h.serving().await;
            assert_eq!(state["lastError"]["code"], "shoes.ndms", "{state}");
            let message = state["lastError"]["message"].as_str().expect("a text");
            assert!(message.contains("time servers"), "{message}");
            assert_eq!(owned_ntp(&h), json!([]));

            clock.set(&own);
            h.events(1).await;
            assert_eq!(clock.there(), [&own[..], added].concat());
            assert_eq!(owned_ntp(&h), json!(added));
            assert_eq!(h.get("state").await.1["lastError"], Value::Null);
            let asked = h.count("GET /ndms/rci/ntp");
            h.events(1).await;
            assert_eq!(h.count("GET /ndms/rci/ntp"), asked);
            assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
            assert_eq!(clock.there(), own);
            assert_eq!(m.stop().await, exit::OK);
        }
    }
}

impl Clock {
    /// Every write from now on is answered with this instead.
    fn refuse(&self, refusal: fn(&Clock) -> Option<(u16, Value)>) {
        self.next_write(move |clock| {
            clock.refuse(refusal);
            refusal(clock)
        });
    }
}

// B68: what the router refused it is not asked for again by an event, which would
// be another command, another save of its settings and two writes of the data file
// each time. The reason stays in the state. A start of the module and an enable
// try again. Mutations: a refusal repeated like no answer, only one by name taken
// for an answer, the reason dropped, the adding taken for finished: red.
#[tokio::test]
async fn b68_a_refused_adding_is_not_repeated_by_events() {
    // As with a limit on their number.
    let in_part: fn(&Clock) -> Option<(u16, Value)> = |clock| {
        clock.set(&NTP[..1]);
        let full = |index| json!({"index": index, "message": "too many"});
        let details = json!({"errors": [full(1), full(2), full(3)]});
        let no = json!({"code": "ndms_rejected", "message": "no", "details": details});
        Some((502, no))
    };
    let whole: fn(&Clock) -> Option<(u16, Value)> = |_| refused_whole();
    // The router answered, and the core does not know the form.
    let odd: fn(&Clock) -> Option<(u16, Value)> =
        |_| Some((500, json!({"code": "internal", "message": "no"})));
    for (refusal, left) in [(in_part, 1), (whole, 0), (odd, 0)] {
        let mut h = H::new().await;
        let clock = Clock::new(&h, &[]);
        let m = h.started().await;
        give_the_right(&h);
        clock.refuse(refusal);
        assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
        h.written(|s| s["ready"] == true).await;
        h.heard().await;
        assert_eq!(ntp_commands(&h).0.len(), 4);
        let (written, asked) = (data_file(&h), h.count("GET /ndms/rci/ntp"));
        h.events(5).await;
        assert_eq!(ntp_commands(&h).0.len(), 4);
        assert_eq!(h.count("GET /ndms/rci/ntp"), asked);
        assert_eq!(data_file(&h), written);
        assert_eq!(owned_ntp(&h), json!(NTP[..left]));
        assert_eq!(h.get("state").await.1["lastError"]["code"], "shoes.ndms");
        assert_eq!(m.stop().await, exit::OK);

        let m = h.started().await;
        assert_eq!(ntp_commands(&h).0.len(), 8 - left);
        h.events(1).await;
        assert_eq!(ntp_commands(&h).0.len(), 8 - left);
        clock.next_write(|_| None);
        assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
        assert_eq!(clock.there(), NTP);
        assert_eq!(h.serving().await["lastError"], Value::Null);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B68: while the router says nothing, each event asks it again, and the data file is
// left as it is. Mutation: the mark taken off before each try: red.
#[tokio::test]
async fn b68_a_router_that_is_silent_costs_no_writes() {
    let mut h = H::new().await;
    let clock = Clock::new(&h, &[]);
    let m = h.started().await;
    give_the_right(&h);
    let (status, no) = silent().expect("an answer");
    h.fake.rule("GET", "/ndms/rci/ntp", status, no);
    assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
    h.written(|s| s["ready"] == true).await;
    h.heard().await;
    let (written, asked) = (data_file(&h), h.count("GET /ndms/rci/ntp"));
    h.events(5).await;
    assert!(h.count("GET /ndms/rci/ntp") >= asked + 5);
    assert_eq!(data_file(&h), written);
    assert_eq!(h.data()["owned"]["ntpUnfinished"], true);
    clock.show();
    h.events(1).await;
    assert_eq!(clock.there(), NTP);
    assert_eq!(m.stop().await, exit::OK);
}

// B68: an adding is done when the router has all of it, whatever the answer was.
// What it took is the module's, and what somebody else added at that moment is not.
// Mutations: nothing recorded after a failure, the refusal by name not looked at,
// the answer alone decides: red.
#[tokio::test]
async fn b68_what_a_failed_adding_left_is_recorded() {
    let applied: Instead = Box::new(|clock| {
        clock.set(&NTP);
        silent()
    });
    let another: Instead = Box::new(|clock| {
        clock.servers.lock().expect("no panic").push(NTP[1].into());
        None
    });
    for (instead, own) in [(applied, vec![]), (another, vec![NTP[1]])] {
        let mut h = H::new().await;
        let clock = Clock::new(&h, &[]);
        let m = h.started().await;
        give_the_right(&h);
        clock.next_write(instead);
        assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
        let ours: Vec<&str> = NTP.into_iter().filter(|s| !own.contains(s)).collect();
        assert_eq!(owned_ntp(&h), json!(ours));
        assert_eq!(h.data()["owned"]["ntpUnfinished"], Value::Null);
        assert_eq!(h.serving().await["lastError"], Value::Null);
        let asked = h.count("GET /ndms/rci/ntp");
        h.events(1).await;
        assert_eq!(h.count("GET /ndms/rci/ntp"), asked);
        assert_eq!(owned_ntp(&h), json!(ours));
        assert_eq!(ntp_commands(&h).0.len(), 4);
        assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
        assert_eq!(clock.there(), own);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B68: with a router that is not read after the failure either, all that was
// asked for stays recorded, and a module that starts anew, as after a reboot,
// goes on. Mutations: the record emptied, the adding remembered by the process
// only: red.
#[tokio::test]
async fn b68_an_unfinished_adding_outlives_the_module() {
    let h = H::new().await;
    let clock = Clock::new(&h, &[]);
    let m = h.started().await;
    give_the_right(&h);
    clock.next_write(|clock| {
        let (status, no) = silent().expect("an answer");
        clock.fake.rule("GET", "/ndms/rci/ntp", status, no);
        silent()
    });
    assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
    assert_eq!(owned_ntp(&h), json!(NTP));
    assert_eq!(m.stop().await, exit::OK);

    clock.set(&[]);
    let m = h.started().await;
    assert_eq!(clock.there(), NTP);
    assert_eq!(owned_ntp(&h), json!(NTP));
    let done = json!({"tun": "OpkgTun0", "routes": h.data()["owned"]["routes"], "ntp": NTP});
    assert_eq!(h.data()["owned"], done);
    assert_eq!(m.stop().await, exit::OK);
}

// B68: a disable ends an adding that was not finished: nothing is added later,
// and nothing is left to do. Mutation: the disable leaves it on: red.
#[tokio::test]
async fn b68_a_disable_ends_an_unfinished_adding() {
    let h = H::new().await;
    let clock = Clock::new(&h, &[]);
    let m = h.started().await;
    give_the_right(&h);
    clock.next_write(|_| silent());
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
    let none = json!({"tun": null, "routes": [], "ntp": []});
    assert_eq!(h.data()["owned"], none);
    // The right comes back without an enable of this module.
    h.hold();
    h.events(1).await;
    assert_eq!(clock.there(), Vec::<String>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B68: a router with a setting of its own and no server has none, as a KN-1810
// with 5.2.2 shows it: the servers are added, and removed with the setting there.
// Mutation: only `{}` is none: red.
#[tokio::test]
async fn b68_other_settings_are_no_time_servers() {
    let period = json!({"sync-period": {"period": 1440}});
    let mut h = H::new().await;
    let clock = Clock::new(&h, &[]);
    *clock.settings.lock().expect("no panic") = period;
    clock.show();
    let m = h.started().await;
    give_the_right(&h);
    assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
    assert_eq!(h.serving().await["lastError"], Value::Null);
    assert_eq!(clock.there(), NTP);
    assert_eq!(owned_ntp(&h), json!(NTP));

    // The user removes them all: the setting is alone again.
    clock.set(&[]);
    assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
    assert_eq!(ntp_commands(&h).1, Vec::<Value>::new());
    assert_eq!(owned_ntp(&h), json!([]));

    assert_eq!(h.post("enable", json!({})).await.0, 204);
    assert_eq!(clock.there(), NTP);
    assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
    assert_eq!(clock.there(), Vec::<String>::new());
    assert_eq!(owned_ntp(&h), json!([]));
    assert_eq!(m.stop().await, exit::OK);
}

// B68: an object without `server` and an empty list are "no servers". Of another
// form nothing is added or removed, the record stays, and what is said names the
// form, not what was in it. `status` is how RCI says an error. It is an answer: no
// event asks again. Mutations: anything without `server` taken for none, `status`
// too, the whole answer in the message, an event asks: red.
#[tokio::test]
async fn b68_an_unknown_form_changes_nothing() {
    for (odd, form) in [
        (json!(null), "null"),
        (json!([]), "a list"),
        (json!("pool.example"), "a string"),
        (json!({"server": null}), "server: null"),
        (
            json!({"server": ["a.example", {"server": "pool.example"}]}),
            "server: a list with an object with server",
        ),
        (
            json!({"status": [{"status": "error", "message": "no.example"}]}),
            "an object with status",
        ),
    ] {
        let mut h = H::new().await;
        let clock = Clock::new(&h, &[]);
        let m = h.started().await;
        give_the_right(&h);
        h.fake.rule("GET", "/ndms/rci/ntp", 200, odd.clone());
        assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
        let state = h.serving().await;
        let message = state["lastError"]["message"].as_str().expect("a text");
        assert!(message.ends_with(form), "{message}");
        assert!(!message.contains(".example"), "{message}");
        assert_eq!(ntp_commands(&h), (vec![], vec![]));

        h.fake.rule("GET", "/ndms/rci/ntp", 200, json!({"server": []}));
        h.events(1).await;
        assert_eq!(h.count("GET /ndms/rci/ntp"), 1);
        assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
        assert_eq!(clock.there(), NTP);
        h.fake.rule("GET", "/ndms/rci/ntp", 200, odd);
        assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
        assert_eq!(owned_ntp(&h), json!(NTP));
        assert_eq!(ntp_commands(&h).1, Vec::<Value>::new());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B68: a disable is done without the time servers; what stays is recorded, and
// the next reason to converge removes it. Mutations: the record emptied whatever
// the answer, no removal without the right: red.
#[tokio::test]
async fn b68_what_a_disable_left_is_removed_later() {
    let h = H::new().await;
    let clock = Clock::new(&h, &[]);
    let m = h.started().await;
    give_the_right(&h);
    let f = h.fake.clone();
    h.fake.on("DELETE", "/exclusive", move |_| {
        f.rule("GET", "/exclusive", 200, json!({"group": "routing"}));
    });
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    let no = json!({"code": "ndms_timeout", "message": "no answer"});
    h.fake.rule("GET", "/ndms/rci/ntp", 504, no);
    assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
    assert_eq!(h.get("state").await.1["lastError"], Value::Null);
    assert_eq!(owned_ntp(&h), json!(NTP));

    clock.show();
    h.events(1).await;
    assert_eq!(clock.there(), Vec::<String>::new());
    assert_eq!(owned_ntp(&h), json!([]));
    let asked = h.count("GET /ndms/rci/ntp");
    h.events(1).await;
    assert_eq!(h.count("GET /ndms/rci/ntp"), asked);
    assert_eq!(m.stop().await, exit::OK);
}

// B68: after a refused removal the record is what is still there: one that the
// user adds then stays the user's, and what was not removed goes later. Mutations:
// the record kept as it was, the record emptied: red.
#[tokio::test]
async fn b68_a_refused_removal_leaves_what_is_there_recorded() {
    // One goes unseen: the read before the write still has it.
    let in_part: Instead = Box::new(|clock| {
        clock.servers.lock().expect("no panic").remove(2);
        None
    });
    for (instead, left) in [
        (in_part, &NTP[..0]),
        (Box::new(|_: &Clock| refused_whole()), &NTP[..]),
    ] {
        let h = H::new().await;
        let clock = Clock::new(&h, &[]);
        let m = h.started().await;
        give_the_right(&h);
        assert_eq!(h.post("enable", json!({})).await.0, 204);
        clock.next_write(instead);
        assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
        assert_eq!(clock.there(), left);
        assert_eq!(owned_ntp(&h), json!(left));

        if left.is_empty() {
            clock.set(&NTP[..1]);
        }
        h.fake
            .rule("GET", "/exclusive", 200, json!({"group": "routing"}));
        h.events(1).await;
        let users = if left.is_empty() { &NTP[..1] } else { &[] };
        assert_eq!(clock.there(), users);
        assert_eq!(owned_ntp(&h), json!([]));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B68: while the right is still held, the servers are too: a disable that stops
// at either step before leaves them and the record, and the next one removes
// them. Mutation: the removal at the start of the disable: red.
#[tokio::test]
async fn b68_a_disable_that_failed_keeps_the_time_servers() {
    for path in ["/ndms/interfaces", "/exclusive"] {
        let h = H::new().await;
        let clock = Clock::new(&h, &[]);
        let m = h.started().await;
        give_the_right(&h);
        assert_eq!(h.post("enable", json!({})).await.0, 204);
        let no = json!({"code": "ndms_rejected", "message": "no"});
        h.fake.rule("DELETE", path, 502, no);
        assert_eq!(h.post("disable", json!({})).await.0, 502, "{path}");
        assert_eq!(clock.there(), NTP);
        assert_eq!(owned_ntp(&h), json!(NTP));

        h.fake.rule("DELETE", path, 204, Value::Null);
        assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
        assert_eq!(clock.there(), Vec::<String>::new());
        assert_eq!(owned_ntp(&h), json!([]));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B68, B57: an uninstall removes what is recorded, whatever is with the
// interface; what stays is a failure, and the next run goes on. Mutation: the
// record cleared with that of the interface: red.
#[tokio::test]
async fn b68_uninstall_removes_the_time_servers() {
    let h = H::new().await;
    let clock = Clock::new(&h, &["ntp.example", NTP[0], NTP[1]]);
    installed(&h, Value::Null);
    let mut data = h.data();
    data["owned"]["ntp"] = json!(NTP[..2]);
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
    let no = json!({"code": "ndms_timeout", "message": "no answer"});
    h.fake.rule("GET", "/ndms/rci/ntp", 504, no.clone());
    assert_eq!(uninstall(&h).await, 1);
    let left = json!({"tun": null, "routes": [], "ntp": NTP[..2]});
    assert_eq!(h.data()["owned"], left);

    clock.show();
    h.fake.rule("GET", "/ndms/interfaces", 502, no);
    assert_eq!(uninstall(&h).await, 1);
    assert_eq!(clock.there(), ["ntp.example"]);
    assert_eq!(owned_ntp(&h), json!([]));
    assert_eq!(
        ntp_commands(&h),
        (vec![], vec![ntp_removal(NTP[0]), ntp_removal(NTP[1])])
    );
}

/// A module whose shoes cannot get its list, as with a clock that makes every
/// certificate one of the future. The stored model names the list.
async fn failing_on_a_list() -> H {
    let h = H::holder().await;
    h.store(&one_list());
    let line = "shoes: rule bootstrap ads: TLS handshake failed; no direct fallback\n";
    std::fs::write(h.path("fail"), line).expect("written");
    h
}

// B69: shoes that failed while the clock was not set is tried once more when it
// is: on the event, or on another reason to converge that comes before it.
// Mutations: the event ignored, or B46 kept in the convergence: red.
#[tokio::test]
async fn b69_a_set_clock_starts_shoes_that_failed_without_it() {
    let changed = CoreEvent::TunnelChanged {
        id: "t-aaaaaa".parse().expect("an id"),
    };
    for event in [CoreEvent::ClockSet {}, changed] {
        let mut h = failing_on_a_list().await;
        h.clock_unset();
        let m = h.started().await;
        h.state_where(|s| s["running"] == false).await;
        assert_eq!(h.starts().len(), 2);
        std::fs::remove_file(h.path("fail")).expect("removed");
        h.clock_at(right_time);
        h.fake.emit(event);
        h.started_in_all(3).await;
        assert_eq!(h.serving().await["lastError"], Value::Null);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B69: the new try is one, with the one restart of B12, however often the router
// sets its clock. Mutation: what the clock was at the try not looked at: red.
#[tokio::test]
async fn b69_a_set_clock_gives_one_try() {
    let mut h = failing_on_a_list().await;
    h.clock_unset();
    let m = h.started().await;
    h.state_where(|s| s["running"] == false).await;
    h.clock_at(right_time);
    h.fake.emit(CoreEvent::ClockSet {});
    h.started_in_all(4).await;
    let state = h.state_where(|s| s["running"] == false).await;
    assert_eq!(state["lastError"]["code"], "shoes.rule_list");
    for _ in 0..2 {
        h.clock_set().await;
    }
    assert_eq!(h.starts().len(), 4);
    assert_eq!(m.stop().await, exit::OK);
}

// B69: an update that leaves the clock as it was, right or not, gives no try.
// Mutation: every update gives one: red.
#[tokio::test]
async fn b69_a_failure_is_left_alone_with_the_same_clock() {
    for set in [true, false] {
        let mut h = failing_on_a_list().await;
        if !set {
            h.clock_unset();
        }
        let m = h.started().await;
        h.state_where(|s| s["running"] == false).await;
        h.clock_set().await;
        assert_eq!(h.starts().len(), 2, "{set}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B69: set is a clock that no longer goes with the time that passed, by more than
// an hour and in either direction; neither the hours that pass nor the seconds of
// an ordinary update are that, whatever the date. Mutations: the passed time not
// taken off, the bound left out, one direction only: red.
#[tokio::test]
async fn b69_a_set_clock_is_one_that_jumped() {
    let hours = |n: u64| Duration::from_secs(n * 3600);
    let (wall, start) = right_time();
    for (then, now, starts) in [
        ((wall, start), (wall + hours(3), start + hours(3)), 2),
        ((wall, start), (wall + hours(1), start), 2),
        ((wall, start), (wall + hours(2), start), 3),
        ((wall, start), (wall - hours(2), start), 3),
        ((UNIX_EPOCH, start), (UNIX_EPOCH + hours(3), start + hours(3)), 2),
    ] {
        let mut h = failing_on_a_list().await;
        h.clock_at(move || then);
        let m = h.started().await;
        h.state_where(|s| s["running"] == false).await;
        std::fs::remove_file(h.path("fail")).expect("removed");
        h.clock_at(move || now);
        h.clock_set().await;
        assert_eq!(h.get("state").await.1["running"], starts == 3, "{starts}");
        h.started_in_all(starts).await;
        assert_eq!(h.starts().len(), starts);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B69: a clock that is set while shoes is on its way to the second failure, with
// the event before it, still gives the try; one that was set for the restart of
// B12 already gives none. Mutations: no look at the clock after the exit, or none
// at the restart: red.
#[tokio::test]
async fn b69_a_clock_set_during_a_start_is_not_missed() {
    for (set_after, all) in [(2, 4), (1, 2)] {
        let mut h = failing_on_a_list().await;
        let starts = h.path("starts");
        // The module looks at the clock before a start.
        h.clock_at(move || {
            let starts = std::fs::read_to_string(&starts).unwrap_or_default();
            let set = starts.lines().count() >= set_after;
            let time = Duration::from_secs(if set { 1_800_000_000 } else { 50 });
            (UNIX_EPOCH + time, Instant::now())
        });
        let m = h.started().await;
        h.started_in_all(all).await;
        h.state_where(|s| s["running"] == false).await;
        h.clock_set().await;
        assert_eq!(h.starts().len(), all);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B69: a try that does not come to a start is a try too. Mutation: only an exit
// notes what the clock was: red.
#[tokio::test]
async fn b69_a_try_without_a_start_is_the_one_try() {
    let mut h = failing_on_a_list().await;
    h.clock_unset();
    let m = h.started().await;
    h.state_where(|s| s["running"] == false).await;
    std::fs::remove_file(h.path("fail")).expect("removed");
    let config = h.path("run/shoes.yaml");
    std::fs::remove_file(&config).expect("removed");
    std::fs::create_dir(&config).expect("created");
    h.clock_at(right_time);
    h.clock_set().await;
    h.state_where(|s| s["lastError"]["code"] == "shoes.config")
        .await;

    std::fs::remove_dir(&config).expect("removed");
    h.clock_set().await;
    assert_eq!(h.get("state").await.1["running"], false);
    assert_eq!(h.starts().len(), 2);
    assert_eq!(m.stop().await, exit::OK);
}

// B69: with a shoes that serves, a set clock is no reason to do anything: neither
// to converge nor to send a refused model again. The convergence of a lost
// interface shows that the event is dealt with, and is the only one. Mutations:
// every such event a convergence, or a shoes that runs not looked at: red.
#[tokio::test]
async fn b69_a_set_clock_is_nothing_to_a_shoes_that_runs() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    h.clock_unset();
    let m = h.started().await;
    h.served().await;
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    h.reloaded(&other_rule()).await;
    h.clock_at(right_time);

    let before = h.count("GET /tunnels");
    let (tx, mut made) = mpsc::unbounded_channel();
    let f = h.fake.clone();
    // A convergence makes the interface first and reads the tunnels then.
    h.fake.on("POST", "/ndms/interfaces", move |_| {
        let all = f.requests();
        let _ = tx.send(all.iter().filter(|r| r.path == "/tunnels").count());
    });
    h.fake.emit(CoreEvent::ClockSet {});
    h.fake.emit(CoreEvent::IfaceChanged {
        id: "OpkgTun0".into(),
        hook: HookName::IfDestroyed,
    });
    let count = within("the interface", made.recv()).await;
    assert_eq!(count, Some(before));
    assert_eq!(m.stop().await, exit::OK);
}
