use std::error::Error;
use std::fmt;
use std::io;
use std::process::ExitStatus;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::config::{Apply, ConfigError, EngineConfig, apply_kind, render};
use crate::controller::{Client, ControllerError, ReloadError, ReloadStatus};
use crate::process::{
    CheckError, ConfigFile, Host, LaunchSpec, ShoesProcess, ShutdownError, SignalError, SpawnError,
    WaitError,
};

/// How [`Supervisor::apply`] brought shoes to the wanted configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    /// shoes already runs with it.
    Unchanged,
    /// The file was replaced and SIGHUP sent. [`Supervisor::on_settled`] tells
    /// whether shoes took it.
    Reloaded,
    /// shoes was started, after stopping the previous process if there was one.
    Started,
}

/// Why a configuration was not applied.
#[derive(Debug)]
pub enum ApplyError {
    /// The model cannot be expressed. shoes was not touched.
    Config(ConfigError),
    /// The file could not be written or moved into place. shoes keeps running
    /// as before, or is stopped when it had to be replaced.
    File(io::Error),
    /// The shoes binary refused the file. The running shoes was not touched.
    Check(CheckError),
    /// The previous process could not be stopped; nothing new was started.
    Stop(ShutdownError),
    /// shoes is stopped: the new process did not start.
    Spawn(SpawnError),
    /// The file is in place but shoes was not told; applying again retries.
    Signal(SignalError),
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(error) => error.fmt(f),
            Self::File(error) => write!(f, "shoes configuration file: {error}"),
            Self::Check(error) => error.fmt(f),
            Self::Stop(error) => error.fmt(f),
            Self::Spawn(error) => error.fmt(f),
            Self::Signal(error) => error.fmt(f),
        }
    }
}

impl Error for ApplyError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Config(error) => Some(error),
            Self::File(error) => Some(error),
            Self::Check(error) => Some(error),
            Self::Stop(error) => Some(error),
            Self::Spawn(error) => Some(error),
            Self::Signal(error) => Some(error),
        }
    }
}

/// What shoes did with the file of a reload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reload {
    Applied,
    /// shoes keeps the configuration it had, and that one is in the file again.
    Refused(ReloadError),
}

/// Why [`Supervisor::on_settled`] failed.
#[derive(Debug)]
pub enum SettleError {
    /// The status could not be read: the outcome stays unknown until the next
    /// call.
    Controller(ControllerError),
    /// shoes refused the reload, and the accepted configuration could not be
    /// written back: the file still holds the refused one.
    Restore {
        refused: ReloadError,
        source: io::Error,
    },
}

impl fmt::Display for SettleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Controller(error) => error.fmt(f),
            Self::Restore { refused, source } => write!(
                f,
                "shoes refused the configuration ({}, {}) and the previous one could not be written back: {source}",
                refused.stage, refused.kind
            ),
        }
    }
}

impl Error for SettleError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Controller(error) => Some(error),
            Self::Restore { source, .. } => Some(source),
        }
    }
}

impl From<ControllerError> for SettleError {
    fn from(error: ControllerError) -> Self {
        Self::Controller(error)
    }
}

/// What [`Supervisor::on_exited`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exited {
    /// The run was already stopped or replaced on purpose.
    Expected,
    /// shoes exited on its own and was started again at once.
    Restarted(ExitStatus),
    /// shoes exited before the outcome of a reload was known. It was started
    /// again at once from the last accepted configuration, and the reload is
    /// given up; applying it again sends it.
    ReloadGivenUp(ExitStatus),
    /// shoes exited on its own again and stays stopped until the next apply.
    Failed(ExitStatus),
}

/// An unexpected exit could not be handled in full.
#[derive(Debug)]
pub enum ExitError {
    /// shoes is stopped.
    Wait(WaitError),
    /// shoes is stopped.
    Spawn(SpawnError),
    /// shoes exited with `status` and runs again, but the last accepted
    /// configuration could not be written back before the start: it started
    /// from the file as it was.
    Restore {
        status: ExitStatus,
        source: io::Error,
    },
}

impl fmt::Display for ExitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wait(error) => error.fmt(f),
            Self::Spawn(error) => error.fmt(f),
            Self::Restore { status, source } => write!(
                f,
                "shoes exited ({status}) and was started again, but the accepted configuration could not be written back first: {source}"
            ),
        }
    }
}

impl Error for ExitError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Wait(error) => Some(error),
            Self::Spawn(error) => Some(error),
            Self::Restore { source, .. } => Some(source),
        }
    }
}

