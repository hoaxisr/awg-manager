//! Части копии на `core.sock` (MODULES.md §1): ответы ручек `/backup/core` и `/backup/modules/{имя}`. Саму часть видит
//! только ядро: для модуля она — кусок JSON.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use super::ARCHIVE_MAX;
use crate::error::ErrorBody;
use crate::name::ModuleName;
use crate::tunnel::TunnelId;

/// Копия новее ядра: и у части ядра, и у файла целиком.
pub const NEWER: &str = "копия из более новой версии AWG Manager";

const FIELD_MAX: usize = 64;

/// Отказ: удалить пришлось бы не то, с чем согласился человек.
pub const DELETES_CHANGED: &str = "список туннелей, которые удалит восстановление, изменился";

/// Строка запроса со списком удаляемых — для [`deletes_from`]; удалять нечего — пустая.
pub fn deletes_query(deletes: &BTreeSet<TunnelId>) -> String {
    let ids: Vec<_> = deletes.iter().map(TunnelId::to_string).collect();
    if ids.is_empty() { String::new() } else { format!("?deletes={}", ids.join(",")) }
}

/// `deletes=<id>,<id>` из строки запроса; нет — удалять нечего. Отказ — готовым текстом.
pub fn deletes_from(query: Option<&str>) -> Result<BTreeSet<TunnelId>, &'static str> {
    let ids = query.and_then(|q| q.split('&').find_map(|p| p.strip_prefix("deletes="))).unwrap_or_default();
    ids.split(',').filter(|s| !s.is_empty()).map(str::parse).collect::<Result<_, _>>().map_err(|_| "deletes: id туннелей через запятую")
}

/// Отказ: копия больше предела.
pub fn over_limit() -> String {
    format!("копия больше {} МиБ", ARCHIVE_MAX >> 20)
}

/// Он же, когда известен компонент с самой большой частью; `bytes` — её длина.
pub fn too_large(module: &ModuleName, bytes: u64) -> String {
    let size = format!("{:.1}", bytes as f64 / f64::from(1 << 20)).replace('.', ",");
    format!("{}: больше всего занимают настройки компонента {module}, {size} МиБ", over_limit())
}

/// Место в присланном куске, как его считает `serde_json`: строки — с единицы.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub line: usize,
    pub column: usize,
}

impl From<&serde_json::Error> for Place {
    fn from(e: &serde_json::Error) -> Place {
        Place { line: e.line(), column: e.column() }
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "строка {}, столбец {}", self.line, self.column)
    }
}

/// Отказ разбора: место и имя незнакомого поля; в ответе ядра — `details`. Прочий текст serde повторяет значения, а в
/// копии ключи.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unread {
    pub at: Place,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

impl From<&serde_json::Error> for Unread {
    fn from(e: &serde_json::Error) -> Unread {
        let text = e.to_string();
        let field = text.strip_prefix("unknown field `").and_then(|t| t.split('`').next());
        Unread { at: e.into(), field: field.map(|f| f.chars().take(FIELD_MAX).collect()) }
    }
}

impl fmt::Display for Unread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "копия не читается: {}", self.at)?;
        self.field.as_ref().map_or(Ok(()), |n| write!(f, ", незнакомое поле «{n}»"))
    }
}

/// Туннель в списке для человека.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Named {
    pub id: TunnelId,
    pub name: String,
}

/// Ответ `POST /backup/core/check`: что сделает `PUT /backup/core`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorePlan {
    /// Сколько туннелей в копии.
    pub tunnels: usize,
    /// Дети раньше родителей.
    pub deletes: Vec<Named>,
    /// Включённые, у которых связь прервётся.
    pub restarts: Vec<Named>,
}

impl CorePlan {
    pub fn doomed(&self) -> BTreeSet<TunnelId> {
        self.deletes.iter().map(|n| n.id.clone()).collect()
    }
}

/// Ответ `GET /backup/modules/{имя}`. `P` у модуля — `&RawValue`. Без `Debug`: внутри ключи.
#[derive(Serialize, Deserialize)]
#[serde(untagged, try_from = "TakenRaw<P>")]
pub enum Taken<P> {
    /// `bytes` — длина `part` в байтах.
    Part { part: P, bytes: u64 },
    /// В копию компонент не входит; почему.
    Skipped { skipped: ErrorBody },
}

#[derive(Deserialize)]
struct TakenRaw<P> {
    part: Option<P>,
    bytes: Option<u64>,
    skipped: Option<ErrorBody>,
}

impl<P> TryFrom<TakenRaw<P>> for Taken<P> {
    type Error = &'static str;

    fn try_from(r: TakenRaw<P>) -> Result<Taken<P>, &'static str> {
        match r {
            TakenRaw { part: Some(part), bytes: Some(bytes), skipped: None } => Ok(Taken::Part { part, bytes }),
            TakenRaw { part: None, bytes: None, skipped: Some(skipped) } => Ok(Taken::Skipped { skipped }),
            _ => Err("часть копии: либо part и bytes, либо skipped"),
        }
    }
}

