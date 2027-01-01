//! Принятые под управление записи Wireguard: заведены в Keenetic и отданы модулю. На роутере при этом не меняется
//! ничего, и метки у них нет — ядро помнит номер записи и её открытый ключ. Здесь же — чей интерфейс: других мест,
//! где это решают, нет.

use std::collections::BTreeMap;
use std::convert::Infallible;

use awgm_proto::name::{ModuleName, OwnId};
use awgm_proto::ndms::owner_of;
use serde::{Deserialize, Serialize};

use super::facade::{GuestError, Ndms, Unremoved, guest_rci, guest_write};
use super::ifaces::Iface;
use super::transport::RciError;
use crate::data::CoreData;
use crate::grant::{Granted, NdmsWrite};
use crate::tunnel::own::foreign::owned_conf;
use crate::tunnel::record;

/// Запись в `core.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Adopted {
    pub module: ModuleName,
    pub own_id: OwnId,
    pub public_key: String,
}

/// По id интерфейса.
pub type Records = BTreeMap<String, Adopted>;

/// Чей интерфейс: по метке, без неё — по принятому, пока под этим номером стоит тот же ключ. Ключ не прочитан —
/// ничей.
pub fn owner(adopted: &Records, i: &Iface) -> Option<(ModuleName, OwnId)> {
    owner_of(&i.description).or_else(|| {
        let a = adopted.get(&i.id).filter(|a| !i.public_key.is_empty() && a.public_key == i.public_key)?;
        Some((a.module.clone(), a.own_id.clone()))
    })
}

impl Ndms {
    pub fn owner(&self, i: &Iface) -> Option<(ModuleName, OwnId)> {
        owner(&self.store.get().adopted, i)
    }

    /// `POST /ndms/interfaces/{id}/adopt`: запомнить запись за модулем. Роутер только читается. Повтор с тем же
    /// `ownId` — успех. Возврат — имя устройства ядра.
    pub async fn adopt_guest(&self, _g: &Granted<NdmsWrite>, module: &ModuleName, id: &str, own: &OwnId) -> Result<String, GuestError> {
        // Тот же замок, что у создания: туннель, который сейчас создаётся, ещё без метки.
        let _flight = self.creation_flight().await;
        let map = self.ifaces.confirm_all().await.map_err(guest_rci)?;
        let i = map.get(id).ok_or_else(|| GuestError::Unknown(format!("интерфейса {id:?} нет")))?;
        let confs = self.wireguard_confs().await.map_err(guest_rci)?;
        let conf = confs.get(id).ok_or_else(|| GuestError::Taken(format!("{id} — не WireGuard")))?;
        let taken = map.values().find(|i| self.owner(i).is_some_and(|(m, o)| m == *module && o == *own));
        let kernel = self.ifaces.kernel_name(i).ok_or_else(|| GuestError::Unavailable(format!("имя устройства {id} ядру не известно")))?;
        match taken {
            Some(t) if t.id == id => return Ok(kernel),
            Some(t) => return Err(GuestError::Exists(t.id.clone())),
            None => {}
        }
        if owned_conf(self, &self.store.get().tunnels, Some(i), conf) {
            return Err(GuestError::Taken(format!("{id} уже под управлением панели")));
        }
        if !conf.server() {
            return Err(GuestError::Taken(format!("{id} — подключение к серверу, а не сервер")));
        }
        if i.public_key.is_empty() {
            return Err(GuestError::Taken(format!("у {id} нет открытого ключа")));
        }
        let record = Adopted { module: module.clone(), own_id: own.clone(), public_key: i.public_key.clone() };
        let id = id.to_owned();
        self.remember(move |d| drop(d.adopted.insert(id.clone(), record.clone()))).await?;
        Ok(kernel)
    }

    /// `DELETE …/adopt`: забыть своё; ключ не сверяется — забыть можно и то, что в Keenetic уже другое. Нет
    /// записи — успех.
    pub async fn forget_guest(&self, _g: &Granted<NdmsWrite>, module: &ModuleName, id: &str) -> Result<(), GuestError> {
        let _flight = self.creation_flight().await;
        if self.store.get().adopted.get(id).is_some_and(|a| a.module != *module) {
            return Err(GuestError::NotOwned);
        }
        self.forget_adopted(module, id).await
    }

    /// Принятые, которые и сейчас чьи-то: модуль и id интерфейса. Записей нет — роутер не спрашивается.
    pub async fn adopted_now(&self) -> Result<Vec<(ModuleName, String)>, RciError> {
        let recorded = self.store.get();
        if recorded.adopted.is_empty() {
            return Ok(Vec::new());
        }
        let map = self.ifaces.confirm_all().await?;
        let all = map.values().filter(|i| recorded.adopted.contains_key(&i.id));
        Ok(all.filter_map(|i| Some((self.owner(i)?.0, i.id.clone()))).collect())
    }

    /// Снять строки доступа модуля со всех принятых им: его удаляют вместе с настройками. Прочее на интерфейсах
    /// остаётся. Отказ по одному остальные не держит.
    pub(crate) async fn close_adopted(&self, module: &ModuleName) -> Result<(), Vec<Unremoved>> {
        let _flight = self.creation_flight().await;
        let all = self.adopted_now().await.map_err(|e| vec![Unremoved { id: None, why: guest_rci(e) }])?;
        let mut left = Vec::new();
        for (_, id) in all.into_iter().filter(|(m, _)| m == module) {
            if let Err(e) = self.acl_close(module, &id).await {
                left.push(Unremoved { id: Some(id), why: guest_write(e) });
            }
        }
        if left.is_empty() { Ok(()) } else { Err(left) }
    }

    /// Забыть всё принятое модулем — и серверы, и туннели, одной записью: его настроек больше нет.
    pub async fn forget_all_adopted(&self, module: &ModuleName) -> Result<(), GuestError> {
        let module = module.clone();
        let forget = move |d: &mut CoreData| {
            d.adopted.retain(|_, a| a.module != module);
            record::forget_all(d, &module);
        };
        self.remember(forget).await
    }

    /// Запись модуля `module`, принятая как `own`, под каким бы номером ни была.
    pub(in crate::ndms) async fn forget_own(&self, module: &ModuleName, own: &OwnId) -> Result<(), GuestError> {
        let (module, own) = (module.clone(), own.clone());
        self.remember(move |d| d.adopted.retain(|_, a| a.module != module || a.own_id != own)).await
    }

    /// Запись модуля `module` об интерфейсе `id` больше не нужна.
    pub(in crate::ndms) async fn forget_adopted(&self, module: &ModuleName, id: &str) -> Result<(), GuestError> {
        let (module, id) = (module.clone(), id.to_owned());
        self.remember(move |d| d.adopted.retain(|i, a| *i != id || a.module != module)).await
    }

    /// Правка принятых; без изменений до файла не доходит: отказ записи не должен мешать тому, у кого принятых нет.
    async fn remember(&self, f: impl Fn(&mut CoreData) + Send + 'static) -> Result<(), GuestError> {
        let now = self.store.get();
        let mut next = CoreData::clone(&now);
        f(&mut next);
        if next == *now {
            return Ok(());
        }
        let edit = move |d: &mut CoreData| {
            f(d);
            Ok::<_, Infallible>(())
        };
        self.store.update(edit).await.map(drop).map_err(|e| GuestError::Internal(e.to_string()))
    }
}
