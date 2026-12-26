use std::collections::VecDeque;
use std::error::Error;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::config::Secret;
use crate::engine::EngineInfo;
use crate::lines::for_each_line;

/// How long shoes has after SIGTERM before SIGKILL. Below the 5 s the core
/// gives the module and its group (`MODULES.md` §4).
const STOP_GRACE: Duration = Duration::from_secs(3);

/// Lines of a rejected check kept for the user.
const DIAGNOSTIC_LINES: usize = 20;

/// The shoes configuration file in the module's run directory.
///
/// A new configuration is first staged beside the live file, checked there by
/// the shoes binary, and only then moved over it: the file a running shoes
/// reloads from is always one that passed the check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigFile {
    path: PathBuf,
}

impl ConfigFile {
    /// `shoes.yaml` in `run_dir` (tmpfs, 0700, created by the core).
    pub fn in_dir(run_dir: &Path) -> Self {
        Self {
            path: run_dir.join("shoes.yaml"),
        }
    }

    /// The file shoes runs with.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The staged file that [`LaunchSpec::check`] validates.
    pub fn candidate(&self) -> PathBuf {
        self.path.with_extension("yaml.next")
    }

    /// Writes `yaml` as the candidate, mode 0600. The live file is untouched.
    ///
    /// No fsync: the file is derived, lives on tmpfs and is written again on
    /// every start.
    pub fn stage(&self, yaml: &str) -> io::Result<()> {
        let candidate = self.candidate();
        // A leftover may have another mode; the mode applies on creation only.
        match fs::remove_file(&candidate) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&candidate)?
            .write_all(yaml.as_bytes())
    }

    /// The selector choices shoes keeps across restarts, beside the file.
    pub fn selections(&self) -> PathBuf {
        self.path.with_file_name("selections.json")
    }

    /// The Fake DNS addresses shoes keeps across restarts, beside the file.
    pub fn fake_dns_state(&self) -> PathBuf {
        self.path.with_file_name("fake-ip.json")
    }

    /// Deletes the Fake DNS state unless the live file shows that it was made
    /// for the pools of `yaml`: shoes refuses to start with another state.
    pub(crate) fn drop_stale_fake_dns(&self, yaml: &str) -> io::Result<()> {
        // What shoes ties the state to: the device, the ranges and the size.
        fn pools(yaml: &str) -> Vec<&str> {
            const KEYS: [&str; 4] = [
                "- device_name:",
                "ipv4_range:",
                "ipv6_range:",
                "max_entries:",
            ];
            yaml.lines()
                .filter(|line| KEYS.iter().any(|key| line.trim_start().starts_with(key)))
                .collect()
        }
        match fs::read_to_string(&self.path) {
            Ok(live) if pools(&live) == pools(yaml) => return Ok(()),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        match fs::remove_file(self.fake_dns_state()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Makes the candidate the live file in one rename.
    pub fn commit(&self) -> io::Result<()> {
        fs::rename(self.candidate(), &self.path)
    }
}

/// A shoes binary that was found usable, with its configuration file.
///
/// The fields are private: the value comes only from
/// [`LaunchSpec::authorize`], which looks at the detected state.
#[derive(Debug, Clone)]
pub struct LaunchSpec {
    executable: PathBuf,
    config: ConfigFile,
}

/// The engine is not in a state that may be started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchRefused(pub EngineInfo);

impl fmt::Display for LaunchRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "shoes is not ready to run: {:?}", self.0)
    }
}

impl Error for LaunchRefused {}

/// The staged configuration did not pass `shoes check`.
#[derive(Debug)]
pub enum CheckError {
    /// The check itself could not run or be read.
    Io(io::Error),
    /// shoes refused the file. `diagnostic` is the tail of what it printed,
    /// with the controller secret removed.
    Rejected { diagnostic: Vec<String> },
}

impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "shoes check: {error}"),
            Self::Rejected { diagnostic } => {
                write!(
                    f,
                    "shoes rejected the configuration: {}",
                    diagnostic.join(" ")
                )
            }
        }
    }
}

impl Error for CheckError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Rejected { .. } => None,
        }
    }
}

impl LaunchSpec {
    pub fn authorize(
        executable: impl Into<PathBuf>,
        config: ConfigFile,
        engine: &EngineInfo,
    ) -> Result<Self, LaunchRefused> {
        match engine {
            EngineInfo::Ready { .. } => Ok(Self {
                executable: executable.into(),
                config,
            }),
            other => Err(LaunchRefused(other.clone())),
        }
    }

    pub fn config(&self) -> &ConfigFile {
        &self.config
    }

    /// Runs `shoes check` on the staged candidate.
    ///
    /// This is the proof that this binary understands every option the module
    /// wrote, whatever version it reports. The check opens no listener and no
    /// device. It reads the rule-set files the configuration names.
    pub fn check(&self, secret: &Secret) -> Result<(), CheckError> {
        let mut child = Command::new(&self.executable)
            .arg("check")
            .arg(self.config.candidate())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(CheckError::Io)?;
        let stderr = child.stderr.take().expect("stderr is piped");
        let mut diagnostic = VecDeque::with_capacity(DIAGNOSTIC_LINES);
        let read = for_each_line(stderr, |line| {
            if diagnostic.len() == DIAGNOSTIC_LINES {
                diagnostic.pop_front();
            }
            diagnostic.push_back(redacted(line, secret));
        });
        let status = child.wait().map_err(CheckError::Io)?;
        read.map_err(CheckError::Io)?;
        if status.success() {
            Ok(())
        } else {
            Err(CheckError::Rejected {
                diagnostic: diagnostic.into(),
            })
        }
    }
}

/// The line of shoes (`src/process.rs`) once it serves, after the start and
/// after each reload that was applied.
const SERVING: &str = "Servers ready";

/// The two lines of shoes after which its reload status is final: it serves, or
/// it refused the file it was told to read.
fn ends_a_reload(line: &str) -> bool {
    line == SERVING || line.starts_with("Reload rejected;")
}

fn redacted(line: &str, secret: &Secret) -> String {
    if secret.expose().is_empty() {
        line.to_owned()
    } else {
        line.replace(secret.expose(), "***")
    }
}

/// shoes could not be started.
#[derive(Debug)]
pub struct SpawnError {
    executable: PathBuf,
    source: io::Error,
}

impl fmt::Display for SpawnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.executable.display(), self.source)
    }
}

impl Error for SpawnError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

/// A signal could not be delivered.
#[derive(Debug)]
pub enum SignalError {
    NotRunning,
    Io(io::Error),
}

impl fmt::Display for SignalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunning => write!(f, "shoes is not running"),
            Self::Io(error) => write!(f, "signal to shoes: {error}"),
        }
    }
}

impl Error for SignalError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::NotRunning => None,
        }
    }
}

/// Waiting for shoes to exit failed.
#[derive(Debug)]
pub struct WaitError {
    source: io::Error,
}

impl fmt::Display for WaitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "waiting for shoes: {}", self.source)
    }
}

impl Error for WaitError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

/// A step of [`ShoesProcess::shutdown`] failed.
#[derive(Debug)]
pub enum ShutdownError {
    Signal(SignalError),
    Wait(WaitError),
}

impl fmt::Display for ShutdownError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Signal(error) => error.fmt(f),
            Self::Wait(error) => error.fmt(f),
        }
    }
}

impl Error for ShutdownError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Signal(error) => Some(error),
            Self::Wait(error) => Some(error),
        }
    }
}

