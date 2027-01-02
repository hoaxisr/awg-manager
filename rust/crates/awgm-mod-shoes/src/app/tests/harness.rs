//! Модуль под поддельным ядром: стенд `H` и действия над ним.

use super::*;

/// Serves until SIGTERM, says so on a start and a SIGHUP, and notes both; the
/// SIGTERM is noted among the calls of `iptables`. A file `fail` makes a start
/// print it and exit, but not the tenth: a module that starts shoes on and on ends
/// up with one that serves, which no such test wants. On SIGUSR1 it says what the
/// file `say` has. `refuse` makes `check` fail
/// and `pause` stops the next one until `paused`, its new name, is removed.
pub(super) const SHOES: &str = include_str!("../../app_tests_shoes.sh");

pub(super) struct H {
    pub(super) rig: Rig,
    /// `/tmp` of the router, for the lock of FIRC ([`Firc::locked`]).
    tmp: TmpDir,
    pub(super) published: mpsc::UnboundedReceiver<String>,
    pub(super) controller: std::sync::mpsc::Receiver<(String, String)>,
    /// The open change streams of the rule lists.
    pub(super) streams: Streams,
    /// The open streams of the health.
    pub(super) health: Streams,
    revision: std::cell::Cell<u64>,
    words: std::cell::Cell<u64>,
    /// What the module takes for the time.
    clock: Arc<Mutex<Now>>,
}

impl Deref for H {
    type Target = Rig;

    fn deref(&self) -> &Rig {
        &self.rig
    }
}

type Now = Box<dyn Fn() -> (SystemTime, Instant) + Send>;

impl H {
    /// The right is nobody's; no tunnel is known but `t-aaaaaa`.
    pub(super) async fn new() -> H {
        let rig = Rig::new("app", NAME).await;
        let (d, fake) = (&rig.d, &rig.fake);
        std::fs::create_dir(d.join("run")).expect("a directory");
        d.script("mod/bin/shoes", SHOES);
        iptables(d);
        let (tx, published) = mpsc::unbounded_channel();
        fake.on("POST", "/events", move |r| {
            let _ = r.body["resource"].as_str().filter(|r| *r != manager::CARD).map(|r| tx.send(r.to_owned()));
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
        fake.rule("GET", "/ndms/rci/show/rc/interface/OpkgTun", 200, json!({}));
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
        let open = Open::default();
        let controller = controller(d.join("run"), open.clone());
        H {
            rig,
            tmp: TmpDir::on_tmpfs("app"),
            published,
            controller,
            streams: open.lists,
            health: open.health,
            revision: std::cell::Cell::new(0),
            words: std::cell::Cell::new(0),
            clock: Arc::new(Mutex::new(Box::new(right_time))),
        }
    }

    pub(super) fn lock(&self) -> PathBuf {
        self.tmp.join("fircd.lock")
    }

    /// The router was just started and no time server has answered yet.
    pub(super) fn clock_unset(&self) {
        self.clock_at(|| (UNIX_EPOCH + Duration::from_secs(50), Instant::now()));
    }

    pub(super) fn clock_at(&self, now: impl Fn() -> (SystemTime, Instant) + Send + 'static) {
        *self.clock.lock().expect("no panic") = Box::new(now);
    }

    /// Waits until shoes was started `count` times.
    pub(super) async fn started_in_all(&mut self, count: usize) {
        while self.starts().len() < count {
            self.changed().await;
        }
    }

    /// Waits until a shoes has begun that does not answer for as long as `slow` is there.
    pub(super) async fn slowed(&self) {
        within("a slow shoes", async {
            while !self.path("slowed").exists() {
                tokio::task::yield_now().await;
            }
        })
        .await;
    }

    /// Sends the event of a set clock and one of a tunnel, and waits until both
    /// are dealt with.
    pub(super) async fn clock_set(&self) {
        self.fake.emit(CoreEvent::ClockSet {});
        self.events(1).await;
    }

    pub(super) async fn holder() -> H {
        let h = H::new().await;
        h.hold();
        h
    }

    /// Держатель права с одним списком `ads`, диапазоны которого уже у модуля.
    pub(super) async fn with_list() -> (H, Running) {
        let mut h = H::holder().await;
        h.store(&one_list());
        h.lists(&[("ads", &ranges(&["192.0.2.0/24"]), 0)]);
        let m = h.started().await;
        h.listed().await;
        (h, m)
    }

    /// Держатель права, чей shoes работает с [`one_rule`].
    pub(super) async fn with_rule() -> (H, Running) {
        let mut h = H::holder().await;
        let m = h.started().await;
        h.serving().await;
        assert_eq!(h.put_model(&one_rule()).await.0, 204);
        (h, m)
    }

    pub(super) fn hold(&self) {
        self.fake.rule(
            "GET",
            "/exclusive",
            200,
            json!({"group": "routing", "holder": "shoes"}),
        );
    }

    /// The card follows the state: the tests of the state count without it
    /// (`tests/card.rs` takes every event from the rig).
    pub(super) fn hits(&self, method: &str, path: &str) -> mpsc::UnboundedReceiver<Recorded> {
        self.rig.hits_where(method, path, |r| r.body["resource"] != manager::CARD)
    }

    pub(super) fn path(&self, name: &str) -> PathBuf {
        self.d.join(name)
    }

    pub(super) fn store(&self, model: &Value) {
        let data = json!({"schema": SCHEMA, "model": model, "owned": {"tun": null, "routes": []}});
        std::fs::write(self.path("data/shoes.json"), data.to_string()).expect("written");
    }

    /// [`H::store`] with proxies and the choices of the selectors.
    pub(super) fn store_proxies(&self, model: &Value, proxies: &[Value], choices: Value) {
        let data = json!({"schema": SCHEMA, "model": model, "owned": {"tun": null, "routes": []},
                          "proxies": proxies, "choices": choices});
        std::fs::write(self.path("data/shoes.json"), data.to_string()).expect("written");
    }

    /// What the core does before a start of the module: the run directory is
    /// empty, and nothing of the shoes before is left.
    pub(super) fn empty_run_dir(&mut self) {
        std::fs::remove_dir_all(self.path("run")).expect("removed");
        std::fs::create_dir(self.path("run")).expect("made");
        std::fs::remove_file(self.path("given")).expect("removed");
        self.controller = controller(self.path("run"), Open { lists: Arc::clone(&self.streams), health: Arc::clone(&self.health) });
    }

    pub(super) fn data(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.path("data/shoes.json")).expect("a file"))
            .expect("json")
    }

