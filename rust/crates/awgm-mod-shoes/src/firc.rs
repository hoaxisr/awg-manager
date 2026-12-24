//! `fircd --release` (B55): the only thing the module asks of FIRC.

use std::io;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::thread;

use crate::lines::for_each_line;
use crate::log;

/// Where FIRC is installed.
#[derive(Debug, Clone)]
pub struct Firc {
    pub program: PathBuf,
    pub config: PathBuf,
}

impl Default for Firc {
    fn default() -> Firc {
        Firc {
            program: "/opt/bin/fircd".into(),
            config: "/opt/etc/firc/firc.conf".into(),
        }
    }
}

impl Firc {
    /// Starts `fircd --config <config> --release`; `ended` gets its exit from
    /// another thread. `Ok(false)`: there is no `fircd`, nothing was started.
    ///
    /// Nothing waits for it here and nothing stops it. A module that ends
    /// meanwhile leaves it to the core, which kills the process group
    /// (`MODULES.md` §4); the command can be run again.
    pub fn release(
        &self,
        ended: impl FnOnce(io::Result<ExitStatus>) + Send + 'static,
    ) -> io::Result<bool> {
        if !self.program.try_exists()? {
            return Ok(false);
        }
        let (output, stdout) = io::pipe()?;
        let stderr = stdout.try_clone()?;
        let mut child = Command::new(&self.program)
            .arg("--config")
            .arg(&self.config)
            .arg("--release")
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .spawn()?;
        // Its own thread: something fircd started may hold the pipe longer
        // than fircd lives.
        thread::Builder::new()
            .name("fircd-log".to_owned())
            .spawn(move || {
                let _ = for_each_line(output, |line| log::info(format!("fircd: {line}")));
            })?;
        thread::Builder::new()
            .name("fircd-wait".to_owned())
            .spawn(move || ended(child.wait()))?;
        Ok(true)
    }
}