/// What a running shoes tells its owner. Both calls come from the thread that
/// reads the process output, so they must not call back into the process.
pub trait Host: Send + Sync + 'static {
    /// One line of output as `I shoes: <text>`, without a line break: the form
    /// the core's journal expects on the module's stderr.
    fn log(&self, line: &str);

    /// The process with this run number finished starting, as it said on
    /// `--ready-fd`, or reloading: it printed the line that ends a reload.
    fn settled(&self, run: u64);

    /// The process with this run number closed its output, which it does by
    /// exiting. Called once per run, after its last line, whether or not the
    /// exit was asked for.
    fn exited(&self, run: u64);
}

/// Owner of a running shoes process.
///
/// - `spawn` starts shoes in the module's process group and does not wait for
///   it to become ready;
/// - `reload` and `terminate` only send a signal;
/// - `wait` and `shutdown` consume the value and reap the process;
/// - `Drop` is the emergency path: it never blocks, sends SIGTERM to a live
///   process and leaves reaping to a short-lived thread.
#[must_use = "shoes must be reaped with wait or shutdown"]
#[derive(Debug)]
pub struct ShoesProcess {
    child: Option<Child>,
    pid: u32,
    log: Option<JoinHandle<()>>,
}

impl ShoesProcess {
    /// Starts `shoes --no-reload --ready-fd <fd> <config>`.
    ///
    /// The descriptor is the write end of a pipe: shoes writes `1` to it once
    /// the start serves, and a pipe closed without it means the start failed
    /// (B58). It is close-on-exec in this process, so only this child has it.
    /// `--no-reload` turns off shoes' own file watch (a five second debounce):
    /// the only reload is the SIGHUP from [`Self::reload`], sent right after
    /// the file changed. stdout and stderr go to `host` line by line with the
    /// secret cut out. The secret itself reaches shoes only inside the 0600
    /// configuration file, never on the command line. `run` comes back in
    /// [`Host::exited`].
    pub fn spawn<H: Host>(
        spec: &LaunchSpec,
        secret: Secret,
        run: u64,
        host: Arc<H>,
    ) -> Result<Self, SpawnError> {
        let failed = |source| SpawnError {
            executable: spec.executable.clone(),
            source,
        };
        let (output, stdout) = io::pipe().map_err(failed)?;
        let stderr = stdout.try_clone().map_err(failed)?;
        let (mut ready, writer) = io::pipe().map_err(failed)?;
        let fd = writer.as_raw_fd();
        let mut command = Command::new(&spec.executable);
        command
            .arg("--no-reload")
            .arg("--ready-fd")
            .arg(fd.to_string())
            .arg(spec.config.path())
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr);
        // SAFETY: between fork and exec only fcntl runs, which is
        // async-signal-safe. It clears close-on-exec in the child alone.
        unsafe {
            command.pre_exec(move || match libc::fcntl(fd, libc::F_SETFD, 0) {
                -1 => Err(io::Error::last_os_error()),
                _ => Ok(()),
            });
        }
        let child = command.spawn().map_err(failed)?;
        // This process's copies of the write ends go: the readers see EOF when
        // shoes closes its own.
        drop((command, writer));
        let mut process = Self {
            pid: child.id(),
            child: Some(child),
            log: None,
        };
        // Without the readers nobody would learn of the exit: on an error the
        // process is dropped, which stops it.
        let started = Arc::clone(&host);
        let report = thread::Builder::new()
            .name("shoes-ready".to_owned())
            .spawn(move || {
                let mut byte = [0u8; 1];
                let serves = ready.read_exact(&mut byte).is_ok() && byte == *b"1";
                if serves {
                    started.settled(run);
                }
                serves
            })
            .map_err(failed)?;
        process.log = Some(
            thread::Builder::new()
                .name("shoes-log".to_owned())
                .spawn(move || {
                    // The first such line belongs to the start, which the
                    // descriptor reports.
                    let mut serving = false;
                    let _ = for_each_line(output, |line| {
                        host.log(&format!("I shoes: {}", redacted(line, &secret)));
                        if line == SERVING && !serving {
                            serving = true;
                        } else if ends_a_reload(line) {
                            host.settled(run);
                        }
                    });
                    if !report.join().unwrap_or(false) {
                        host.log("W shoes ended without saying that it was ready");
                    }
                    host.exited(run);
                })
                .map_err(failed)?,
        );
        Ok(process)
    }

    pub fn id(&self) -> u32 {
        self.pid
    }

    /// Asks shoes to re-read its configuration file (SIGHUP).
    ///
    /// shoes prepares the new configuration beside the running one and keeps
    /// the old one when the new is refused; it does not report the outcome to
    /// the sender. Run [`LaunchSpec::check`] on the file first.
    pub fn reload(&mut self) -> Result<(), SignalError> {
        self.signal(libc::SIGHUP)
    }

    /// Asks shoes to stop (SIGTERM). Follow with [`Self::wait`].
    pub fn terminate(&mut self) -> Result<(), SignalError> {
        self.signal(libc::SIGTERM)
    }

    fn signal(&mut self, signal: libc::c_int) -> Result<(), SignalError> {
        if self.child.is_none() {
            return Err(SignalError::NotRunning);
        }
        // SAFETY: the pid belongs to our own Child that was not reaped yet, so
        // it cannot have been reused; kill dereferences no memory.
        let rc = unsafe { libc::kill(self.pid as libc::pid_t, signal) };
        if rc == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Err(SignalError::NotRunning)
        } else {
            Err(SignalError::Io(error))
        }
    }

    /// Blocks until shoes exits, reaps it and delivers the rest of its output.
    pub fn wait(mut self) -> Result<ExitStatus, WaitError> {
        let mut child = self
            .child
            .take()
            .expect("ShoesProcess owns the Child until wait or shutdown");
        let status = child.wait().map_err(|source| WaitError { source })?;
        if let Some(log) = self.log.take() {
            let _ = log.join();
        }
        Ok(status)
    }

    /// Sends SIGTERM and waits, and sends SIGKILL to a shoes that does not
    /// leave within [`STOP_GRACE`]. shoes exits with status 0 on SIGTERM.
    pub fn shutdown(mut self) -> Result<ExitStatus, ShutdownError> {
        self.terminate().map_err(ShutdownError::Signal)?;
        let pid = self.pid;
        let (exited, exit) = mpsc::channel();
        let waiter = thread::Builder::new()
            .name("shoes-stop".to_owned())
            .spawn(move || {
                await_exit(pid);
                let _ = exited.send(());
            });
        if waiter.is_err() || exit.recv_timeout(STOP_GRACE) == Err(RecvTimeoutError::Timeout) {
            awgm_proto::log::warn("shoes did not leave on SIGTERM and is killed");
            self.signal(libc::SIGKILL).map_err(ShutdownError::Signal)?;
            // The waiter is done before the pid is given up.
            let _ = exit.recv();
            // What shoes left running can hold its output open.
            self.log = None;
        }
        self.wait().map_err(ShutdownError::Wait)
    }
}

