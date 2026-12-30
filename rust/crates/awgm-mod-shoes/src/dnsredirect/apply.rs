//! The rules and the sockets they lead to, together (B92, B94, B95, B98): a rule
//! never leads to a socket that is not open.

use std::collections::BTreeSet;
use std::fs;
use std::net::Ipv4Addr;
use std::path::PathBuf;

use awgm_proto::{hookfile, log};
use tokio::runtime::Handle;

use super::netfilter::Netfilter;
use super::plan::{Ports, changes, setup};
use super::script::{FILE, file};
use crate::dnsproxy::serve::{Old, Proxy, Shoes};

/// Why there are no rules while shoes serves with Fake DNS, or what is wrong with
/// those that stand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    NoIptables,
    NoAddresses,
    /// What refused, the line of `iptables` for one.
    Failed(String),
}

pub struct Redirect {
    netfilter: Netfilter,
    run_dir: PathBuf,
    proxy: Proxy,
    told: Shoes,
    /// What the chain has, once all of it was taken.
    stands: Option<Ports>,
    /// The table can have something of ours.
    dirty: bool,
    /// What the rules of before lead to, until they are known to be gone.
    old: Vec<Old>,
    trouble: Option<Trouble>,
}

impl Redirect {
    pub fn new(rt: Handle, run_dir: PathBuf, netfilter: Netfilter) -> Self {
        Self {
            proxy: Proxy::new(rt, run_dir.clone()),
            netfilter,
            run_dir,
            told: Shoes::Starting,
            stands: None,
            // Of an earlier run, which nobody serves.
            dirty: true,
            old: Vec::new(),
            trouble: None,
        }
    }

    pub fn is_missing_iptables(&self) -> bool {
        self.netfilter.is_missing()
    }

    /// The addresses whose queries come here.
    pub fn addresses(&self) -> Vec<Ipv4Addr> {
        self.stands.iter().flat_map(|ports| ports.keys().copied()).collect()
    }

    pub fn trouble(&self) -> Option<&Trouble> {
        self.trouble.as_ref()
    }

    /// Something of ours can be in the table.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Whether this is news. The waiting queries are told no more than that.
    pub fn tell(&mut self, shoes: Shoes) -> bool {
        let news = std::mem::replace(&mut self.told, shoes) != shoes;
        if news {
            self.proxy.tell(shoes);
        }
        news
    }

    pub fn told(&self) -> Shoes {
        self.told
    }

    pub fn fail(&mut self, why: String) {
        let trouble = Some(Trouble::Failed(why));
        if self.trouble != trouble
            && let Some(Trouble::Failed(why)) = &trouble
        {
            log::warn(format_args!("DNS is not redirected as it should be: {why}"));
        }
        self.trouble = trouble;
    }

    /// Leads these addresses here, and no other (B92, B95). When the kernel
    /// refuses a rule, all of them go and the router answers.
    pub async fn set(&mut self, addresses: &BTreeSet<Ipv4Addr>) {
        if addresses.is_empty() {
            if self.clear().await.is_ok() {
                self.trouble = Some(Trouble::NoAddresses);
            }
            return;
        }
        if self.netfilter.is_missing() {
            self.trouble = Some(Trouble::NoIptables);
            return;
        }
        let (ports, old) = match self.proxy.listen(addresses) {
            Ok(listening) => listening,
            Err(e) => return self.fail(format!("no socket for DNS: {e}")),
        };
        if self.stands.as_ref() != Some(&ports) {
            self.old.push(old);
            if let Err(e) = self.write(&ports).await {
                // The rules of before go too, and the sockets of both stay until then.
                let _ = self.clear().await;
                return self.fail(e);
            }
            self.stands = Some(ports);
            self.old.clear();
        }
        // Without the hook the rules stand until the firmware resets the table. It
        // is looked at with rules that stay too, and so ends whatever was wrong.
        match self.netfilter.hook(&self.run_dir) {
            Ok(()) => self.trouble = None,
            Err(e) => self.fail(e),
        }
    }

    /// The file before the table: the hook then finds there what is to come
    /// ([`super::script::script`]).
    async fn write(&mut self, ports: &Ports) -> Result<(), String> {
        let path = self.run_dir.join(FILE);
        let next = path.with_extension("next");
        fs::write(&next, file(std::process::id(), ports))
            .and_then(|()| fs::rename(&next, &path))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        self.dirty = true;
        if let Some(was) = &self.stands
            && self.netfilter.apply(changes(was, ports)).await.is_ok()
        {
            return Ok(());
        }
        // The chain is not there, or not any more: the firmware has just reset it.
        self.netfilter.apply(setup(ports)).await
    }

    /// Takes the rules off, those of an earlier run too: the router answers. The
    /// sockets stay open until [`Self::close`], for the queries that wait.
    pub async fn clear(&mut self) -> Result<(), String> {
        if self.dirty {
            let path = self.run_dir.join(FILE);
            // The file first: the hook sets again what it finds there.
            let forgotten = hookfile::remove(&path).map_err(|e| format!("{}: {e}", path.display()));
            let cleared = self.netfilter.clear().await;
            self.stands = None;
            if let Err(e) = cleared.and(forgotten) {
                self.fail(e.clone());
                return Err(e);
            }
            self.dirty = false;
            self.old.clear();
        }
        self.trouble = None;
        Ok(())
    }

    /// Closes the sockets, unless rules may lead there.
    pub fn close(&mut self) {
        if !self.dirty {
            let _ = self.proxy.listen(&BTreeSet::new());
        }
    }

    pub fn unhook(&self) -> std::io::Result<()> {
        self.netfilter.unhook()
    }
}