/// Ответ `PUT /backup/modules/{имя}` и его проверки; у проверки `Restored` — «будет восстановлен».
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PartReply {
    /// `reason` — что при этом не удалось: право группы не взято.
    Restored {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<ErrorBody>,
    },
    /// Не начат.
    Skipped { reason: ErrorBody },
    Failed { reason: ErrorBody },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Code;
    use serde_json::value::RawValue;
    use serde_json::{Value, json};

    // Мутации: `Unread` хранит весь текст serde; имя без предела → красный.
    #[test]
    fn unread_names_the_place_and_the_field_only() {
        #[derive(Debug, Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Strict {
            #[serde(rename = "n")]
            _n: u8,
        }
        let of = |text: &str| Unread::from(&serde_json::from_str::<Strict>(text).unwrap_err());
        let e = of("{\n \"bogus\": \"S3CRET\"}");
        assert_eq!(e.to_string(), "копия не читается: строка 2, столбец 8, незнакомое поле «bogus»");
        assert_eq!(serde_json::to_value(&e).unwrap(), json!({"at": {"line": 2, "column": 8}, "field": "bogus"}));
        let e = of(r#"{"n": "S3CRET"}"#);
        assert_eq!(e.to_string(), "копия не читается: строка 1, столбец 14");
        assert_eq!(serde_json::to_value(&e).unwrap(), json!({"at": {"line": 1, "column": 14}}));
        assert_eq!(of(&format!("{{\"{}\": 1}}", "я".repeat(1000))).field.unwrap().chars().count(), FIELD_MAX);
    }

    // Мутации: пустой `deletes=` в запросе; негодный id пропущен; имя параметра сверено началом → красный.
    #[test]
    fn deletes_in_the_query() {
        let of = |ids: &[&str]| ids.iter().map(|t| t.parse().unwrap()).collect::<BTreeSet<TunnelId>>();
        for (set, query) in [(of(&[]), ""), (of(&["t-aaaaaa"]), "?deletes=t-aaaaaa"), (of(&["t-bbbbbb", "t-aaaaaa"]), "?deletes=t-aaaaaa,t-bbbbbb")] {
            assert_eq!(deletes_query(&set), query);
            assert_eq!(deletes_from(query.strip_prefix('?')), Ok(set));
        }
        for (query, want) in [("deletes=", of(&[])), ("a=1&deletesx=x&deletes=,t-aaaaaa,", of(&["t-aaaaaa"]))] {
            assert_eq!(deletes_from(Some(query)), Ok(want), "{query}");
        }
        assert_eq!(deletes_from(Some("deletes=t-aaaaaa,S3CRET")), Err("deletes: id туннелей через запятую"));
    }

    // Модуль часть не разбирает. Мутации: `Taken` без `try_from` (кусок в него не ложится); принять оба вида сразу → красный.
    #[test]
    fn taken_is_a_raw_part_or_a_reason() {
        let text = r#"{"part":{"b": 1,  "a":[ ]},"bytes":7}"#;
        let Ok(Taken::Part { part, bytes: 7 }) = serde_json::from_str::<Taken<&RawValue>>(text) else { panic!("не часть") };
        assert_eq!(part.get(), r#"{"b": 1,  "a":[ ]}"#);
        let why = ErrorBody::new(Code::NotFound, "x");
        for (t, want) in [
            (Taken::Part { part: json!({"a": 1}), bytes: 7 }, json!({"part": {"a": 1}, "bytes": 7})),
            (Taken::Skipped { skipped: why }, json!({"skipped": {"code": "not_found", "message": "x"}})),
        ] {
            let v = serde_json::to_value(&t).unwrap();
            assert_eq!(v, want);
            assert_eq!(serde_json::to_value(serde_json::from_value::<Taken<Value>>(v).ok().unwrap()).unwrap(), want);
        }
        for odd in [json!({}), json!({"part": 1}), json!({"part": 1, "bytes": 1, "skipped": {"code": "a", "message": "b"}})] {
            assert!(serde_json::from_value::<Taken<Value>>(odd.clone()).is_err(), "{odd}");
        }
    }

    // Мутация: снять `tag` или `rename_all` → красный.
    #[test]
    fn replies_on_the_wire() {
        let why = || ErrorBody::new(Code::NotFound, "x");
        let reason = json!({"code": "not_found", "message": "x"});
        for (r, want) in [
            (PartReply::Restored { reason: None }, json!({"state": "restored"})),
            (PartReply::Restored { reason: Some(why()) }, json!({"state": "restored", "reason": reason})),
            (PartReply::Skipped { reason: why() }, json!({"state": "skipped", "reason": reason})),
            (PartReply::Failed { reason: why() }, json!({"state": "failed", "reason": reason})),
        ] {
            assert_eq!(serde_json::to_value(&r).unwrap(), want);
            assert_eq!(serde_json::from_value::<PartReply>(want).unwrap(), r);
        }
        let id = "t-aaaaaa";
        let v = json!({"tunnels": 3, "deletes": [{"id": id, "name": "а"}], "restarts": []});
        let p: CorePlan = serde_json::from_value(v.clone()).unwrap();
        assert_eq!((serde_json::to_value(&p).unwrap(), p.doomed()), (v, BTreeSet::from([id.parse().unwrap()])));
    }
}