/// Blocks until the child `pid` has ended and leaves it to be reaped, so that
/// the pid stays its own for the signal that may still follow.
fn await_exit(pid: u32) {
    loop {
        // SAFETY: waitid writes the structure it is given; a zeroed one is valid.
        let rc = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if rc == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return;
        }
    }
}

impl Drop for ShoesProcess {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        // Non-blocking: an exited process is reaped here; on an error the
        // state is unknown and no signal may be sent.
        match child.try_wait() {
            Ok(None) => {}
            Ok(Some(_)) | Err(_) => return,
        }
        // SAFETY: the pid belongs to our Child and was not reaped.
        let _ = unsafe { libc::kill(self.pid as libc::pid_t, libc::SIGTERM) };
        // Drop must not wait: a thread reaps the process instead. If it
        // cannot be created, the process stays unreaped until the module exits.
        let _ = thread::Builder::new()
            .name("shoes-reap".to_owned())
            .spawn(move || {
                let _ = child.wait();
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{MINIMUM_VERSION, UnsupportedReason};
    use crate::testdir::TestDir;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::ExitStatusExt;
    use std::sync::mpsc::Receiver;

    use crate::testdir::{DAEMON, Event, TestHost};

    const SECRET: &str = "controller-secret";

    fn ready() -> EngineInfo {
        EngineInfo::Ready {
            version: MINIMUM_VERSION,
            build: "0.3.8-awgm.4".to_owned(),
        }
    }

    fn spec(dir: &TestDir, script: &Path) -> LaunchSpec {
        LaunchSpec::authorize(script, ConfigFile::in_dir(dir.path()), &ready())
            .expect("a ready engine is authorized")
    }

    fn start(spec: &LaunchSpec) -> (ShoesProcess, Receiver<Event>) {
        let (host, events) = TestHost::new();
        let process =
            ShoesProcess::spawn(spec, Secret::new(SECRET), 7, host).expect("the script runs");
        (process, events)
    }

    fn line(text: &str) -> Event {
        Event::Line(format!("I shoes: {text}"))
    }

    fn not_ready() -> Event {
        Event::Line("W shoes ended without saying that it was ready".to_owned())
    }

    fn assert_reaped(pid: u32) {
        // SAFETY: signal 0 only asks whether the process exists.
        assert_eq!(-1, unsafe { libc::kill(pid as libc::pid_t, 0) });
        assert_eq!(Some(libc::ESRCH), io::Error::last_os_error().raw_os_error());
    }

    // B5: only a ready engine may be started.
    #[test]
    fn b5_authorize_requires_a_ready_engine() {
        let dir = TestDir::new("process");
        for engine in [
            EngineInfo::Absent,
            EngineInfo::Unsupported(UnsupportedReason::UnrecognizedVersion),
        ] {
            let refused =
                LaunchSpec::authorize("/x/shoes", ConfigFile::in_dir(dir.path()), &engine)
                    .expect_err("not ready");
            assert_eq!(refused, LaunchRefused(engine));
        }
    }

    // B6: staging writes a 0600 candidate and leaves the live file alone;
    // commit replaces the live file with it.
    #[test]
    fn b6_stage_then_commit_replaces_the_live_file() {
        let dir = TestDir::new("process");
        let file = ConfigFile::in_dir(dir.path());
        fs::write(file.path(), "live").expect("the live file is written");
        // A leftover candidate with a wide mode must not keep that mode.
        fs::write(file.candidate(), "stale").expect("a leftover is written");
        fs::set_permissions(file.candidate(), fs::Permissions::from_mode(0o644)).expect("mode");

        file.stage("next").expect("staging works");
        assert_eq!(fs::read_to_string(file.path()).expect("live"), "live");
        assert_eq!(fs::read_to_string(file.candidate()).expect("next"), "next");
        let mode = fs::metadata(file.candidate())
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);

        file.commit().expect("commit works");
        assert_eq!(fs::read_to_string(file.path()).expect("live"), "next");
        assert!(!file.candidate().exists());
        let mode = fs::metadata(file.path())
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // B7: the check runs `shoes check <candidate>` and passes on status 0.
    #[test]
    fn b7_check_passes_the_candidate_to_shoes() {
        let dir = TestDir::new("process");
        let script = dir.script(
            "shoes",
            "[ \"$1\" = check ] && [ \"$2\" = \"$EXPECTED\" ] && [ -f \"$2\" ]",
        );
        let spec = spec(&dir, &script);
        spec.config().stage("- x: 1\n").expect("staging works");
        // The script compares its argument with the path baked into it.
        let script = dir.script(
            "shoes",
            &format!(
                "EXPECTED='{}'\n[ \"$1\" = check ] && [ \"$2\" = \"$EXPECTED\" ] && [ -f \"$2\" ]",
                spec.config().candidate().display()
            ),
        );
        assert_eq!(spec.executable, script);
        spec.check(&Secret::new(SECRET)).expect("status 0 passes");
    }

    // B7: a refused candidate yields shoes' own words, without the secret and
    // bounded to the last lines.
    #[test]
    fn b7_check_reports_the_diagnostic_without_the_secret() {
        let dir = TestDir::new("process");
        let script = dir.script(
            "shoes",
            &format!(
                "i=0; while [ $i -lt 30 ]; do echo \"noise $i\" >&2; i=$((i+1)); done\n\
                 echo 'ignored stdout'\n\
                 echo 'shoes: bad secret {SECRET} in config[0]' >&2\nexit 1"
            ),
        );
        let spec = spec(&dir, &script);
        let error = spec.check(&Secret::new(SECRET)).expect_err("status 1");
        let CheckError::Rejected { diagnostic } = error else {
            panic!("expected a rejection, got {error:?}");
        };
        assert_eq!(diagnostic.len(), DIAGNOSTIC_LINES);
        assert_eq!(diagnostic[0], "noise 11");
        assert_eq!(
            diagnostic.last().map(String::as_str),
            Some("shoes: bad secret *** in config[0]")
        );
    }

    // B7: a binary that cannot run is an I/O error, not a rejection.
    #[test]
    fn b7_check_reports_a_missing_binary_as_io() {
        let dir = TestDir::new("process");
        let spec = spec(&dir, &dir.path().join("missing"));
        assert!(matches!(
            spec.check(&Secret::new(SECRET)),
            Err(CheckError::Io(_))
        ));
    }

    // B58: the byte `1` is the readiness, whatever is printed; a pipe closed
    // without it, or with another byte, is a failed start.
    #[test]
    fn b58_only_the_byte_ends_a_start() {
        for (run, told) in [
            ("printf 1 >\"/dev/fd/$3\"", Event::Settled(7)),
            ("printf 0 >\"/dev/fd/$3\"", not_ready()),
            (":", not_ready()),
        ] {
            let dir = TestDir::new("process");
            let script = dir.script("shoes", run);
            let (process, events) = start(&spec(&dir, &script));
            process.wait().expect("wait works");
            assert_eq!(
                events.try_iter().collect::<Vec<_>>(),
                [told, Event::Exited(7)],
                "{run}"
            );
        }
    }

    // B58: the descriptor is a pipe in shoes, and another child of the module
    // does not have it.
    #[test]
    fn b58_only_shoes_gets_the_descriptor() {
        let dir = TestDir::new("process");
        let script = dir.script("shoes", &format!("readlink \"/proc/$$/fd/$3\"\n{DAEMON}"));
        let (process, events) = start(&spec(&dir, &script));
        let Ok(Event::Line(pipe)) = events.recv() else {
            panic!("shoes says what the descriptor is");
        };
        let pipe = pipe.trim_start_matches("I shoes: ").to_owned();
        assert!(pipe.starts_with("pipe:["), "{pipe}");
        let other = Command::new("ls")
            .args(["-l", "/proc/self/fd"])
            .output()
            .expect("ls runs");
        let held = String::from_utf8_lossy(&other.stdout);
        assert!(!held.contains(&pipe), "{held}");
        process.shutdown().expect("stops");
    }

    // B8, B9, B58: shoes gets `--no-reload --ready-fd <fd> <config>`; stdout and stderr both reach
    // the host as `I shoes: ...` lines; the secret is cut out; the exit is told
    // once, after the last line, and before wait returns the status.
    #[test]
    fn b8_b9_spawn_arguments_and_output() {
        let dir = TestDir::new("process");
        let script = dir.script(
            "shoes",
            &format!(
                "[ \"$3\" -ge 3 ] && echo \"args: $1 $2 $4\"\necho 'to stderr {SECRET}' >&2\nexit 7"
            ),
        );
        let spec = spec(&dir, &script);
        let (process, events) = start(&spec);
        let pid = process.id();
        let status = process.wait().expect("wait works");
        assert_eq!(status.code(), Some(7));
        assert_reaped(pid);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [
                line(&format!(
                    "args: --no-reload --ready-fd {}",
                    spec.config().path().display()
                )),
                line("to stderr ***"),
                not_ready(),
                Event::Exited(7),
            ]
        );
    }

    // B37, B58: the first `Servers ready` belongs to the start and is not told;
    // the lines that end a reload are, after the line itself; a deferred reload
    // is not over.
    #[test]
    fn b37_b58_the_line_that_ends_a_reload_is_told() {
        let dir = TestDir::new("process");
        let script = dir.script(
            "shoes",
            "echo 'Servers ready'\necho 'Reload deferred until network recovery: x'\n\
             echo 'not Servers ready'\necho 'Servers ready'\n\
             echo 'Reload rejected; current servers retained: x' >&2",
        );
        let (process, events) = start(&spec(&dir, &script));
        process.wait().expect("wait works");
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [
                line("Servers ready"),
                line("Reload deferred until network recovery: x"),
                line("not Servers ready"),
                line("Servers ready"),
                Event::Settled(7),
                line("Reload rejected; current servers retained: x"),
                Event::Settled(7),
                not_ready(),
                Event::Exited(7),
            ]
        );
    }

