//! Записи туннелей модулей в `core.json`: название и вид — чтобы строка была и у остановленного модуля, и настройки
//! проверки. Остальное о туннеле знает только сам модуль, на диск оно не идёт.

use std::collections::{BTreeMap, BTreeSet};

use awgm_proto::check::{CheckEdit, CheckSettings};
use awgm_proto::guest_tunnel::{GuestTunnel, GuestTunnelId};
use awgm_proto::name::ModuleName;
use serde::{Deserialize, Serialize};

use crate::data::CoreData;
use crate::tunnel::record::{RecordError, check_settings, checked};

pub type Records = BTreeMap<GuestTunnelId, GuestRecord>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestRecord {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub check: CheckSettings,
}

/// Набор туннелей модуля — по принятому списку. Новому — проверка по умолчанию; у прежнего она остаётся.
pub(super) fn sync(d: &mut CoreData, module: &ModuleName, listed: &[GuestTunnel]) {
    let ids: BTreeSet<_> = listed.iter().map(|t| &t.id).collect();
    d.guest_tunnels.retain(|id, _| id.module != *module || ids.contains(&id.own));
    for t in listed {
        let id = GuestTunnelId { module: module.clone(), own: t.id.clone() };
        let r = d.guest_tunnels.entry(id).or_insert_with(|| GuestRecord { name: String::new(), kind: String::new(), check: CheckSettings::default() });
        (r.name, r.kind) = (t.name.clone(), t.kind.clone());
    }
}

/// Настройки проверки в резервной копии.
pub type Checks = BTreeMap<GuestTunnelId, CheckSettings>;

/// Годность настроек проверки — как у туннеля ядра, но в политиках доступа ядро такие туннели не ведёт.
fn validate(s: &CheckSettings) -> Result<(), RecordError> {
    if s.hold {
        return Err(RecordError::Invalid("check.hold: «Убирать из политик доступа» — только у туннелей ядра".into()));
    }
    check_settings(s)
}

/// Записи нет — нечего и менять.
pub(super) fn edit_check(d: &mut CoreData, id: &GuestTunnelId, e: &CheckEdit) -> Result<(), RecordError> {
    let Some(r) = d.guest_tunnels.get_mut(id) else { return Ok(()) };
    r.check = checked(r.check.clone(), e);
    validate(&r.check)
}

/// Проверка из резервной копии — туннелям, которые есть: набор их ведёт модуль. Негодны настройки и у отсутствующего —
/// отказ целиком.
pub(in crate::tunnel) fn restore(d: &mut CoreData, checks: &Checks) -> Result<(), RecordError> {
    for (id, s) in checks {
        validate(s).map_err(|e| RecordError::Invalid(format!("туннель {id}: {e}")))?;
        if let Some(r) = d.guest_tunnels.get_mut(id) {
            r.check = s.clone();
        }
    }
    Ok(())
}

/// Модуль удалён вместе с настройками.
pub(super) fn forget_module(d: &mut CoreData, module: &ModuleName) {
    d.guest_tunnels.retain(|id, _| id.module != *module);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::CORE_SCHEMA;
    use crate::store::{Changed, StoreHandle};
    use crate::testutil::TmpDir;
    use serde_json::json;

    fn m(s: &str) -> ModuleName {
        s.parse().unwrap()
    }

    fn listed(of: &[(&str, &str)]) -> Vec<GuestTunnel> {
        let one = |(id, name): &(&str, &str)| json!({"id": id, "name": name, "kind": "WDTT", "enabled": true, "state": "running", "interface": null});
        serde_json::from_value(of.iter().map(one).collect()).unwrap()
    }

    async fn edit(s: &StoreHandle<CoreData>, f: impl FnOnce(&mut CoreData) + Send + 'static) -> Changed {
        let done = s.update(move |d| {
            f(d);
            Ok::<_, String>(())
        });
        done.await.unwrap()
    }

    // Мутации: `sync` перезаписывает `check`; не удаляет пропавших; стирает чужие; пишет при том же списке → красный.
    #[tokio::test]
    async fn guest_records_follow_accepted_list() {
        let d = TmpDir::new("guestrec");
        let path = d.join("core.json");
        let s = crate::store::load::<CoreData>(path.clone(), CORE_SCHEMA, |m| crate::log::warn(m)).unwrap();
        let put = async |module: &str, of: &[(&str, &str)]| {
            let (module, list) = (m(module), listed(of));
            edit(&s, move |d| sync(d, &module, &list)).await
        };
        put("x-bar", &[("de-1", "Чужой")]).await;
        assert_eq!(put("x-foo", &[("de-1", "Германия"), ("fi", "Финляндия")]).await, Changed::Written);
        let id = |s: &str| s.parse::<GuestTunnelId>().unwrap();
        assert_eq!(s.get().guest_tunnels[&id("x-foo:de-1")].check, CheckSettings::default());

        let edited = CheckSettings { interval_sec: 90, ..CheckSettings::default() };
        let check = edited.clone();
        edit(&s, move |d| d.guest_tunnels.get_mut(&id("x-foo:de-1")).unwrap().check = check).await;
        assert_eq!(put("x-foo", &[("de-1", "Берлин")]).await, Changed::Written);
        let berlin = GuestRecord { name: "Берлин".into(), kind: "WDTT".into(), check: edited };
        assert_eq!(s.get().guest_tunnels.iter().map(|(id, r)| (id.to_string(), r.name.as_str())).collect::<Vec<_>>(), [("x-bar:de-1".into(), "Чужой"), ("x-foo:de-1".into(), "Берлин")]);
        assert_eq!(s.get().guest_tunnels[&id("x-foo:de-1")], berlin);

        assert_eq!(put("x-foo", &[("de-1", "Берлин")]).await, Changed::Unchanged);
        let on_disk: CoreData = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(on_disk.guest_tunnels, s.get().guest_tunnels);

        edit(&s, |d| forget_module(d, &m("x-foo"))).await;
        assert_eq!(s.get().guest_tunnels.keys().map(ToString::to_string).collect::<Vec<_>>(), ["x-bar:de-1"]);
        put("x-bar", &[]).await;
        assert!(!std::fs::read_to_string(&path).unwrap().contains("guestTunnels"));
    }
}
