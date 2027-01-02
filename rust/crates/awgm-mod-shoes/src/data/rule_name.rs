//! The names the page gives the rules (`ruleWords.ts`): a connection says of its
//! rule the same as the page does.

use awgm_proto::card::{Text, l10n};

use super::model::RuleModel;
use super::*;

/// So many sites, lists or addresses name a rule, as on the page.
const SHOWN: usize = 3;

impl Model {
    /// The names of the rules in their order, and after them that of the rest.
    pub fn rule_names(&self) -> Vec<Text> {
        let rest = l10n("Всё остальное", "Everything else").into();
        self.rules.iter().map(|rule| self.rule_name(rule)).chain([rest]).collect()
    }

    fn rule_name(&self, rule: &RuleModel) -> Text {
        if let Some(own) = &rule.title {
            return own.clone().into();
        }
        if rule.autolist {
            return l10n("Автосписок", "Autolist").into();
        }
        let title = |tag: &String| {
            let set = self.rule_sets.iter().find(|set| set.tag == *tag);
            set.and_then(|set| set.title.clone()).unwrap_or_else(|| tag.clone())
        };
        let lists: Vec<String> = rule.rule_sets.iter().take(SHOWN).map(title).collect();
        let sites = rule.domain_suffixes.iter().chain(&rule.domains).take(SHOWN).cloned().collect();
        let nets = rule.ip_cidrs.iter().take(SHOWN).cloned().collect();
        match [lists, sites, nets].iter().find(|some| !some.is_empty()) {
            Some(some) => some.join(", ").into(),
            None if rule.quic => l10n("Весь QUIC", "All QUIC").into(),
            None => l10n("Без сайтов и адресов", "No sites or addresses").into(),
        }
    }
}
