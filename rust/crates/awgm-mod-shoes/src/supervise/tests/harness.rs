//! A supervisor over a stand-in shoes, and its status answers.

use super::*;

pub(super) struct Fixture {
    dir: TmpDir,
    pub(super) supervisor: Supervisor<TestHost>,
    pub(super) events: Receiver<Event>,
}

impl Fixture {
    /// `check` and `run` are what the stand-in does when it is asked to
    /// check a file and to run.
    pub(super) fn new(check: &str, run: &str) -> Self {
        let dir = TmpDir::new("supervise");
        let script = dir.script(
            "shoes",
            &format!("if [ \"$1\" = check ]; then\n{check}\nexit 0\nfi\n{run}"),
        );
        let engine = EngineInfo::Ready {
            version: MINIMUM_VERSION,
            build: "0.3.8-awgm.7".to_owned(),
        };
        let spec = LaunchSpec::authorize(script, ConfigFile::in_dir(&dir), &engine)
            .expect("a ready engine is authorized");
        let (host, events) = TestHost::new();
        Self {
            dir,
            supervisor: Supervisor::new(spec, host),
            events,
        }
    }

    pub(super) fn config(&self) -> EngineConfig {
        full(&self.dir)
    }

    pub(super) fn live_file(&self) -> Option<String> {
        fs::read_to_string(self.supervisor.spec.config().path()).ok()
    }

    pub(super) fn expect_line(&self, text: &str) {
        assert_eq!(
            self.events.recv().expect("a line"),
            Event::Line(format!("I shoes: {text}"))
        );
    }

    /// Waits until the stand-in of `SERVING` has answered a SIGHUP: two
    /// signals that come before the shell runs its trap are one.
    pub(super) fn hung_up(&self) {
        self.events
            .iter()
            .find(|event| matches!(event, Event::Line(l) if l.contains("Reload rejected")))
            .expect("the answer to a signal");
    }

    /// The run of the next start or reload that shoes finished.
    pub(super) fn settled(&self) -> u64 {
        self.events
            .iter()
            .find_map(|event| match event {
                Event::Settled(run) => Some(run),
                Event::Line(_) => None,
                Event::Exited(run) => panic!("run {run} exited"),
            })
            .expect("a start or a reload ends")
    }

    /// Delivers the next one while a controller answers with `status`.
    pub(super) fn on_settled(&mut self, status: &str) -> Option<Reload> {
        let run = self.settled();
        let server = serve_status(&self.config(), [status.to_owned()]);
        let outcome = self.supervisor.on_settled(run).expect("an answer");
        server.join().expect("served");
        outcome
    }

    pub(super) fn kill(&self) {
        let pid = self.supervisor.id().expect("shoes runs");
        // SAFETY: the pid is our own child, not reaped yet.
        assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) });
    }

    /// The run of the next exit, past any output before it.
    pub(super) fn next_exit(&self) -> u64 {
        self.events
            .iter()
            .find_map(|event| match event {
                Event::Exited(run) => Some(run),
                Event::Line(_) | Event::Settled(_) => None,
            })
            .expect("an exit")
    }

    pub(super) fn exited(&mut self) -> Exited {
        let run = self.next_exit();
        self.supervisor.on_exited(run).expect("the exit is handled")
    }
}