    /// Выборы, которые shoes получил при запуске.
    pub(super) fn given(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.path("given")).expect("a file")).expect("json")
    }

    pub(super) fn yaml(&self) -> String {
        std::fs::read_to_string(self.path("run/shoes.yaml")).expect("a configuration")
    }

    /// What shoes reports of its lists from now on: `(name, ipv4, omitted)`.
    /// The open streams are told.
    pub(super) fn lists(&self, lists: &[(&str, &[String], u64)]) {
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
        self.tell_revision();
    }

    /// The open streams are told of the lists as they are now.
    pub(super) fn tell_revision(&self) {
        for stream in self.streams.lock().expect("no panic").iter() {
            notice(stream, &revised(self.revision.get()));
        }
    }

    /// The route commands since the `from`-th command: `+` adds, `-` removes.
    pub(super) fn route_changes(&self, from: usize) -> Vec<String> {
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
    pub(super) async fn written(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        self.state_where(|s| wanted(s) && s["pendingRoutes"] == 0)
            .await
    }

    pub(super) fn starts(&self) -> Vec<String> {
        let starts = std::fs::read_to_string(self.path("starts")).unwrap_or_default();
        starts.lines().map(str::to_owned).collect()
    }

    pub(super) fn hups(&self) -> usize {
        std::fs::read_to_string(self.path("hups")).map_or(0, |s| s.lines().count())
    }

    pub(super) fn firc(&self) -> Firc {
        Firc {
            program: self.path("fircd"),
            config: self.path("firc.conf"),
            lock: self.lock(),
        }
    }

    /// The module after its `POST /ready`.
    pub(super) async fn started(&self) -> Running {
        self.rig.started(self.module()).await
    }

    /// The module of this rig, not started yet.
    pub(super) fn module(&self) -> impl FnOnce(Vars, Stop) -> Pin<Box<dyn Future<Output = u8> + Send>> + use<> {
        let (firc, net, clock) = (self.firc(), self.path("net"), Arc::clone(&self.clock));
        let (netfilter, now) = (netfilter(&self.d), move || clock.lock().expect("no panic")());
        move |get, stop| Box::pin(run(get, firc, netfilter, net, now, stop))
    }

    /// Every command of every `POST /ndms/write` so far.
    pub(super) fn commands(&self) -> Vec<Value> {
        self.fake
            .requests()
            .iter()
            .filter(|r| r.path == "/ndms/write")
            .flat_map(|r| r.body["cmds"].as_array().expect("commands").clone())
            .collect()
    }

    /// Sends a request whose answer is not waited for.
    pub(super) fn ask(&self, method: &str, path: &str, body: &Value) -> UnixStream {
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
    pub(super) async fn hang_up(&self, client: UnixStream) {
        drop(client);
        for _ in 0..3 {
            assert_eq!(self.get("state").await.0, 200);
        }
    }

    pub(super) async fn get(&self, path: &str) -> (u16, Value) {
        self.call("GET", &format!("/api/m/shoes/{path}"), "").await
    }

    pub(super) async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.call("POST", &format!("/api/m/shoes/{path}"), &body.to_string())
            .await
    }

    pub(super) async fn put_model(&self, model: &Value) -> (u16, Value) {
        self.call("PUT", "/api/m/shoes/model", &model.to_string())
            .await
    }

    /// The state once `wanted` holds. A start of shoes ends with its readiness or
    /// its exit, and the publication of either is waited for. Otherwise the
    /// module has only what it was told before: when it is through with that and
    /// the state is still another one, the test fails. A test that expects
    /// something from outside waits for that first ([`H::settled`],
    /// [`H::listed`]).
    pub(super) async fn state_where(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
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
    pub(super) async fn changed(&mut self) {
        within("a publication of the state", async {
            while self.published.recv().await.expect("a publication") != "shoes.state" {}
        })
        .await;
    }

    /// What shoes says of its health from now on; the open streams are told.
    pub(super) fn healthy(&self, health: &Value) {
        std::fs::write(self.path("health.new"), health.to_string()).expect("written");
        std::fs::rename(self.path("health.new"), self.path("health")).expect("moved");
        self.tell_health(health);
    }

    fn tell_health(&self, health: &Value) {
        for stream in self.health.lock().expect("no panic").iter() {
            notice(stream, health);
        }
    }

    /// Waits until the module has dealt with all it was told, by one more notice
    /// of a shoes that serves. Unlike an event it gives no reason to converge.
    pub(super) async fn heard(&mut self) {
        let word = format!("word-{}", self.words.replace(self.words.get() + 1));
        let now = std::fs::read(self.path("health")).unwrap_or_else(|_| b"{}".into());
        let mut now: Value = serde_json::from_slice(&now).expect("json");
        now["ruleCache"] = json!([{"name": word, "error": "x"}]);
        self.tell_health(&now);
        while self.get("state").await.1["ruleCacheError"]["list"] != word {
            self.changed().await;
        }
    }

    pub(super) async fn serving(&mut self) -> Value {
        self.state_where(|s| s["ready"] == true).await
    }

    /// Sends `count` tunnel events and waits until the module has dealt with
    /// them: one more shows that the one before it is done.
    pub(super) async fn events(&self, count: usize) {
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
    pub(super) async fn settled(&self, reads: usize) {
        for _ in 0..reads {
            self.asked("GET /configs").await;
        }
        self.events(1).await;
    }

    /// Waits until the module has asked the controller for this.
    pub(super) async fn asked(&self, wanted: &str) {
        within(wanted, async {
            while !self.controller.try_iter().any(|(r, _)| r == wanted) {
                tokio::task::yield_now().await;
            }
        })
        .await;
    }

    /// Waits until the ranges of the lists as they are now are with the module: it
    /// reads them again when that is done, for a new revision of the same.
    pub(super) async fn listed(&mut self) {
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
    /// of what was there before does not count; how many there were.
    pub(super) async fn listed_now(&self) -> usize {
        let now = self.revision.get();
        let mut before = 0;
        within("a read of the lists", async {
            while !(self.controller.try_iter().filter(|(r, _)| r == "GET /shoes/rule-sets")).any(|(_, said)| {
                let old = said.parse() != Ok(now);
                before += usize::from(old);
                !old
            }) {
                tokio::task::yield_now().await;
            }
        })
        .await;
        before
    }
}

/// `POST /exclusive` makes shoes the holder.
pub(super) fn give_the_right(h: &H) {
    let f = h.fake.clone();
    h.fake.on("POST", "/exclusive", move |_| {
        let holder = json!({"group": "routing", "holder": "shoes"});
        f.rule("GET", "/exclusive", 200, holder);
    });
}

/// Runs `bin uninstall` with the environment of the module.
pub(super) async fn uninstall(h: &H) -> u8 {
    crate::uninstall(|k| h.env.get(k).cloned(), netfilter(&h.d)).await
}

/// A model with one list, the file of that list, and what the module made.
pub(super) fn installed(h: &H, cache: Value) -> String {
    let list = json!({"tag": "ads", "url": "https://lists.example/a.srs", "format": "srs",
                      "updateInterval": null, "via": null});
    let set = serde_json::from_value(list.clone()).expect("a list");
    let data = json!({"schema": SCHEMA,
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

/// A stand-in `fircd`: notes its arguments, then does `body`.
pub(super) fn fircd(h: &H, body: &str) {
    let script =
        h.d.script("fircd.sh", &format!("echo \"$*\" >> \"$0.runs\"\n{body}"));
    std::fs::rename(script, h.path("fircd")).expect("moved");
}

pub(super) fn fircd_runs(h: &H) -> Vec<String> {
    let runs = std::fs::read_to_string(h.path("fircd.runs")).unwrap_or_default();
    runs.lines().map(str::to_owned).collect()
}

/// Selectors of two tunnels, `t-bbbbbb` chosen.
pub(super) fn chosen(h: &H) {
    let data = json!({"schema": SCHEMA, "owned": {"tun": null, "routes": []},
        "choices": {"auto": {"tunnel": "t-bbbbbb"}},
        "model": model(json!({
            "groups": [{"tag": "auto", "kind": "selector", "members": members(&["t-aaaaaa", "t-bbbbbb"])}]
        }))});
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
}
