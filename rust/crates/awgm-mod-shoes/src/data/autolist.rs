//! The rule whose condition is the list of the component «Автосписок» (B107).

use super::*;
use crate::config::domain;

/// So many sites the neighbour may give (its own limit too).
pub const AUTOLIST_LIMIT: usize = 2000;

/// Stands in the rule for a list without sites: the rule keeps its place, and
/// does not take every destination. A reserved name that no client asks for.
const PLACEHOLDER: &str = "awgm-autolist.invalid";

/// The answer of the neighbour. What else it says is for others.
#[derive(Deserialize)]
pub(crate) struct Sites {
    domains: Vec<String>,
}

impl Sites {
    /// The domains shoes can take, each with everything below it, and how many
    /// entries are none; `Err` with their number when there are too many.
    pub(crate) fn checked(self) -> Result<(BTreeSet<String>, usize), usize> {
        let given = self.domains.len();
        if given > AUTOLIST_LIMIT {
            return Err(given);
        }
        // One label would take a whole zone, as `com`; an address is no domain.
        let site = |name: &String| {
            domain(name).filter(|name| name.contains('.') && name.parse::<IpAddr>().is_err())
        };
        let sites: Vec<String> = self.domains.iter().filter_map(site).collect();
        let none = given - sites.len();
        Ok((sites.into_iter().collect(), none))
    }
}

/// What of the data file goes into a configuration beside the model, and the
/// port of the entry for checks.
pub struct Beside<'a> {
    pub proxies: &'a [ProxyModel],
    /// [`Data::autolist`].
    pub autolist: &'a BTreeSet<String>,
    pub check_port: u16,
}

impl Model {
    /// The one rule by the autolist, with its number.
    pub fn autolist_rule(&self) -> Option<(usize, &RuleModel)> {
        self.rules.iter().enumerate().find(|(_, rule)| rule.autolist)
    }

    /// Where the sites of the autolist go through: a rule that sends them direct
    /// or blocks them has no way out to speak of.
    pub fn autolist_exit(&self) -> Option<&TargetModel> {
        let (_, rule) = self.autolist_rule()?;
        (!matches!(rule.target, TargetModel::Direct | TargetModel::Block)).then_some(&rule.target)
    }

    pub(super) fn check_autolist(&self) -> Result<(), Invalid> {
        let mut by = self.rules.iter().enumerate().filter(|(_, rule)| rule.autolist);
        let (Some((first, _)), Some((second, _))) = (by.next(), by.next()) else {
            return Ok(());
        };
        let message = format!("rule {first} has the autolist already, and only one rule can");
        Err(Invalid::at(format!("rules[{second}].autolist"), message))
    }
}

impl RuleModel {
    /// The rule by the autolist and nothing else.
    pub fn by_autolist(target: TargetModel) -> RuleModel {
        RuleModel {
            title: None,
            sources: Vec::new(),
            domains: Vec::new(),
            domain_suffixes: Vec::new(),
            ip_cidrs: Vec::new(),
            rule_sets: Vec::new(),
            autolist: true,
            quic: false,
            target,
        }
    }

    /// The written suffixes, and the sites of the autolist in a rule by it.
    pub(super) fn suffixes(&self, autolist: &BTreeSet<String>) -> Vec<String> {
        let mut all = self.domain_suffixes.clone();
        if self.autolist {
            all.extend(autolist.iter().cloned());
            if autolist.is_empty() {
                all.push(PLACEHOLDER.to_owned());
            }
        }
        all
    }

    /// No condition on the destination: the rule takes any.
    pub fn takes_any_destination(&self) -> bool {
        self.domains.is_empty()
            && self.domain_suffixes.is_empty()
            && self.ip_cidrs.is_empty()
            && self.rule_sets.is_empty()
            && !self.autolist
    }
}
