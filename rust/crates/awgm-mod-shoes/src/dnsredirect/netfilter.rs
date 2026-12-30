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

/// For a removal that nobody tries again. The core gives `release` and `uninstall`
/// 60 s (`MODULES.md` §4, §9).
const LAST: Duration = Duration::from_secs(50);

/// Where netfilter is on the router.
#[derive(Debug, Clone)]
pub struct Netfilter {
    pub iptables: PathBuf,
    /// The hooks of the firmware for a reset of netfilter.
    pub hooks: PathBuf,
    /// For one call.
    pub patience: Duration,
}

impl Default for Netfilter {
    fn default() -> Self {
        Self { iptables: "/opt/sbin/iptables".into(), hooks: "/opt/etc/ndm/netfilter.d".into(), patience: PATIENCE }
    }
}

/// `iptables` did not do a line; the text names the line.
pub enum Failure {
    /// Exit code 1: there is no such rule or chain, or there is one already.
    Refused(String),
    /// No answer in time.
    Silent(String),
    Other(String),
}

impl Failure {
    pub fn text(self) -> String {
        match self {
            Self::Refused(text) | Self::Silent(text) | Self::Other(text) => text,
        }
    }
}

/// Said of an earlier run, whose rules nobody can look for.
pub fn nothing_known() {
    log::warn("there is no iptables: DNS rules, if any were left, stay until the router starts anew");
}

/// Once more when it fails: the firmware resets the table and the hook runs its
/// lines whenever they like, in the middle of ours too, and the kernel can be busy.
/// What did not answer is not waited for again.
async fn twice(work: impl AsyncFn() -> Result<(), Failure>) -> Result<(), String> {
    let done = match work().await {
        Err(Failure::Refused(_) | Failure::Other(_)) => work().await,
        done => done,
    };
    done.map_err(Failure::text)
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
        let out = timeout(self.patience, command.output())
            .await
            .map_err(|_| Failure::Silent(format!("iptables {line}: no answer in {} s", self.patience.as_secs())))?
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
    pub async fn apply(&self, lines: &[String]) -> Result<(), Failure> {
        for line in lines {
            let (makes, deletes) = (line.starts_with("-N "), line.starts_with("-D "));
            loop {
                match self.run(line).await {
                    Ok(_) if deletes => {}
                    Err(Failure::Refused(_)) if deletes || makes => break,
                    Ok(_) => break,
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }

    /// [`super::plan::setup`], whatever is there.
    pub async fn set_up(&self, lines: &[String]) -> Result<(), String> {
        twice(async || self.apply(lines).await).await
    }

    /// Removes the chain and every way into it, whoever left them. The table is
    /// read first, so that nothing is written when there is nothing.
    pub async fn clear(&self) -> Result<(), String> {
        twice(async || self.apply(&removal(&self.run("-S").await?)).await).await
    }

    /// [`Self::clear`] for `release` and `uninstall`: nobody comes after them.
    pub async fn clear_at_last(&self) -> Result<(), String> {
        if self.is_missing() {
            nothing_known();
            return Ok(());
        }
        let last = Self { patience: LAST, ..self.clone() };
        let late = |_| Err(format!("iptables: not done in {} s", LAST.as_secs()));
        timeout(LAST, last.clear()).await.unwrap_or_else(late)
    }

    /// Puts the hook there, unless it is as it should be.
    pub fn hook(&self, run_dir: &Path) -> Result<(), String> {
        let path = self.hooks.join(HOOK);
        let put = std::fs::read_to_string("/proc/self/comm")
            .and_then(|comm| hookfile::install(&path, script(run_dir, &comm).as_bytes(), log::warn));
        put.map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn unhook(&self) -> io::Result<()> {
        hookfile::remove(&self.hooks.join(HOOK))
    }
}