struct Running {
    process: ShoesProcess,
    /// What the live file was rendered from: the latest one sent, or
    /// `accepted` after a refusal.
    config: EngineConfig,
    run: u64,
    /// The last configuration shoes accepted; a refused reload goes back to it.
    accepted: EngineConfig,
    /// The reloads shoes has not answered yet, oldest first. The newest one
    /// decides.
    pending: Vec<Pending>,
    /// The accepted file could not be written back, so the live file is not
    /// what `config` says.
    stale_file: bool,
    /// As the last status that was read had it.
    generation: Option<u64>,
}

struct Pending {
    config: EngineConfig,
    /// SHA-256 of the file, as shoes reports it.
    sha256: String,
    /// Reload attempts shoes had finished before the signal.
    attempts: u64,
}

impl Pending {
    fn is_accepted(&self, status: &ReloadStatus) -> bool {
        status.config_sha256 == [self.sha256.as_str()]
    }

    /// The error of the attempt that refused this file; `None` while shoes
    /// reports only attempts that read an older one.
    fn refusal(&self, status: ReloadStatus) -> Result<Option<ReloadError>, ControllerError> {
        // No hash: the files could not be read, and no further attempt follows.
        let refused = status.last.filter(|last| {
            status.attempts > self.attempts
                && !last.applied
                && last
                    .config_sha256
                    .as_ref()
                    .is_none_or(|read| *read == [self.sha256.as_str()])
        });
        match refused {
            None => Ok(None),
            Some(last) => match last.error {
                Some(error) => Ok(Some(error)),
                None => Err(ControllerError::Malformed(
                    "a refused reload without an error".to_owned(),
                )),
            },
        }
    }
}

/// Keeps one shoes process at the wanted configuration.
///
/// Nothing here waits for time to pass. A crash is answered the way the core
/// answers a crash of a module: one immediate restart, and a second exit before
/// the new run's controller answered ([`Self::on_settled`]) or anybody
/// started shoes again is a failure.
///
/// Calls block while shoes checks a file or stops. The owner delivers every
/// [`Host::settled`] to [`Self::on_settled`] and every [`Host::exited`] to
/// [`Self::on_exited`], from another thread than the one that called the host.
pub struct Supervisor<H> {
    spec: LaunchSpec,
    host: Arc<H>,
    running: Option<Running>,
    last_run: u64,
    restart_spent: bool,
}

impl<H: Host> Supervisor<H> {
    pub fn new(spec: LaunchSpec, host: Arc<H>) -> Self {
        Self {
            spec,
            host,
            running: None,
            last_run: 0,
            restart_spent: false,
        }
    }

    /// Process id of the running shoes, `None` when it is stopped.
    pub fn id(&self) -> Option<u32> {
        self.running.as_ref().map(|running| running.process.id())
    }

    /// The number of the running process, as the host got it.
    pub fn run(&self) -> Option<u64> {
        self.running.as_ref().map(|running| running.run)
    }

    /// The last configuration known to be accepted: the one shoes runs, unless
    /// it took a waiting one that was not read of yet.
    pub fn accepted(&self) -> Option<&EngineConfig> {
        self.running.as_ref().map(|running| &running.accepted)
    }

    /// A reload was sent, and what became of it is not known.
    pub fn waits(&self) -> bool {
        self.running.as_ref().is_some_and(|r| !r.pending.is_empty())
    }

    /// The run and the generation of the last status that was read of it.
    pub fn generation(&self) -> Option<(u64, u64)> {
        let running = self.running.as_ref()?;
        running
            .generation
            .map(|generation| (running.run, generation))
    }

    /// Brings shoes to `wanted`: starts it when it is stopped, otherwise does
    /// as little as the difference needs. The new file passes `shoes check`
    /// before the running process is touched.
    pub fn apply(&mut self, wanted: EngineConfig) -> Result<Applied, ApplyError> {
        let kind = match &self.running {
            Some(running) => match apply_kind(&running.config, &wanted) {
                Apply::Unchanged if running.stale_file => Apply::Reload,
                kind => kind,
            },
            None => Apply::Restart,
        };
        if kind == Apply::Unchanged {
            return Ok(Applied::Unchanged);
        }
        let yaml = render(&wanted).map_err(ApplyError::Config)?;
        let file = self.spec.config();
        file.stage(&yaml).map_err(ApplyError::File)?;
        self.spec
            .check(&wanted.controller.secret)
            .map_err(ApplyError::Check)?;

        let applied = match &mut self.running {
            Some(running) if kind == Apply::Reload => {
                // Tells an earlier refusal of the same file from the next one.
                // A shoes that does not answer yet has finished no attempt.
                let attempts = Client::new(&running.config.controller)
                    .reload_status()
                    .map_or(0, |status| status.attempts);
                file.commit().map_err(ApplyError::File)?;
                running.process.reload().map_err(ApplyError::Signal)?;
                running.stale_file = false;
                running.pending.push(Pending {
                    config: wanted.clone(),
                    sha256: sha256(&yaml),
                    attempts,
                });
                running.config = wanted;
                Applied::Reloaded
            }
            _ => {
                self.stop().map_err(ApplyError::Stop)?;
                let file = self.spec.config();
                file.drop_stale_fake_dns(&yaml).map_err(ApplyError::File)?;
                file.commit().map_err(ApplyError::File)?;
                self.start(wanted).map_err(ApplyError::Spawn)?;
                Applied::Started
            }
        };
        // A reload is not a new run: it proves nothing about this one.
        if applied == Applied::Started {
            self.restart_spent = false;
        }
        Ok(applied)
    }

