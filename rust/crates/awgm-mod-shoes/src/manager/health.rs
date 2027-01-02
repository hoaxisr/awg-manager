//! What shoes says does not work while it serves (B102).

use super::*;
use crate::config::{DNS_GROUP, JUDGE_GROUP};
use crate::health::watch;
use crate::snapshot::SilentDns;

impl Manager {
    /// Follows it for as long as shoes serves.
    pub(super) fn follow_health(&mut self) {
        self.health_watch.again = true;
        self.open_health();
    }

    fn open_health(&mut self) {
        let Some((config, _)) = &self.wanted else {
            return;
        };
        let opened = self.health_watch.open(|number| {
            let tx = self.host.tx.clone();
            watch(Arc::new(Client::new(&config.controller)), move |told| {
                let _ = tx.send(Msg::Health { watch: number, told });
            })
        });
        if let Err(e) = opened {
            log::warn(format_args!("the health of shoes is not followed: {e}"));
        }
    }

    /// Of a shoes that is gone nothing holds.
    pub(super) fn unfollow_health(&mut self) {
        self.health_watch.close();
        self.health = Health::default();
    }

    pub(super) fn health_told(&mut self, watch: u64, told: Result<Health, ControllerError>) {
        if !self.health_watch.is(watch) {
            return;
        }
        match told {
            Ok(health) => {
                // Not for the same: see `lists_told`.
                self.health_watch.again |= self.health != health;
                self.health = health;
            }
            Err(e) => {
                log::warn(format_args!("the health of shoes was lost: {e}"));
                if self.health_watch.lost() {
                    self.open_health();
                }
                // Nobody would say when it is over.
                if !self.health_watch.is_open() {
                    self.health = Health::default();
                }
            }
        }
    }

    /// Of the groups the module wrote.
    pub(super) fn silent_dns(&self) -> Vec<SilentDns> {
        let silent = |group: &str, servers| {
            let failing = self.health.dns.iter().find(|f| f.name == group)?;
            Some(SilentDns { servers, cause: failing.error.clone() })
        };
        [silent(DNS_GROUP, "model"), silent(JUDGE_GROUP, "router")].into_iter().flatten().collect()
    }

    pub(super) fn not_kept(&self) -> Option<Problem> {
        self.health.rule_cache.first().map(|f| Problem {
            code: "notSaved",
            message: format!("the rule list {} was not kept on disk: {}", f.name, f.error),
            // The name the module wrote is a tag.
            list: Some(f.name.clone()),
        })
    }
}