/// Answers one `GET /configs` on the controller socket of `config` for each
/// `shoesReload` of `statuses`.
pub(super) fn serve_status<const N: usize>(
    config: &EngineConfig,
    statuses: [String; N],
) -> std::thread::JoinHandle<()> {
    let _ = fs::remove_file(&config.controller.socket);
    let listener = UnixListener::bind(&config.controller.socket).expect("a free socket");
    std::thread::spawn(move || {
        for status in statuses {
            let (mut stream, _) = listener.accept().expect("a request");
            let mut reader = BufReader::new(stream.try_clone().expect("a second handle"));
            let mut request = String::new();
            reader.read_line(&mut request).expect("a request line");
            assert_eq!(request, "GET /configs HTTP/1.1\r\n");
            let mut line = String::new();
            while line != "\r\n" {
                line.clear();
                reader.read_line(&mut line).expect("a header line");
            }
            let body = format!(r#"{{"mode":"rule","shoesReload":{status}}}"#);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .expect("the answer is sent");
        }
    })
}

/// A stand-in that says it serves, and on SIGHUP that it refused the file:
/// the status decides, not the wording.
pub(super) const SERVING: &str = "trap 'echo \"Reload rejected; current servers retained: x\"' HUP\n\
                       trap '[ -z \"$S\" ] || kill $S; exit 0' TERM\n\
                       echo 'Servers ready'; printf 1 >\"/dev/fd/$3\"\n\
                       while :; do sleep 30 >/dev/null 2>&1 & S=$!; wait $S; kill $S 2>/dev/null; done";

/// `shoesReload`: the accepted file, the attempts and the latest of them.
pub(super) fn status(accepted: &str, attempts: u64, last: &str) -> String {
    format!(
        r#"{{"generation":1,"configSha256":["{accepted}"],"attempts":{attempts},"last":{last}}}"#
    )
}

pub(super) fn refused(read: &str) -> String {
    format!(
        r#"{{"applied":false,"configSha256":{read},"error":{{"stage":"prepare","kind":"invalid_input"}}}}"#
    )
}

/// Applies `config` as a reload of a shoes that had finished `attempts`.
pub(super) fn reload(fixture: &mut Fixture, config: &EngineConfig, before: String) {
    let server = serve_status(config, [before]);
    assert_eq!(
        fixture.supervisor.apply(config.clone()).expect("applies"),
        Applied::Reloaded
    );
    server.join().expect("served");
}

/// A serving shoes with its first configuration, and the hash of its file.
pub(super) fn serving() -> (Fixture, EngineConfig, String) {
    let mut fixture = Fixture::new("", SERVING);
    let config = fixture.config();
    fixture.supervisor.apply(config.clone()).expect("applies");
    let hash = sha256(&render(&config).expect("renders"));
    assert_eq!(fixture.on_settled(&status(&hash, 0, "null")), None);
    (fixture, config, hash)
}

/// `config` with one rule less, the hash of its file and the status entry
/// of a refusal of it.
pub(super) fn changed(config: &EngineConfig) -> (EngineConfig, String, String) {
    let mut config = config.clone();
    config.rules.pop();
    let hash = sha256(&render(&config).expect("renders"));
    let refusal = refused(&format!(r#"["{hash}"]"#));
    (config, hash, refusal)
}

/// Two reloads of a shoes that has answered neither.
pub(super) fn reload_twice(fixture: &mut Fixture, second: &EngineConfig, third: &EngineConfig, first: &str) {
    reload(fixture, second, status(first, 0, "null"));
    fixture.hung_up();
    reload(fixture, third, status(first, 0, "null"));
}

/// shoes takes the older of two waiting files.
pub(super) fn take_the_older(fixture: &mut Fixture, hash: &str) {
    let applied = format!(r#"{{"applied":true,"configSha256":["{hash}"],"error":null}}"#);
    assert_eq!(fixture.on_settled(&status(hash, 1, &applied)), None);
}

/// A reload whose refusal cannot be written back: the run that settled, the
/// directory in the place of the staged file and the controller that tells
/// the refusal.
pub(super) fn refusal_without_a_way_back(
    fixture: &mut Fixture,
    accepted: &EngineConfig,
    wanted: &EngineConfig,
    first: &str,
    refusal: &str,
) -> (u64, PathBuf, std::thread::JoinHandle<()>) {
    reload(fixture, wanted, status(first, 0, "null"));
    let run = fixture.settled();
    // A directory in the place of the staged file cannot be replaced.
    let blocker = fixture.supervisor.spec.config().candidate();
    fs::create_dir(&blocker).expect("a directory");
    let server = serve_status(accepted, [status(first, 1, refusal)]);
    (run, blocker, server)
}
