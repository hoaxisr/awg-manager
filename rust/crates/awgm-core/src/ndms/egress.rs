//! `GET /ndms/interfaces/{id}/egress`: строки `ip nat`, `ip static` и `ip hotspot policy` одного
//! интерфейса. Ветви целиком модулю не отдаются: в `ip hotspot` — устройства всей домашней сети.

use awgm_proto::name::ModuleName;
use awgm_proto::ndms::Egress;
use serde_json::Value;

use super::facade::{GuestError, Ndms, guest_rci};
use super::hotspot::{rows, text};
use crate::grant::{Granted, NdmsRead};

impl Ndms {
    /// Чужой интерфейс — отказ без единого чтения настроек; отказ любого из трёх чтений — отказ
    /// целиком.
    pub async fn egress(&self, _g: &Granted<NdmsRead>, module: &ModuleName, id: &str) -> Result<Egress, GuestError> {
        self.own_id(module, id).await?;
        let nat = self.rci.get("show/rc/ip/nat").await.map_err(guest_rci)?;
        let stat = self.rci.get("show/rc/ip/static").await.map_err(guest_rci)?;
        let bound = self.policy_bindings().await.map_err(guest_rci)?;
        Ok(Egress {
            nat: of(&nat, "ip nat", id)?.next().is_some(),
            // Без `to-interface` — проброс порта на этом интерфейсе, не выход.
            r#static: of(&stat, "ip static", id)?.filter_map(|r| text(r, "to-interface")).collect(),
            policy: bound.segments.into_iter().find(|(i, _)| i == id).map(|(_, policy)| policy),
        })
    }
}

/// Строки интерфейса `id` в списке ветви.
fn of<'a>(v: &'a Value, what: &str, id: &'a str) -> Result<impl Iterator<Item = &'a Value>, GuestError> {
    let rows = rows(v, what).map_err(GuestError::Internal)?;
    Ok(rows.iter().filter(move |r| r.get("interface").and_then(Value::as_str) == Some(id)))
}
