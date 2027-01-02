//! The port of the entry for checks, and what other modules are told of shoes
//! (B107).

use std::net::{Ipv4Addr, TcpListener};

use super::*;
use crate::shared::entry::{Entry, Exit as Way};

/// The port of the entry unless another program has it.
pub(crate) const CHECK_PORT: u16 = 41_080;

/// The port `wanted`, or a free one when it is taken. shoes refuses a whole
/// configuration for one port it cannot have, and every change of the rules with it.
pub(crate) fn free_port(wanted: u16) -> u16 {
    let open = |port| TcpListener::bind((Ipv4Addr::LOCALHOST, port)).and_then(|at| at.local_addr());
    open(wanted).or_else(|_| open(0)).map_or(wanted, |at| at.port())
}

impl Manager {
    /// Looks for another port only while shoes does not have this one.
    pub(super) fn choose_check_port(&mut self) {
        let has = |s: &Supervisor<ToManager>| {
            s.waits() || s.accepted().and_then(|runs| runs.check.as_ref()).is_some_and(|check| check.port == self.check_port)
        };
        if !self.supervisor.as_ref().is_some_and(has) {
            self.check_port = free_port(self.check_port);
        }
    }

    /// Of the configuration shoes runs.
    pub(super) fn entry(&self, serving: bool) -> Entry {
        if !serving {
            return Entry::default();
        }
        let check = self.supervisor.as_ref().and_then(Supervisor::accepted).and_then(|runs| runs.check.as_ref());
        let (fake_ips, exit) = self.with_model(|model| {
            (model.fake_ip.written(), model.autolist_exit().and_then(|exit| self.exit_title(model, exit)))
        });
        // Both or neither: an exit that cannot be tried is nothing to choose.
        let (exit, check_port) = exit.zip(check).map(|(title, check)| (Way { title }, check.port)).unzip();
        Entry { serving, fake_ips, dns: self.dns.redirect.address(), exit, check_port }
    }

    /// What the person calls it; a tunnel that is gone has its id only.
    fn exit_title(&self, model: &Model, exit: &TargetModel) -> Option<String> {
        if let Some(member) = exit.member() {
            return Some(match member {
                Member::Proxy(id) => self.store.get().proxies.iter().find(|p| p.id == id).map_or(id, |p| p.title.clone()),
                member => {
                    let name = member.exit().and_then(|exit| self.names.get(&exit).cloned());
                    name.unwrap_or_else(|| member.to_string())
                }
            });
        }
        let TargetModel::Group(tag) = exit else { return None };
        model.group_title(tag).map(str::to_owned)
    }

    /// Tells those who read it of a change.
    pub(super) fn tell_entry(&self) {
        let shared = crate::shared::entry::ENTRY.to_owned();
        if let Err(e) = self.block(self.core.publish(&Publish::Shared { shared })) {
            log::warn(format_args!("the change of the exit was not published: {e}"));
        }
    }
}
