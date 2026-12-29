//! `GET /ndms/interfaces/{id}/egress`: строки `ip nat`, `ip static` и `ip hotspot policy` одного
//! интерфейса. Ветви целиком модулю не отдаются: в `ip hotspot` — устройства всей домашней сети.

use awgm_proto::name::ModuleName;
use awgm_proto::ndms::Egress;
use serde_json::Value;

use super::facade::{GuestError, Ndms, guest_rci};
use crate::grant::{Granted, NdmsRead};

impl Ndms {
    /// Чужой интерфейс — отказ без единого чтения настроек; отказ любого из трёх чтений — отказ
    /// целиком.
    pub async fn egress(&self, _g: &Granted<NdmsRead>, module: &ModuleName, id: &str) -> Result<Egress, GuestError> {
        self.own_id(module, id).await?;
        let nat = self.rci.get("show/rc/ip/nat").await.map_err(guest_rci)?;
        let stat = self.rci.get("show/rc/ip/static").await.map_err(guest_rci)?;
        let hotspot = self.rci.get("show/rc/ip/hotspot").await.map_err(guest_rci)?;
        Ok(Egress {
            nat: of(&nat, "ip nat", id)?.next().is_some(),
            // Без `to-interface` — проброс порта на этом интерфейсе, не выход.
            r#static: of(&stat, "ip static", id)?.filter_map(|r| text(r, "to-interface")).collect(),
            policy: of(&hotspot["policy"], "ip hotspot policy", id)?.find_map(|r| text(r, "policy")),
        })
    }
}

fn text(row: &Value, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// Строки интерфейса `id` в списке ветви. Пустая ветвь — `null` или `{}`; иная форма — отказ, а
/// не «строк нет».
fn of<'a>(v: &'a Value, what: &str, id: &'a str) -> Result<impl Iterator<Item = &'a Value>, GuestError> {
    let rows: &[Value] = match v {
        Value::Array(rows) => rows,
        Value::Null => &[],
        Value::Object(o) if o.is_empty() => &[],
        _ => return Err(GuestError::Internal(format!("{what}: не список"))),
    };
    Ok(rows.iter().filter(move |r| r.get("interface").and_then(Value::as_str) == Some(id)))
}