    // B8: a missing binary is a spawn error naming the path.
    #[test]
    fn b8_spawn_reports_a_missing_binary() {
        let dir = TestDir::new("process");
        let missing = dir.path().join("missing");
        let spec = spec(&dir, &missing);
        let error = ShoesProcess::spawn(&spec, Secret::new(SECRET), 7, TestHost::new().0)
            .expect_err("nothing to run");
        assert!(error.to_string().contains("missing"));
    }

    // B10, B11: reload delivers SIGHUP and the process keeps running;
    // shutdown delivers SIGTERM, waits and reaps.
    #[test]
    fn b10_b11_reload_then_shutdown() {
        let dir = TestDir::new("process");
        let script = dir.script("shoes", DAEMON);
        let (mut process, events) = start(&spec(&dir, &script));
        let pid = process.id();
        assert_eq!(events.recv().expect("first line"), line("ready"));
        process.reload().expect("SIGHUP is sent");
        assert_eq!(events.recv().expect("second line"), line("reloaded"));
        let status = process.shutdown().expect("shutdown works");
        assert_eq!(status.code(), Some(0));
        assert_reaped(pid);
    }

    // B11: a shoes that ignores SIGTERM is killed, and what it left running is
    // not waited for. Without the SIGKILL the stop takes as long as the
    // stand-in lives and ends with status 0: red.
    #[test]
    fn b11_a_shoes_that_stays_is_killed() {
        let dir = TestDir::new("process");
        let script = dir.script("shoes", "trap '' TERM; sleep 30 & echo ready; wait; exit 0");
        let (process, events) = start(&spec(&dir, &script));
        let pid = process.id();
        assert_eq!(events.recv().expect("first line"), line("ready"));
        let status = process.shutdown().expect("shutdown works");
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        assert_reaped(pid);
        assert!(
            events.try_iter().all(|e| e != Event::Exited(7)),
            "the output was waited for"
        );
    }

    // B12: an exit nobody asked for is visible to wait with its cause.
    #[test]
    fn b12_wait_reports_a_crash() {
        let dir = TestDir::new("process");
        let script = dir.script("shoes", "kill -KILL $$");
        let (process, _events) = start(&spec(&dir, &script));
        let status = process.wait().expect("wait works");
        assert_eq!(status.signal(), Some(libc::SIGKILL));
    }

    // B11: dropping the owner without wait stops the process.
    #[test]
    fn b11_drop_terminates_the_process() {
        let dir = TestDir::new("process");
        let script = dir.script("shoes", DAEMON);
        let (process, events) = start(&spec(&dir, &script));
        assert_eq!(events.recv().expect("first line"), line("ready"));
        drop(process);
        assert_eq!(events.recv().expect("the report"), not_ready());
        assert_eq!(events.recv().expect("the exit"), Event::Exited(7));
    }
}
