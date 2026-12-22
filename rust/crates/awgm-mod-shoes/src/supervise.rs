use std::error::Error;
use std::fmt;
use std::io;
use std::process::ExitStatus;
use std::sync::Arc;

use crate::config::{Apply, ConfigError, EngineConfig, apply_kind, render};
use crate::controller::{Client, ControllerError};
use crate::engine::Version;
use crate::process::{
    CheckError, Host, LaunchSpec, ShoesProcess, ShutdownError, SignalError, SpawnError, WaitError,
};

/// How [`Supervisor::apply`] brought shoes to the wanted configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    /// shoes already runs with it.
    Unchanged,
    /// The file was replaced and SIGHUP sent. shoes does not report back
    /// whether it took the configuration; a refusal is only in its output.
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

/// What [`Supervisor::on_exited`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exited {
    /// The run was already stopped or replaced on purpose.
    Expected,
    /// shoes exited on its own and was started again at once.
    Restarted(ExitStatus),
    /// shoes exited on its own again and stays stopped until the next apply.
    Failed(ExitStatus),
}

/// An unexpected exit could not be handled; shoes is stopped.
#[derive(Debug)]
pub enum ExitError {
    Wait(WaitError),
    Spawn(SpawnError),
}

impl fmt::Display for ExitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wait(error) => error.fmt(f),
            Self::Spawn(error) => error.fmt(f),
        }
    }
}

impl Error for ExitError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Wait(error) => Some(error),
            Self::Spawn(error) => Some(error),
        }
    }
}

struct Running {
    process: ShoesProcess,
    config: EngineConfig,
    run: u64,
}

/// Keeps one shoes process at the wanted configuration.
///
/// Nothing here waits for time to pass. A crash is answered the way the core
/// answers a crash of a module: one immediate restart, and a second exit before
/// the new run's controller answered ([`Self::confirm_ready`]) or anybody
/// started shoes again is a failure.
///
/// Calls block while shoes checks a file or stops. The owner delivers every
/// [`Host::exited`] to [`Self::on_exited`], from another thread than the one
/// that called the host.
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

    /// Brings shoes to `wanted`: starts it when it is stopped, otherwise does
    /// as little as the difference needs. The new file passes `shoes check`
    /// before the running process is touched.
    pub fn apply(&mut self, wanted: EngineConfig) -> Result<Applied, ApplyError> {
        let kind = match &self.running {
            Some(running) => apply_kind(&running.config, &wanted),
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
                file.commit().map_err(ApplyError::File)?;
                running.process.reload().map_err(ApplyError::Signal)?;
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

    /// Asks the running shoes for its version, once. An answer is its sign of
    /// readiness and renews the restart; `None` when shoes is stopped.
    pub fn confirm_ready(&mut self) -> Result<Option<Version>, ControllerError> {
        let Some(running) = &self.running else {
            return Ok(None);
        };
        let version = Client::new(&running.config.controller).version()?;
        self.restart_spent = false;
        Ok(Some(version))
    }

    /// Stops shoes and waits for it; `None` when it was not running.
    pub fn stop(&mut self) -> Result<Option<ExitStatus>, ShutdownError> {
        self.running
            .take()
            .map(|running| running.process.shutdown())
            .transpose()
    }

    /// Handles [`Host::exited`] of the given run.
    pub fn on_exited(&mut self, run: u64) -> Result<Exited, ExitError> {
        let Some(running) = self.running.take_if(|running| running.run == run) else {
            return Ok(Exited::Expected);
        };
        let status = running.process.wait().map_err(ExitError::Wait)?;
        if self.restart_spent {
            return Ok(Exited::Failed(status));
        }
        self.restart_spent = true;
        self.start(running.config).map_err(ExitError::Spawn)?;
        Ok(Exited::Restarted(status))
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
            config,
            run: self.last_run,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Secret;
    use crate::config::tests::full;
    use crate::engine::{EngineInfo, MINIMUM_VERSION};
    use crate::process::ConfigFile;
    use crate::testdir::{DAEMON, Event, TestDir, TestHost};
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::os::unix::process::ExitStatusExt;
    use std::sync::mpsc::Receiver;

    struct Fixture {
        dir: TestDir,
        supervisor: Supervisor<TestHost>,
        events: Receiver<Event>,
    }

    impl Fixture {
        /// `check` and `run` are what the stand-in does when it is asked to
        /// check a file and to run.
        fn new(check: &str, run: &str) -> Self {
            let dir = TestDir::new("supervise");
            let script = dir.script(
                "shoes",
                &format!("if [ \"$1\" = check ]; then\n{check}\nexit 0\nfi\n{run}"),
            );
            let engine = EngineInfo::Ready {
                version: MINIMUM_VERSION,
                build: "0.3.8-awgm.1".to_owned(),
            };
            let spec = LaunchSpec::authorize(script, ConfigFile::in_dir(dir.path()), &engine)
                .expect("a ready engine is authorized");
            let (host, events) = TestHost::new();
            Self {
                dir,
                supervisor: Supervisor::new(spec, host),
                events,
            }
        }

        fn config(&self) -> EngineConfig {
            full(self.dir.path())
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

        fn kill(&self) {
            let pid = self.supervisor.id().expect("shoes runs");
            // SAFETY: the pid is our own child, not reaped yet.
            assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) });
        }

        /// The next exit, past any output before it.
        fn exited(&mut self) -> Exited {
            let run = self
                .events
                .iter()
                .find_map(|event| match event {
                    Event::Exited(run) => Some(run),
                    Event::Line(_) => None,
                })
                .expect("an exit");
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

    /// Answers one `/version` request on the controller socket of `config`.
    fn answer_version(config: &EngineConfig) -> std::thread::JoinHandle<()> {
        let _ = fs::remove_file(&config.controller.socket);
        let listener = UnixListener::bind(&config.controller.socket).expect("a free socket");
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("a request");
            let mut reader = BufReader::new(stream.try_clone().expect("a second handle"));
            let mut line = String::new();
            while line != "\r\n" {
                line.clear();
                reader.read_line(&mut line).expect("a header line");
            }
            let body = r#"{"version":"shoes 0.3.8-awgm.1","meta":false}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .expect("the answer is sent");
        })
    }

    // B12: the first answer of the new run's controller renews the restart;
    // silence does not, and neither does a reload.
    #[test]
    fn b12_a_controller_answer_renews_the_restart() {
        let mut fixture = Fixture::new("", DAEMON);
        let mut config = fixture.config();
        fixture.supervisor.apply(config.clone()).expect("applies");
        fixture.kill();
        assert!(matches!(fixture.exited(), Exited::Restarted(_)));

        let server = answer_version(&config);
        assert_eq!(
            fixture.supervisor.confirm_ready().expect("an answer"),
            Some(MINIMUM_VERSION)
        );
        server.join().expect("served");
        fixture.kill();
        assert!(matches!(fixture.exited(), Exited::Restarted(_)));

        fs::remove_file(&config.controller.socket).expect("removes the socket");
        fixture
            .supervisor
            .confirm_ready()
            .expect_err("nobody listens");
        fixture.expect_line("ready");
        config.rules.pop();
        assert_eq!(
            fixture.supervisor.apply(config).expect("applies"),
            Applied::Reloaded
        );
        fixture.kill();
        assert!(matches!(fixture.exited(), Exited::Failed(_)));
        assert_eq!(fixture.supervisor.confirm_ready().expect("stopped"), None);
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
