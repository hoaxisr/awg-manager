//! Политика доступа сервера (B24а): `ip hotspot policy`. Сами политики создают в веб-интерфейсе роутера.

use awgm_proto::core::Core;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::ndms::answer::accepted;
use serde::Serialize;
use serde_json::Value;

use crate::forms;
use crate::ops::at;
use crate::owned::OwnedIface;

#[derive(Serialize)]
pub struct Policy {
    pub id: String,
    pub name: String,
}

/// `show/ip/policy` — объект по id политики; политик нет — пусто. Отказ внутри ответа — не прочитано: «политики нет»
/// отвергло бы верную правку.
pub fn all(answer: &Value) -> Result<Vec<Policy>, Fail> {
    let answer = accepted(answer).map_err(|why| Fail::common(Code::Unavailable, format!("политики роутера (show/ip/policy) не прочитаны: {why}")))?;
    let name = |p: &Value| p["description"].as_str().map(str::trim).filter(|d| !d.is_empty()).map(str::to_owned);
    let all = answer.as_object().into_iter().flatten();
    Ok(all.map(|(id, p)| Policy { id: id.clone(), name: name(p).unwrap_or_else(|| id.clone()) }).collect())
}

/// Есть ли политика на роутере сейчас.
pub async fn exists(core: &Core, id: &str) -> Result<bool, Fail> {
    let answer = core.ndms_rci("show/ip/policy").await.map_err(|e| at("read", e))?;
    Ok(all(&answer).map_err(|e| at("read", e))?.iter().any(|p| p.id == id))
}

/// Имя идёт в команду: только политика, которая есть на роутере.
pub async fn known(core: &Core, id: &str) -> Result<(), Fail> {
    if exists(core, id).await? { Ok(()) } else { Err(Fail::common(Code::InvalidBody, format!("политики {id:?} на роутере нет")).at_field("policy")) }
}

/// Команда от стоящей привязки `stands` к `wanted`; `None` — менять нечего.
pub fn shift(own: &OwnedIface, wanted: Option<&str>, stands: Option<&str>) -> Option<Value> {
    let command = || wanted.map_or_else(|| forms::no_policy(own), |id| forms::policy(own, id));
    (wanted != stands).then(command)
}

#[cfg(test)]
mod tests;