    /// Handles [`Host::settled`] of the given run: reads the reload status of
    /// shoes, once. The answer of a new run's controller is its sign of
    /// readiness and renews the restart. Returns what became of the newest
    /// reload that waited, and `None` when none did or shoes has not read its
    /// file yet; [`Self::waits`] tells the two apart, and in the second case
    /// another call follows. After [`SettleError::Controller`] the outcome is
    /// as unknown as before: the owner calls again. A refused reload is replaced
    /// in the file by the last accepted configuration, without a signal: shoes
    /// runs that one already, and `--no-reload` keeps it from watching the file.
    pub fn on_settled(&mut self, run: u64) -> Result<Option<Reload>, SettleError> {
        let Some(running) = self.running.as_mut().filter(|running| running.run == run) else {
            return Ok(None);
        };
        let status = Client::new(&running.config.controller).reload_status()?;
        self.restart_spent = false;
        running.generation = Some(status.generation);
        // shoes may have taken an older file while a newer one waits.
        let taken = running
            .pending
            .iter()
            .rposition(|pending| pending.is_accepted(&status));
        if let Some(pending) = taken.and_then(|last| running.pending.drain(..=last).next_back()) {
            running.accepted = pending.config;
            if running.pending.is_empty() {
                return Ok(Some(Reload::Applied));
            }
        }
        let Some(newest) = running.pending.last() else {
            return Ok(None);
        };
        let Some(refused) = newest.refusal(status)? else {
            return Ok(None);
        };
        running.pending.clear();
        running.config = running.accepted.clone();
        if let Err(source) = write_back(self.spec.config(), &running.config) {
            running.stale_file = true;
            return Err(SettleError::Restore { refused, source });
        }
        Ok(Some(Reload::Refused(refused)))
    }

    /// Stops shoes and waits for it; `None` when it was not running.
    pub fn stop(&mut self) -> Result<Option<ExitStatus>, ShutdownError> {
        self.running
            .take()
            .map(|running| running.process.shutdown())
            .transpose()
    }

    /// Handles [`Host::exited`] of the given run. A restart starts from the
    /// last accepted configuration: with a reload still unanswered, or a file
    /// that could not be restored before, it is written back first.
    pub fn on_exited(&mut self, run: u64) -> Result<Exited, ExitError> {
        let Some(running) = self.running.take_if(|running| running.run == run) else {
            return Ok(Exited::Expected);
        };
        let status = running.process.wait().map_err(ExitError::Wait)?;
        if self.restart_spent {
            return Ok(Exited::Failed(status));
        }
        self.restart_spent = true;
        let given_up = !running.pending.is_empty();
        let restored = if given_up || running.stale_file {
            write_back(self.spec.config(), &running.accepted)
        } else {
            Ok(())
        };
        self.start(running.accepted).map_err(ExitError::Spawn)?;
        if let Err(source) = restored {
            // As after a refusal: the next apply writes the file again.
            if let Some(running) = &mut self.running {
                running.stale_file = true;
            }
            return Err(ExitError::Restore { status, source });
        }
        Ok(if given_up {
            Exited::ReloadGivenUp(status)
        } else {
            Exited::Restarted(status)
        })
    }

    fn start(&mut self, config: EngineConfig) -> Result<(), SpawnError> {
        self.last_run += 1;
        let process = ShoesProcess::spawn(
            &self.spec,
            config.controller.secret.clone(),
            self.last_run,
            Arc::clone(&self.host),
        )?;
        self.running = Some(Running {
            process,
            accepted: config.clone(),
            config,
            run: self.last_run,
            pending: Vec::new(),
            stale_file: false,
            generation: None,
        });
        Ok(())
    }
}

/// Puts the file of an already accepted configuration back, without a signal.
fn write_back(file: &ConfigFile, config: &EngineConfig) -> io::Result<()> {
    let yaml = render(config).expect("it rendered when it was sent");
    file.stage(&yaml)?;
    file.commit()
}

