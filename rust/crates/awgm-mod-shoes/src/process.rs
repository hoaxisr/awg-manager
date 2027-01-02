use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitStatus};
use std::sync::Arc;
use std::thread;

use awgm_proto::child::{Process, ProcessError};
use awgm_proto::spawn::SpawnError;

use crate::config::Secret;
use crate::engine::EngineInfo;

mod config_file;
mod launch;
mod words;

pub use config_file::ConfigFile;
pub use launch::{CheckError, LaunchSpec};
pub use words::{last_words, rejection};
#[cfg(test)]
use launch::{DIAGNOSTIC_LINES, LaunchRefused};

/// The line of shoes (`src/process.rs`) once it serves, after the start and
/// after each reload that was applied.
const SERVING: &str = "Servers ready";

/// How shoes begins the line of a reload it refused.
const REJECTED: &str = "Reload rejected;";

/// The two lines of shoes after which its reload status is final: it serves, or
/// it refused the file it was told to read.
fn ends_a_reload(line: &str) -> bool {
    line == SERVING || line.starts_with(REJECTED)
}

/// What a running shoes tells its owner. Both calls come from the thread that
/// reads the process output, so they must not call back into the process.
pub trait Host: Send + Sync + 'static {
    /// One line of output as `<level> shoes: <text>`, without a line break: the
    /// form the core's journal expects on the module's stderr. The level is the
    /// one shoes says (B104).
    fn log(&self, line: &str);

    /// The process with this run number finished starting, as it said on
    /// `--ready-fd`, or reloading: it printed the line that ends a reload.
    fn settled(&self, run: u64);

    /// The process with this run number closed its output, which it does by
    /// exiting. Called once per run, after its last line, whether or not the
    /// exit was asked for.
    fn exited(&self, run: u64);
}

/// Owner of a running shoes process: a [`Process`] with what shoes alone has,
/// `--ready-fd` and the reload.
#[must_use = "shoes must be reaped with wait or shutdown"]
#[derive(Debug)]
pub struct ShoesProcess(Process);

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
        let (mut ready, writer) = io::pipe().map_err(failed)?;
        let fd = writer.as_raw_fd();
        let mut command = Command::new(&spec.executable);
        command
            .arg("--no-reload")
            .arg("--ready-fd")
            .arg(fd.to_string())
            .arg(spec.config.path());
        // SAFETY: between fork and exec only fcntl runs, which is
        // async-signal-safe. It clears close-on-exec in the child alone.
        unsafe {
            command.pre_exec(move || match libc::fcntl(fd, libc::F_SETFD, 0) {
                -1 => Err(io::Error::last_os_error()),
                _ => Ok(()),
            });
        }
        // It ends with the pipe, so with `writer` when shoes does not start.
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
        let told = Arc::clone(&host);
        // The first such line belongs to the start, which the descriptor
        // reports.
        let mut serving = false;
        let mut words = words::Words::default();
        let process = Process::spawn(
            "shoes",
            command,
            secret.expose().to_owned(),
            move |line| {
                let text = line.to_string();
                if !words::of_a_check(&text) {
                    told.log(&format!("{} shoes: {text}", words.level(&text)));
                }
                if !serving && line.is(|raw| raw == SERVING) {
                    serving = true;
                } else if line.is(ends_a_reload) {
                    told.settled(run);
                }
            },
            move || {
                if !report.join().unwrap_or(false) {
                    host.log("W shoes ended without saying that it was ready");
                }
                host.exited(run);
            },
        )?;
        // The reader sees EOF when shoes closes its own copy.
        drop(writer);
        Ok(Self(process))
    }

    pub fn id(&self) -> u32 {
        self.0.id()
    }

    /// Asks shoes to re-read its configuration file (SIGHUP).
    ///
    /// shoes prepares the new configuration beside the running one and keeps
    /// the old one when the new is refused; it does not report the outcome to
    /// the sender. Run [`LaunchSpec::check`] on the file first.
    pub fn reload(&mut self) -> Result<(), ProcessError> {
        self.0.signal(libc::SIGHUP)
    }

    /// Blocks until shoes exits, reaps it and delivers the rest of its output.
    pub fn wait(self) -> Result<ExitStatus, ProcessError> {
        self.0.wait()
    }

    /// Sends SIGTERM and waits, and kills a shoes that does not leave in time.
    /// shoes exits with status 0 on SIGTERM.
    pub fn shutdown(self) -> Result<ExitStatus, ProcessError> {
        self.0.shutdown()
    }
}

#[cfg(test)]
mod tests;
