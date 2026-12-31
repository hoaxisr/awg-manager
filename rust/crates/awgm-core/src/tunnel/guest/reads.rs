//! Чтения списков в полёте: у модуля — не больше одного, и сколько бы перемен ни пришло за его время, следом — ещё
//! одно. Молчащий модуль других не держит.

use std::collections::BTreeMap;

use awgm_proto::name::ModuleName;
use tokio::task::{AbortHandle, JoinSet};

use super::Guests;

pub(super) struct Reads {
    guests: Guests,
    set: JoinSet<()>,
    /// Полёт и нужен ли за ним следующий.
    pub(super) flying: BTreeMap<ModuleName, (AbortHandle, bool)>,
}

impl Reads {
    pub fn new(guests: Guests) -> Reads {
        Reads { guests, set: JoinSet::new(), flying: BTreeMap::new() }
    }

    pub fn want(&mut self, name: &ModuleName) {
        if let Some((_, again)) = self.flying.get_mut(name) {
            *again = true;
            return;
        }
        let (g, n) = (self.guests.clone(), name.clone());
        let h = self.set.spawn(async move { g.read(n).await });
        self.flying.insert(name.clone(), (h, false));
    }

    /// Процесса, у которого спросили, больше нет: его ответ не принимается.
    pub fn forget(&mut self, name: &ModuleName) {
        if let Some((h, _)) = self.flying.remove(name) {
            h.abort();
        }
    }

    /// Ждёт конца одного чтения; полётов нет — не кончается.
    pub async fn landed(&mut self) {
        let Some(r) = self.set.join_next_with_id().await else { return std::future::pending().await };
        let id = r.map_or_else(|e| e.id(), |(id, ())| id);
        // Нет в полётах — брошенное.
        let Some(name) = self.flying.iter().find(|(_, (h, _))| h.id() == id).map(|(n, _)| n.clone()) else { return };
        if self.flying.remove(&name).is_some_and(|(_, again)| again) {
            self.want(&name);
        }
    }
}