/// SHA-256 of the file in lower-case hex, the form of `shoesReload`.
fn sha256(text: &str) -> String {
    Sha256::digest(text)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_devkit::TmpDir;
    use crate::config::Secret;
    use crate::config::tests::full;
    use crate::engine::{EngineInfo, MINIMUM_VERSION};
    use crate::testdir::{DAEMON, Event, TestHost};
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::os::unix::process::ExitStatusExt;
    use std::sync::mpsc::Receiver;

    struct Fixture {
        dir: TmpDir,
        supervisor: Supervisor<TestHost>,
        events: Receiver<Event>,
    }

    impl Fixture {
        /// `check` and `run` are what the stand-in does when it is asked to
        /// check a file and to run.
        fn new(check: &str, run: &str) -> Self {
            let dir = TmpDir::new("supervise");
            let script = dir.script(
                "shoes",
                &format!("if [ \"$1\" = check ]; then\n{check}\nexit 0\nfi\n{run}"),
            );
            let engine = EngineInfo::Ready {
                version: MINIMUM_VERSION,
                build: "0.3.8-awgm.4".to_owned(),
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

        fn config(&self) -> EngineConfig {
            full(&self.dir)
        }

        fn live_file(&self) -> Option<String> {
            fs::read_to_string(self.supervisor.spec.config().path()).ok()
        }

        fn expect_line(&self, text: &str) {
            assert_eq!(
                self.events.recv().expect("a line"),
                Event::Line(format!("I shoes: {text}"))
            );
        }

        /// Waits until the stand-in of `SERVING` has answered a SIGHUP: two
        /// signals that come before the shell runs its trap are one.
        fn hung_up(&self) {
            self.events
                .iter()
                .find(|event| matches!(event, Event::Line(l) if l.contains("Reload rejected")))
                .expect("the answer to a signal");
        }

        /// The run of the next start or reload that shoes finished.
        fn settled(&self) -> u64 {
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
        fn on_settled(&mut self, status: &str) -> Option<Reload> {
            let run = self.settled();
            let server = serve_status(&self.config(), [status.to_owned()]);
            let outcome = self.supervisor.on_settled(run).expect("an answer");
            server.join().expect("served");
            outcome
        }

        fn kill(&self) {
            let pid = self.supervisor.id().expect("shoes runs");
            // SAFETY: the pid is our own child, not reaped yet.
            assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) });
        }

        /// The run of the next exit, past any output before it.
        fn next_exit(&self) -> u64 {
            self.events
                .iter()
                .find_map(|event| match event {
                    Event::Exited(run) => Some(run),
                    Event::Line(_) | Event::Settled(_) => None,
                })
                .expect("an exit")
        }

        fn exited(&mut self) -> Exited {
            let run = self.next_exit();
            self.supervisor.on_exited(run).expect("the exit is handled")
        }
    }

    // B10: the first apply starts shoes with the rendered file, the same
    // configuration changes nothing, another rule list reloads in place, and
    // another secret replaces the process.
    #[test]
    fn b10_apply_starts_reloads_and_restarts() {
        let mut fixture = Fixture::new("", DAEMON);
        let mut config = fixture.config();
        let apply = |fixture: &mut Fixture, config: &EngineConfig| {
            fixture.supervisor.apply(config.clone()).expect("applies")
        };

        assert_eq!(apply(&mut fixture, &config), Applied::Started);
        fixture.expect_line("ready");
        assert_eq!(fixture.live_file(), render(&config).ok());
        let first = fixture.supervisor.id();

        assert_eq!(apply(&mut fixture, &config), Applied::Unchanged);

        config.rules.pop();
        assert_eq!(apply(&mut fixture, &config), Applied::Reloaded);
        fixture.expect_line("reloaded");
        assert_eq!(fixture.supervisor.id(), first);
        assert_eq!(fixture.live_file(), render(&config).ok());

        config.controller.secret = Secret::new("another");
        assert_eq!(apply(&mut fixture, &config), Applied::Started);
        assert_ne!(fixture.supervisor.id(), first);
        assert_eq!(fixture.live_file(), render(&config).ok());
        // The first process was stopped on purpose: no restart follows.
        assert_eq!(fixture.exited(), Exited::Expected);
    }

    // B7, B19: a configuration that does not render or that shoes refuses
    // leaves the running process and its file as they were.
    #[test]
    fn b7_b19_a_refused_configuration_changes_nothing() {
        // The stand-in refuses the secret of the second configuration.
        let mut fixture = Fixture::new("grep -q refused \"$2\" && exit 1", DAEMON);
        let config = fixture.config();
        fixture.supervisor.apply(config.clone()).expect("applies");
        fixture.expect_line("ready");
        let (pid, file) = (fixture.supervisor.id(), fixture.live_file());

        let mut invalid = config.clone();
        invalid.dns.servers.clear();
        assert!(matches!(
            fixture.supervisor.apply(invalid),
            Err(ApplyError::Config(ConfigError::NoDnsServers))
        ));
        let mut refused = config.clone();
        refused.controller.secret = Secret::new("refused");
        assert!(matches!(
            fixture.supervisor.apply(refused),
            Err(ApplyError::Check(CheckError::Rejected { .. }))
        ));

        assert_eq!(fixture.supervisor.id(), pid);
        assert_eq!(fixture.live_file(), file);
        assert_eq!(
            fixture.supervisor.apply(config).expect("still running"),
            Applied::Unchanged
        );
    }

    // B12: the first crash is answered with one immediate restart, the second
    // without an answer in between leaves shoes stopped; applying the same
    // configuration starts it again and allows one more restart.
    #[test]
    fn b12_one_restart_until_the_next_start() {
        let mut fixture = Fixture::new("", DAEMON);
        let config = fixture.config();
        for _ in 0..2 {
            assert_eq!(
                fixture.supervisor.apply(config.clone()).expect("applies"),
                Applied::Started
            );
            let first = fixture.supervisor.id();
            fixture.kill();
            let Exited::Restarted(status) = fixture.exited() else {
                panic!("the first crash is restarted");
            };
            assert_eq!(status.signal(), Some(libc::SIGKILL));
            assert_ne!(fixture.supervisor.id(), first);

            fixture.kill();
            assert!(matches!(fixture.exited(), Exited::Failed(_)));
            assert_eq!(fixture.supervisor.id(), None);
        }
    }

    /// Answers one `GET /configs` on the controller socket of `config` for each
    /// `shoesReload` of `statuses`.
    fn serve_status<const N: usize>(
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
    const SERVING: &str = "trap 'echo \"Reload rejected; current servers retained: x\"' HUP\n\
                           trap '[ -z \"$S\" ] || kill $S; exit 0' TERM\n\
                           echo 'Servers ready'; printf 1 >\"/dev/fd/$3\"\n\
                           while :; do sleep 30 >/dev/null 2>&1 & S=$!; wait $S; kill $S 2>/dev/null; done";

    /// `shoesReload`: the accepted file, the attempts and the latest of them.
    fn status(accepted: &str, attempts: u64, last: &str) -> String {
        format!(
            r#"{{"generation":1,"configSha256":["{accepted}"],"attempts":{attempts},"last":{last}}}"#
        )
    }

    fn refused(read: &str) -> String {
        format!(
            r#"{{"applied":false,"configSha256":{read},"error":{{"stage":"prepare","kind":"invalid_input"}}}}"#
        )
    }

    /// Applies `config` as a reload of a shoes that had finished `attempts`.
    fn reload(fixture: &mut Fixture, config: &EngineConfig, before: String) {
        let server = serve_status(config, [before]);
        assert_eq!(
            fixture.supervisor.apply(config.clone()).expect("applies"),
            Applied::Reloaded
        );
        server.join().expect("served");
    }

    // B37: the outcome of a reload is read from the status after the line that
    // ends an attempt, and compared by the hash of the file.
    #[test]
    fn b37_the_status_tells_what_became_of_a_reload() {
        let mut fixture = Fixture::new("", SERVING);
        let mut config = fixture.config();
        fixture.supervisor.apply(config.clone()).expect("applies");
        let first = sha256(&fixture.live_file().expect("a file"));
        assert_eq!(fixture.on_settled(&status(&first, 0, "null")), None);

        config.rules.pop();
        reload(&mut fixture, &config, status(&first, 0, "null"));
        let second = sha256(&fixture.live_file().expect("a file"));
        // An attempt that read an older file: the next line is waited for.
        let older = refused(&format!(r#"["{first}"]"#));
        assert_eq!(fixture.on_settled(&status(&first, 1, &older)), None);
        let run = fixture.supervisor.last_run;
        let applied = format!(r#"{{"applied":true,"configSha256":["{second}"],"error":null}}"#);
        let server = serve_status(&config, [status(&second, 2, &applied)]);
        assert_eq!(
            fixture.supervisor.on_settled(run).expect("an answer"),
            Some(Reload::Applied)
        );
        server.join().expect("served");

        config.rules.pop();
        reload(&mut fixture, &config, status(&second, 2, "null"));
        let third = refused(&format!(
            r#"["{}"]"#,
            sha256(&fixture.live_file().expect("a file"))
        ));
        let refusal = Some(Reload::Refused(ReloadError {
            stage: "prepare".to_owned(),
            kind: "invalid_input".to_owned(),
        }));
        assert_eq!(fixture.on_settled(&status(&second, 3, &third)), refusal);

        // The same configuration is sent again, and the refusal it got before
        // is not taken for the answer to it.
        reload(&mut fixture, &config, status(&second, 3, &third));
        assert_eq!(fixture.on_settled(&status(&second, 3, &third)), None);
        let server = serve_status(&config, [status(&second, 4, &third)]);
        let run = fixture.supervisor.last_run;
        assert_eq!(
            fixture.supervisor.on_settled(run).expect("an answer"),
            refusal
        );
        server.join().expect("served");

        // shoes could not read the file at all.
        reload(&mut fixture, &config, status(&second, 4, &third));
        assert_eq!(
            fixture.on_settled(&status(&second, 5, &refused("null"))),
            refusal
        );
        // A line of another run says nothing about this one.
        assert_eq!(
            fixture.supervisor.on_settled(run + 1).expect("ignored"),
            None
        );
    }

    /// A serving shoes with its first configuration, and the hash of its file.
    fn serving() -> (Fixture, EngineConfig, String) {
        let mut fixture = Fixture::new("", SERVING);
        let config = fixture.config();
        fixture.supervisor.apply(config.clone()).expect("applies");
        let hash = sha256(&render(&config).expect("renders"));
        assert_eq!(fixture.on_settled(&status(&hash, 0, "null")), None);
        (fixture, config, hash)
    }

    /// `config` with one rule less, the hash of its file and the status entry
    /// of a refusal of it.
    fn changed(config: &EngineConfig) -> (EngineConfig, String, String) {
        let mut config = config.clone();
        config.rules.pop();
        let hash = sha256(&render(&config).expect("renders"));
        let refusal = refused(&format!(r#"["{hash}"]"#));
        (config, hash, refusal)
    }

    // B37: a refused file does not stay live. A crash restarts shoes from the
    // accepted one, and the refused configuration is still sent when asked for.
    #[test]
    fn b37_a_refused_file_is_replaced_by_the_accepted_one() {
        let (mut fixture, accepted, first) = serving();
        let (wanted, _, refusal) = changed(&accepted);
        reload(&mut fixture, &wanted, status(&first, 0, "null"));
        assert!(matches!(
            fixture.on_settled(&status(&first, 1, &refusal)),
            Some(Reload::Refused(_))
        ));
        assert_eq!(fixture.live_file(), render(&accepted).ok());
        assert_eq!(
            fixture.supervisor.apply(accepted.clone()).expect("applies"),
            Applied::Unchanged
        );

        fixture.kill();
        assert!(matches!(fixture.exited(), Exited::Restarted(_)));
        assert_eq!(fixture.live_file(), render(&accepted).ok());
        fixture.settled();

        reload(&mut fixture, &wanted, status(&first, 0, "null"));
        assert_eq!(fixture.live_file(), render(&wanted).ok());
    }

    // B37: after two refusals the accepted configuration is back, not the first
    // refused one; while the newer of two waits, the older one restores nothing.
    #[test]
    fn b37_two_refusals_in_a_row_go_back_to_the_accepted_one() {
        let (mut fixture, accepted, first) = serving();
        let (second, _, refused_second) = changed(&accepted);
        let (third, _, refused_third) = changed(&second);

        reload(&mut fixture, &second, status(&first, 0, "null"));
        fixture.hung_up();
        reload(&mut fixture, &third, status(&first, 0, "null"));
        assert_eq!(
            fixture.on_settled(&status(&first, 1, &refused_second)),
            None
        );
        assert_eq!(fixture.live_file(), render(&third).ok());
        assert!(matches!(
            fixture.on_settled(&status(&first, 2, &refused_third)),
            Some(Reload::Refused(_))
        ));
        assert_eq!(fixture.live_file(), render(&accepted).ok());

        // One after the other, each answered before the next.
        for (config, refusal) in [(&second, &refused_second), (&third, &refused_third)] {
            reload(&mut fixture, config, status(&first, 2, "null"));
            assert!(matches!(
                fixture.on_settled(&status(&first, 3, refusal)),
                Some(Reload::Refused(_))
            ));
            assert_eq!(fixture.live_file(), render(&accepted).ok());
        }
    }

    // B37: an older file that shoes took while a newer one waited is the one to
    // go back to.
    #[test]
    fn b37_an_older_file_taken_meanwhile_is_the_one_restored() {
        let (mut fixture, accepted, first) = serving();
        let (second, second_hash, _) = changed(&accepted);
        let (third, _, refused_third) = changed(&second);

        reload(&mut fixture, &second, status(&first, 0, "null"));
        fixture.hung_up();
        reload(&mut fixture, &third, status(&first, 0, "null"));
        let applied =
            format!(r#"{{"applied":true,"configSha256":["{second_hash}"],"error":null}}"#);
        assert_eq!(fixture.on_settled(&status(&second_hash, 1, &applied)), None);
        assert!(matches!(
            fixture.on_settled(&status(&second_hash, 2, &refused_third)),
            Some(Reload::Refused(_))
        ));
        assert_eq!(fixture.live_file(), render(&second).ok());
    }

    // B37: a file that cannot be written back is an error that keeps the
    // refusal, and the next apply writes the file whatever it asks for.
    #[test]
    fn b37_a_failed_restore_is_reported_with_the_refusal() {
        let (mut fixture, accepted, first) = serving();
        let (wanted, _, refusal) = changed(&accepted);
        reload(&mut fixture, &wanted, status(&first, 0, "null"));
        let run = fixture.settled();
        // A directory in the place of the staged file cannot be replaced.
        let blocker = fixture.supervisor.spec.config().candidate();
        fs::create_dir(&blocker).expect("a directory");
        let server = serve_status(&accepted, [status(&first, 1, &refusal)]);
        let error = fixture
            .supervisor
            .on_settled(run)
            .expect_err("nowhere to write");
        server.join().expect("served");
        assert!(
            matches!(&error, SettleError::Restore { refused, .. } if refused.stage == "prepare"),
            "{error:?}"
        );
        assert_eq!(fixture.live_file(), render(&wanted).ok());

        fs::remove_dir(&blocker).expect("removed");
        reload(&mut fixture, &accepted, status(&first, 1, &refusal));
        assert_eq!(fixture.live_file(), render(&accepted).ok());
    }

    // B37, B12: a crash before the outcome restarts from the accepted file,
    // gives the reload up, and the given-up configuration can be sent again.
    #[test]
    fn b37_a_crash_before_the_outcome_restarts_from_the_accepted_file() {
        let (mut fixture, accepted, first) = serving();
        let (wanted, _, _) = changed(&accepted);
        reload(&mut fixture, &wanted, status(&first, 0, "null"));

        fixture.kill();
        assert!(matches!(fixture.exited(), Exited::ReloadGivenUp(_)));
        assert_eq!(fixture.live_file(), render(&accepted).ok());

        reload(&mut fixture, &wanted, status(&first, 0, "null"));
        assert_eq!(fixture.live_file(), render(&wanted).ok());
        // The one restart is spent: nothing answered since.
        fixture.kill();
        assert!(matches!(fixture.exited(), Exited::Failed(_)));
    }

    // B37: with several reloads waiting, the restart uses the last one shoes
    // accepted, not the one before them all.
    #[test]
    fn b37_a_crash_with_reloads_waiting_uses_the_last_accepted_one() {
        let (mut fixture, accepted, first) = serving();
        let (second, second_hash, _) = changed(&accepted);
        let (third, _, _) = changed(&second);
        reload(&mut fixture, &second, status(&first, 0, "null"));
        fixture.hung_up();
        reload(&mut fixture, &third, status(&first, 0, "null"));
        let applied =
            format!(r#"{{"applied":true,"configSha256":["{second_hash}"],"error":null}}"#);
        assert_eq!(fixture.on_settled(&status(&second_hash, 1, &applied)), None);

        fixture.kill();
        assert!(matches!(fixture.exited(), Exited::ReloadGivenUp(_)));
        assert_eq!(fixture.live_file(), render(&second).ok());
    }

    // B37: a refused file that could not be written back is written before the
    // restart after a crash.
    #[test]
    fn b37_a_crash_retries_a_failed_restore() {
        let (mut fixture, accepted, first) = serving();
        let (wanted, _, refusal) = changed(&accepted);
        reload(&mut fixture, &wanted, status(&first, 0, "null"));
        let run = fixture.settled();
        let blocker = fixture.supervisor.spec.config().candidate();
        fs::create_dir(&blocker).expect("a directory");
        let server = serve_status(&accepted, [status(&first, 1, &refusal)]);
        fixture
            .supervisor
            .on_settled(run)
            .expect_err("nowhere to write");
        server.join().expect("served");
        fs::remove_dir(&blocker).expect("removed");

        fixture.kill();
        assert!(matches!(fixture.exited(), Exited::Restarted(_)));
        assert_eq!(fixture.live_file(), render(&accepted).ok());
    }

    // B37, B12: a file that cannot be written back is reported with the exit,
    // the restart still happens, and the next apply writes the file.
    #[test]
    fn b37_a_crash_with_an_unwritable_file_reports_both() {
        let (mut fixture, accepted, first) = serving();
        let (wanted, _, _) = changed(&accepted);
        reload(&mut fixture, &wanted, status(&first, 0, "null"));
        let pid = fixture.supervisor.id();
        // A directory in the place of the staged file cannot be replaced.
        let blocker = fixture.supervisor.spec.config().candidate();
        fs::create_dir(&blocker).expect("a directory");

        fixture.kill();
        let run = fixture.next_exit();
        let error = fixture
            .supervisor
            .on_exited(run)
            .expect_err("nowhere to write");
        assert!(
            matches!(&error, ExitError::Restore { status, .. } if status.signal() == Some(libc::SIGKILL)),
            "{error:?}"
        );
        assert!(fixture.supervisor.id().is_some_and(|new| Some(new) != pid));
        assert_eq!(fixture.live_file(), render(&wanted).ok());

        fs::remove_dir(&blocker).expect("removed");
        reload(&mut fixture, &accepted, status(&first, 0, "null"));
        assert_eq!(fixture.live_file(), render(&accepted).ok());
    }

    // B12: the first answer of the new run's controller, asked for when shoes
    // says it serves, renews the restart; silence does not, and neither does a
    // reload.
    #[test]
    fn b12_a_controller_answer_renews_the_restart() {
        let mut fixture = Fixture::new("", SERVING);
        let mut config = fixture.config();
        fixture.supervisor.apply(config.clone()).expect("applies");
        fixture.settled();
        fixture.kill();
        assert!(matches!(fixture.exited(), Exited::Restarted(_)));

        assert_eq!(fixture.on_settled(&status("", 0, "null")), None);
        fixture.kill();
        assert!(matches!(fixture.exited(), Exited::Restarted(_)));

        let run = fixture.settled();
        fs::remove_file(&config.controller.socket).expect("removes the socket");
        fixture
            .supervisor
            .on_settled(run)
            .expect_err("nobody listens");
        config.rules.pop();
        assert_eq!(
            fixture.supervisor.apply(config).expect("applies"),
            Applied::Reloaded
        );
        fixture.kill();
        assert!(matches!(fixture.exited(), Exited::Failed(_)));
        assert_eq!(fixture.supervisor.on_settled(run).expect("stopped"), None);
    }

    // B36: the Fake DNS state survives a restart of shoes and of the module,
    // and is deleted before a start with other pools or without a live file to
    // tell which pools it was made for.
    #[test]
    fn b36_fake_dns_state_is_kept_for_the_same_pools_only() {
        let mut fixture = Fixture::new("", DAEMON);
        let mut config = fixture.config();
        let state = fixture.supervisor.spec.config().fake_dns_state();
        let apply = |fixture: &mut Fixture, config: &EngineConfig| {
            fixture.supervisor.apply(config.clone()).expect("applies")
        };
        let write = || fs::write(&state, "addresses").expect("a state file");

        write();
        apply(&mut fixture, &config);
        assert!(!state.exists(), "nothing tells the pools of the old state");

        // A crash, a secret that replaces the process and a module restart.
        write();
        fixture.kill();
        assert!(matches!(fixture.exited(), Exited::Restarted(_)));
        config.controller.secret = Secret::new("another");
        assert_eq!(apply(&mut fixture, &config), Applied::Started);
        fixture.supervisor.stop().expect("stops");
        assert_eq!(apply(&mut fixture, &config), Applied::Started);
        assert!(state.exists());

        let pool = |config: &mut EngineConfig, range: &str| {
            config.dns.fake_ip.as_mut().expect("set").ipv4_range = range.to_owned();
        };
        pool(&mut config, "198.51.100.0/24");
        assert_eq!(apply(&mut fixture, &config), Applied::Started);
        assert!(!state.exists(), "another pool");

        write();
        config.tun.device = "opkgtun1".to_owned();
        apply(&mut fixture, &config);
        assert!(!state.exists(), "another device");

        write();
        config.dns.fake_ip = None;
        apply(&mut fixture, &config);
        assert!(!state.exists(), "Fake DNS turned off");
    }

    // B11: a stop is not a crash, and stopping twice is harmless.
    #[test]
    fn b11_stop_is_not_restarted() {
        let mut fixture = Fixture::new("", DAEMON);
        let config = fixture.config();
        fixture.supervisor.apply(config).expect("applies");
        fixture.expect_line("ready");
        let status = fixture.supervisor.stop().expect("stops");
        assert_eq!(status.and_then(|status| status.code()), Some(0));
        assert_eq!(fixture.exited(), Exited::Expected);
        assert_eq!(fixture.supervisor.id(), None);
        assert_eq!(fixture.supervisor.stop().expect("nothing to stop"), None);
    }
}
