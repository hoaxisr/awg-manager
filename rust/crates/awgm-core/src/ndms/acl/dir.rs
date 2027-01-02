//! Два направления списка доступа интерфейса и то, что есть только у своего списка на выход: `auto-delete` и снятие
//! списка целиком.

use std::collections::BTreeMap;

use awgm_proto::name::ModuleName;
use serde_json::{Value, json};

use super::{Line, Lists, parse};
use crate::log;
use crate::ndms::facade::Ndms;
use crate::ndms::transport::RciError;
use crate::ndms::write::{WriteError, tolerate_none};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Dir {
    In,
    Out,
}

impl Dir {
    pub(super) fn word(self) -> &'static str {
        match self {
            Dir::In => "in",
            Dir::Out => "out",
        }
    }

    /// Начало id метки строки: одна пара может стоять в обоих списках, и метки направлений не путаются.
    pub(super) fn tag(self) -> &'static str {
        match self {
            Dir::In => "acl",
            Dir::Out => "aco",
        }
    }
}

/// Свой список на выход: в нём только наши строки, `_WEBADMIN_` и чужих привязок не касаемся.
pub(super) fn out_list(iface: &str) -> String {
    format!("AWGM_{iface}")
}

/// Записи `show/rc/access-list` о списке самом: `{"acl":…}` и `{"acl":…,"auto-delete":true}`.
fn heads(rc: &Value) -> BTreeMap<String, bool> {
    let entries = rc.as_array().into_iter().flatten().filter_map(Value::as_object);
    let heads = entries.filter(|o| o.keys().all(|k| k == "acl" || k == "auto-delete"));
    heads.filter_map(|o| Some((o.get("acl")?.as_str()?.to_owned(), o.get("auto-delete").is_some_and(|v| *v == true)))).collect()
}

type Read = (Vec<(String, Line)>, BTreeMap<String, bool>);

impl Ndms {
    pub(super) async fn acl_read(&self) -> Result<Read, RciError> {
        self.rc("show/rc/access-list", |v| Ok((parse(&v)?, heads(&v)))).await
    }

    /// Только привязанному: непривязанному прошивка откажет.
    pub(super) async fn acl_auto_delete(&self, acl: &str, seen: &mut Lists) -> Result<(), WriteError> {
        if seen.heads.get(acl) != Some(&true) {
            self.write(&json!({"parse": format!("access-list {acl} auto-delete")}), tolerate_none).await?;
            seen.heads.insert(acl.to_owned(), true);
        }
        Ok(())
    }

    /// Убрать свой список на выход, когда строк в нём не осталось: отвязать (`bound`), а не ушёл сам по
    /// `auto-delete` — снять по имени. Чужая строка держит и список, и привязку.
    pub(super) async fn acl_out_clear(&self, module: &ModuleName, iface: &str, bound: bool) -> Result<(), WriteError> {
        let list = out_list(iface);
        let there = |(lines, heads): &Read| heads.contains_key(&list) || lines.iter().any(|(a, _)| *a == list);
        let mut read = self.acl_read().await?;
        if !bound && !there(&read) {
            return Ok(());
        }
        if read.0.iter().any(|(a, _)| *a == list) {
            log::warn(format_args!("модуль {module}: {iface}: в списке {list} остались чужие строки, список и привязка оставлены"));
            return Ok(());
        }
        if bound {
            self.write(&json!({"parse": format!("interface {iface} no ip access-group {list} out")}), tolerate_none).await?;
            read = self.acl_read().await?;
        }
        if there(&read) {
            self.write(&json!({"parse": format!("no access-list {list}")}), tolerate_none).await?;
        }
        Ok(())
    }
}
