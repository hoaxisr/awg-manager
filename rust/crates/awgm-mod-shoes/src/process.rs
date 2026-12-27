use std::error::Error;
use std::fmt;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use awgm_proto::spawn::SpawnError;

use crate::config::Secret;
use crate::engine::EngineInfo;
use crate::lines::for_each_line;

mod config_file;
mod launch;

pub use config_file::ConfigFile;
pub use launch::{CheckError, LaunchSpec};
#[cfg(test)]
use launch::{DIAGNOSTIC_LINES, LaunchRefused};

/// How long shoes has after SIGTERM before SIGKILL. Below the 5 s the core
/// gives the module and its group (`MODULES.md` §4).
const STOP_GRACE: Duration = Duration::from_secs(3);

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
mod tests;
