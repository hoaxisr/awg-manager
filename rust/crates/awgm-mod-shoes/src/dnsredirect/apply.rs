//! The rules and the sockets they lead to, together (B92, B94, B95, B98): a rule
//! never leads to a socket that is not open.

use std::collections::BTreeSet;
use std::fs;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::PathBuf;

use awgm_proto::{hookfile, log};
use tokio::runtime::Handle;

use super::netfilter::{Failure, Netfilter, nothing_known};
use super::plan::{Ports, changes, setup};
use super::script::{FILE, file};
use crate::dnsproxy::serve::{Old, Proxy, Shoes};

/// Why there are no rules while shoes serves with Fake DNS, or what is wrong with
/// those that stand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    NoIptables,
    NoAddresses,
    /// shoes takes longer to start than a query waits.
    SlowStart,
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
    /// This process has put it there, or tried to.
    laid: bool,
    /// It was said that without `iptables` nobody knows what an earlier run left.
    said: bool,
    /// The rules are to go and were refused; with what is wrong once they are gone.
    leaving: Option<Option<Trouble>>,
    /// What the rules of before lead to, until they are known to be gone.
    old: Vec<Old>,
    trouble: Option<Trouble>,
}

impl Redirect {
    /// `on_unserved` is that of [`Proxy::new`], and what it hears is for
    /// [`Self::unserved`].
    pub fn new(
        rt: Handle,
        run_dir: PathBuf,
        netfilter: Netfilter,
        on_unserved: impl Fn(Shoes) + Send + Sync + 'static,
    ) -> Self {
        Self {
            proxy: Proxy::new(rt, run_dir.clone(), on_unserved),
            netfilter,
            run_dir,
            told: Shoes::Starting(0),
            stands: None,
            // Of an earlier run, which nobody serves.
            dirty: true,
            laid: false,
            said: false,
            leaving: None,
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

    /// Where the router itself asks: the rules do not take what it sends.
    pub fn address(&self) -> Option<SocketAddrV4> {
        let (address, port) = self.stands.as_ref()?.first_key_value()?;
        Some(SocketAddrV4::new(*address, *port))
    }

    pub fn trouble(&self) -> Option<&Trouble> {
        self.trouble.as_ref()
    }

    /// Rules are known to be in the table, or were refused to go. What an earlier
    /// run left cannot be known without `iptables`.
    pub fn may_stand(&self) -> bool {
        self.laid || self.leaving.is_some()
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
            let _ = self.leave(Some(Trouble::NoAddresses)).await;
            return;
        }
        if self.netfilter.is_missing() {
            if self.leaving.is_none() || !self.laid {
                self.trouble = Some(Trouble::NoIptables);
            }
            return;
        }
        let (ports, old) = match self.proxy.listen(addresses) {
            Ok(listening) => listening,
            Err(e) => return self.fail(format!("no socket for DNS: {e}")),
        };
        // Ahead of the rules: a reset right after them finds it there, and without
        // the file it does nothing. It is looked at with rules that stay too, and so
        // ends whatever was wrong.
        let hooked = self.netfilter.hook(&self.run_dir);
        if self.stands.as_ref() != Some(&ports) {
            self.old.push(old);
            if let Err(e) = self.write(&ports).await {
                // The rules of before go too, and the sockets of both stay until then.
                let _ = self.leave(Some(Trouble::Failed(e))).await;
                return;
            }
            self.stands = Some(ports);
            self.leaving = None;
            self.old.clear();
        }
        // Without the hook the rules stand until the firmware resets the table.
        match hooked {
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
        self.laid = true;
        if let Some(was) = &self.stands {
            match self.netfilter.apply(&changes(was, ports)).await {
                Ok(()) => return Ok(()),
                Err(e @ Failure::Silent(_)) => return Err(e.text()),
                Err(_) => {}
            }
        }
        // The chain is not there, or not any more: the firmware has just reset it.
        self.netfilter.set_up(&setup(ports)).await
    }

    /// Takes the rules off, those of an earlier run too: the router answers. The
    /// sockets stay open until [`Self::close`], for the queries that wait.
    pub async fn clear(&mut self) -> Result<(), String> {
        self.leave(None).await
    }

    /// Goes on with a removal that was refused, or that had no `iptables`.
    pub async fn retry(&mut self) {
        let why = match &self.leaving {
            Some(why) => why.clone(),
            None if self.dirty && !self.laid && !self.netfilter.is_missing() => self.trouble.clone(),
            None => return,
        };
        if self.leave(why).await.is_ok() && self.told == Shoes::Stopped {
            self.close();
        }
    }

    /// A query had no answer at this word. While shoes starts, the router answers
    /// until it is ready; said of another run, or of one that is ready by now, it is
    /// nothing. Rules that were to go are tried again; when they stay, the next query
    /// without an answer is told of too: no other event may come.
    pub async fn unserved(&mut self, word: Shoes) {
        if self.leaving.is_some() {
            self.retry().await;
        } else if word == self.told && matches!(word, Shoes::Starting(_)) {
            let _ = self.leave(Some(Trouble::SlowStart)).await;
        }
        if self.leaving.is_some() {
            self.proxy.tell(self.told);
        }
    }

    /// `why`: what is wrong when the rules are gone.
    async fn leave(&mut self, why: Option<Trouble>) -> Result<(), String> {
        if self.dirty {
            let path = self.run_dir.join(FILE);
            // The file first: the hook sets again what it finds there.
            let forgotten = hookfile::remove(&path).map_err(|e| format!("{}: {e}", path.display()));
            // What an earlier run left needs `iptables` to be known of, and is looked for
            // when there is one. What this one set is there without it as well.
            let unknown = !self.laid && self.netfilter.is_missing();
            if unknown && !std::mem::replace(&mut self.said, true) {
                nothing_known();
            }
            let cleared = if unknown { Ok(()) } else { self.netfilter.clear().await };
            self.stands = None;
            if let Err(e) = cleared.and(forgotten) {
                let stay = format!("the DNS rules stay on the router: {e}");
                self.fail(match &why {
                    Some(Trouble::Failed(first)) => format!("{first}; {stay}"),
                    _ => stay.clone(),
                });
                self.leaving = Some(why);
                return Err(stay);
            }
            self.dirty = unknown;
            self.laid = false;
            self.old.clear();
        }
        self.leaving = None;
        match why {
            Some(Trouble::Failed(e)) => self.fail(e),
            why => self.trouble = why,
        }
        Ok(())
    }

    /// Closes the sockets, unless rules may lead there.
    pub fn close(&mut self) {
        if !self.may_stand() {
            let _ = self.proxy.listen(&BTreeSet::new());
        }
    }

    pub fn unhook(&self) -> std::io::Result<()> {
        self.netfilter.unhook()
    }
}
