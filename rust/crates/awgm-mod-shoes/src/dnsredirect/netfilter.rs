//! The table `nat`, through `iptables` (B92), and the hook of the firmware (B96).

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use awgm_proto::{hookfile, log};
use tokio::process::Command;
use tokio::time::timeout;

use super::plan::removal;
use super::script::{HOOK, script};

/// For one call, which waits for the lock of the tables. Longer than the
/// firmware holds it; a call that hangs must not hold the module.
const PATIENCE: Duration = Duration::from_secs(5);

/// Where netfilter is on the router.
#[derive(Debug, Clone)]
pub struct Netfilter {
    pub iptables: PathBuf,
    /// The hooks of the firmware for a reset of netfilter.
    pub hooks: PathBuf,
}

impl Default for Netfilter {
    fn default() -> Self {
        Self { iptables: "/opt/sbin/iptables".into(), hooks: "/opt/etc/ndm/netfilter.d".into() }
    }
}

/// `iptables` did not do a line; the text names the line.
enum Failure {
    /// Exit code 1: there is no such rule or chain, or there is one already.
    Refused(String),
    Other(String),
}

impl Failure {
    fn text(self) -> String {
        match self {
            Self::Refused(text) | Self::Other(text) => text,
        }
    }
}

impl Netfilter {
    pub fn is_missing(&self) -> bool {
        !self.iptables.exists()
    }

    /// One line of the table; the answer is what it printed.
    async fn run(&self, line: &str) -> Result<String, Failure> {
        let mut command = Command::new(&self.iptables);
        command.args(["-w", "-t", "nat"]).args(line.split(' ')).stdin(Stdio::null()).kill_on_drop(true);
        let failed = |why: String| Failure::Other(format!("iptables {line}: {why}"));
        let out = timeout(PATIENCE, command.output())
            .await
            .map_err(|_| failed(format!("no answer in {} s", PATIENCE.as_secs())))?
            .map_err(|e| failed(e.to_string()))?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let said = String::from_utf8_lossy(&out.stderr);
        let said = said.lines().next().unwrap_or("no reason given");
        Err(match out.status.code() {
            Some(1) => Failure::Refused(format!("iptables {line}: {said}")),
            _ => failed(format!("{}: {said}", out.status)),
        })
    }

    /// Runs the lines in turn. A chain to make can be there, and of a rule to
    /// delete every copy goes: the hook may have added one.
    pub async fn apply(&self, lines: Vec<String>) -> Result<(), String> {
        for line in lines {
            let (makes, deletes) = (line.starts_with("-N "), line.starts_with("-D "));
            loop {
                match self.run(&line).await {
                    Ok(_) if deletes => {}
                    Err(Failure::Refused(_)) if deletes || makes => break,
                    Ok(_) => break,
                    Err(e) => return Err(e.text()),
                }
            }
        }
        Ok(())
    }

    /// Removes the chain and every way into it, whoever left them. The table is
    /// read first, so that nothing is written when there is nothing.
    pub async fn clear(&self) -> Result<(), String> {
        if self.is_missing() {
            return Ok(());
        }
        let mut refused = None;
        // The hook can be in the middle of its lines: what one of them put in the
        // way of the first removal, the second one takes too.
        for _ in 0..2 {
            let lines = removal(&self.run("-S").await.map_err(Failure::text)?);
            if lines.is_empty() {
                return Ok(());
            }
            match self.apply(lines).await {
                Ok(()) => return Ok(()),
                Err(e) => refused = Some(e),
            }
        }
        Err(refused.expect("the last removal failed"))
    }

    /// Puts the hook there, unless it is as it should be.
    pub fn hook(&self, run_dir: &Path) -> Result<(), String> {
        let path = self.hooks.join(HOOK);
        let put = std::fs::read_to_string("/proc/self/comm")
            .and_then(|comm| hookfile::install(&path, script(run_dir, &comm).as_bytes(), |e| log::warn(e)));
        put.map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn unhook(&self) -> io::Result<()> {
        hookfile::remove(&self.hooks.join(HOOK))
    }
}
