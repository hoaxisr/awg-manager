//! A shoes that may be started, and its check of a configuration.

use std::collections::VecDeque;
use std::error::Error;
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use awgm_proto::child::{for_each_line, redacted};

use super::*;

/// Lines of a rejected check kept for the user.
pub(super) const DIAGNOSTIC_LINES: usize = 20;

/// A shoes binary that was found usable, with its configuration file.
///
/// The fields are private: the value comes only from
/// [`LaunchSpec::authorize`], which looks at the detected state.
#[derive(Debug, Clone)]
pub struct LaunchSpec {
    pub(super) executable: PathBuf,
    pub(super) config: ConfigFile,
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
            diagnostic.push_back(redacted(line, secret.expose()));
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
