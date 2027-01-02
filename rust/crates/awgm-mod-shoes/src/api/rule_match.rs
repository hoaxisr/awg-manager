//! One site or address added to one rule, without the page sending the whole
//! model (B101).

use super::*;

use crate::data::{Model, Net, RuleModel};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Ask {
    index: usize,
    /// The rule as the asker read it.
    expected: RuleModel,
    domain_suffix: Option<String>,
    ip_cidr: Option<String>,
}

/// `model` with what `ask` names in its rule; the same model when the rule
/// has it.
fn added(model: &Model, ask: &Ask) -> Result<Model, Fail> {
    let mut next = model.clone();
    let rule = next
        .rules
        .get_mut(ask.index)
        .filter(|rule| **rule == ask.expected)
        .ok_or_else(|| Fail::module(409, "shoes.rules_changed", "the rules have changed"))?;
    // One more destination would narrow such a rule from everything to it.
    if rule.domains.is_empty()
        && rule.domain_suffixes.is_empty()
        && rule.ip_cidrs.is_empty()
        && rule.rule_sets.is_empty()
    {
        let message = "the rule takes every destination";
        return Err(Fail::module(400, "shoes.rule_takes_all", message));
    }
    match (&ask.domain_suffix, &ask.ip_cidr) {
        (Some(name), None) => {
            if !rule.domain_suffixes.iter().any(|has| has.eq_ignore_ascii_case(name)) {
                rule.domain_suffixes.push(name.clone());
            }
        }
        (None, Some(cidr)) => {
            let net = Net::parse(cidr);
            if !rule.ip_cidrs.iter().any(|has| Net::parse(has) == net) {
                rule.ip_cidrs.push(cidr.clone());
            }
        }
        _ => {
            let message = "give one of domainSuffix and ipCidr";
            return Err(Fail::common(Code::InvalidBody, message));
        }
    }
    Ok(next)
}

/// Answers the model as it is afterwards.
pub(super) async fn post(
    State(st): State<St>,
    raw: Result<Bytes, BytesRejection>,
) -> Result<Json<Model>, Fail> {
    let ask: Ask = body::json(raw)?;
    whole(&st.clone(), async move {
        let stored = st.store.get().model.clone();
        let next = added(&stored, &ask)?;
        if next != stored {
            // Again on the model being written: a `PUT` may have gone first.
            model::apply(&st, &next, move |data| added(&data.model, &ask)).await?;
        }
        Ok(Json(st.store.get().model.clone()))
    })
    .await
}
