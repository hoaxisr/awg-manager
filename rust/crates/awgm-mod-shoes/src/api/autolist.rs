//! The rule by the autolist as the page of that component sets it (B107).

use std::hash::{DefaultHasher, Hash, Hasher};

use super::*;

use crate::data::{Model, RuleModel, TargetModel};

#[derive(Serialize)]
pub(super) struct RuleOut {
    /// Of the rules as they are now; [`Ask::rev`] is this one.
    rev: String,
    /// The number of the rule; `null`: there is none.
    index: Option<usize>,
    target: Option<TargetModel>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Ask {
    rev: String,
    target: TargetModel,
}

/// Another one for other rules.
fn rev(model: &Model) -> String {
    let mut hasher = DefaultHasher::new();
    serde_json::to_string(&model.rules).expect("rules are JSON").hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn shown(model: &Model) -> RuleOut {
    let (index, target) = model.autolist_rule().map(|(index, rule)| (index, rule.target.clone())).unzip();
    RuleOut { rev: rev(model), index, target }
}

/// `model` with the sites of the autolist sent to the asked target: by the rule
/// there is, else by a new one after all others.
fn sent(model: &Model, ask: &Ask) -> Result<Model, Fail> {
    if rev(model) != ask.rev {
        return Err(rules_changed());
    }
    let mut next = model.clone();
    let target = ask.target.clone();
    match next.rules.iter_mut().find(|rule| rule.autolist) {
        Some(rule) => rule.target = target,
        None => next.rules.push(RuleModel::by_autolist(target)),
    }
    Ok(next)
}

pub(super) async fn get(State(st): State<St>) -> Json<RuleOut> {
    Json(shown(&st.store.get().model))
}

/// Answers the rule as it is afterwards.
pub(super) async fn put(State(st): State<St>, raw: Result<Bytes, BytesRejection>) -> Result<Json<RuleOut>, Fail> {
    let ask: Ask = body::json(raw)?;
    whole(&st.clone(), async move {
        let next = sent(&st.store.get().model, &ask)?;
        // Again on the model being written: a `PUT` may have gone first.
        model::apply(&st, &next, move |data| sent(&data.model, &ask)).await?;
        Ok(Json(shown(&st.store.get().model)))
    })
    .await
}

/// Of `GET state`: counts only, for the diagnostics report is that answer.
#[derive(Serialize)]
pub(super) struct AutolistOut {
    sites: usize,
    /// The component is not installed: the sites stay as they were last.
    absent: bool,
}

/// `None`: no rule has the autolist.
pub(super) fn state(data: &Data, absent: bool) -> Option<AutolistOut> {
    data.model.autolist_rule()?;
    Some(AutolistOut { sites: data.autolist.len(), absent })
}
