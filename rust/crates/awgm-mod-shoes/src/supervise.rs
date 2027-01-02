use std::error::Error;
use std::fmt;
use std::io;
use std::process::ExitStatus;
use std::sync::Arc;

use awgm_proto::child::ProcessError;
use awgm_proto::spawn::SpawnError;
use sha2::{Digest, Sha256};

use crate::config::{Apply, ConfigError, EngineConfig, apply_kind, render};
use crate::controller::{Client, ControllerError, ReloadError, ReloadStatus};
use crate::process::{CheckError, ConfigFile, Host, LaunchSpec, ShoesProcess};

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
    Stop(ProcessError),
    /// shoes is stopped: the new process did not start.
    Spawn(SpawnError),
    /// The file is in place but shoes was not told; applying again retries.
    Signal(ProcessError),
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
    Wait(ProcessError),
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
    /// The same of the attempts to reload that are over.
    attempts: u64,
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

    /// The attempts to reload that were over in this run, by the last status that
    /// was read.
    pub fn attempts(&self) -> u64 {
        self.running.as_ref().map_or(0, |running| running.attempts)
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
        running.attempts = status.attempts;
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
    pub fn stop(&mut self) -> Result<Option<ExitStatus>, ProcessError> {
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
        // The earlier run, if any, has been waited for.
        self.spec.config().drop_sockets();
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
            attempts: 0,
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
    use crate::config::{Secret, tests::full};
    use crate::engine::{EngineInfo, MINIMUM_VERSION};
    use crate::testdir::{DAEMON, Event, TestHost};
    use std::fs;
    use std::path::PathBuf;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::os::unix::process::ExitStatusExt;
    use std::sync::mpsc::Receiver;

    mod apply;
    mod crash;
    mod harness;
    mod reload;
    mod sockets;

    use harness::*;
}
