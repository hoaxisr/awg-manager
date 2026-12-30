//! The router's DNS address follows shoes and the addresses of the router (B92,
//! B94, B95), and what the state says of it (B98).

use super::*;
use crate::dnsproxy::serve::Shoes;
use crate::dnsredirect::{Netfilter, Redirect, Trouble, plan};
use crate::snapshot::DnsRedirect;

pub(super) struct Dns {
    pub(super) redirect: Redirect,
    /// The right is ours, as last read.
    pub(super) held: bool,
    /// There is a reason to look at the addresses: shoes is ready anew, an
    /// interface changed, or the user enables.
    due: bool,
    /// The core did not give them: the next reason to converge looks again.
    unread: bool,
}

impl Dns {
    pub(super) fn new(rt: Handle, run_dir: PathBuf, netfilter: Netfilter) -> Dns {
        Dns { redirect: Redirect::new(rt, run_dir, netfilter), held: false, due: false, unread: false }
    }

    pub(super) fn look_again(&mut self) {
        self.due = true;
    }

    pub(super) fn converged(&mut self) {
        self.due |= std::mem::take(&mut self.unread);
    }
}

impl Manager {
    /// What an earlier run left goes before anything else (B94).
    pub(super) fn drop_old_dns(&mut self) {
        // Why it did not is said by the redirect.
        let _ = self.clear_dns();
    }

    pub(super) fn clear_dns(&mut self) -> Result<(), String> {
        self.rt.clone().block_on(self.dns.redirect.clear())
    }

    /// What shoes is after a message: not running or without Fake DNS there are
    /// no rules, on its way the queries wait and the rules stay, ready the rules
    /// follow the addresses.
    pub(super) fn follow_dns(&mut self) {
        let fake = self.serves_fake_dns();
        if !fake {
            // Once: what the kernel refuses is not tried again by itself.
            if self.dns.redirect.told() != Shoes::Stopped {
                let _ = self.clear_dns();
                self.dns.redirect.tell(Shoes::Stopped);
            }
            return;
        }
        if self.starting {
            self.dns.redirect.tell(Shoes::Starting);
            return;
        }
        self.dns.due |= self.dns.redirect.tell(Shoes::Ready);
        // A disable that did not complete is not undone by an event.
        if self.disable_incomplete || !std::mem::take(&mut self.dns.due) {
            return;
        }
        match self.block(self.core.ndms_interfaces(false)) {
            Ok(ifaces) => {
                let addresses = plan::addresses(&ifaces);
                self.rt.clone().block_on(self.dns.redirect.set(&addresses));
            }
            Err(e) => {
                self.dns.unread = true;
                let why = format!("the addresses of the router were not read: {e}");
                if self.dns.redirect.addresses().is_empty() {
                    self.dns.redirect.fail(why);
                } else {
                    log::warn(why);
                }
            }
        }
    }

    /// shoes runs, or is on its way, with Fake DNS.
    fn serves_fake_dns(&self) -> bool {
        let runs = self.supervisor.as_ref().and_then(Supervisor::accepted);
        runs.is_some_and(|config| config.dns.fake_ip.is_some())
    }

    pub(super) fn dns_shown(&self) -> DnsRedirect {
        let addresses = self.dns.redirect.addresses();
        let running = self.supervisor.as_ref().is_some_and(|s| s.id().is_some());
        let (reason, message) = match self.dns.redirect.trouble() {
            Some(Trouble::Failed(why)) => (Some("failed"), Some(why.clone())),
            _ if !addresses.is_empty() => (None, None),
            _ if !self.dns.held => (Some("off"), None),
            _ if !running || self.starting => (Some("not_running"), None),
            _ if !self.serves_fake_dns() => (Some("no_fake_dns"), None),
            Some(Trouble::NoIptables) => (Some("no_iptables"), None),
            _ => (Some("no_addresses"), None),
        };
        DnsRedirect { active: !addresses.is_empty(), addresses, reason, message, ipv6: false }
    }
}
