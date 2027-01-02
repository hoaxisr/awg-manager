//! MTU, сменённый в Keenetic (B55): о нём узнают из списков интерфейсов, хука на это нет. Принять его значение —
//! обычная правка записи; здесь — обратное: вернуть роутеру своё.

use super::*;
use crate::tunnel::observe::other_mtu;

impl Tunnels {
    /// Запись не меняется: задаче уходит правка «было как в роутере». Роутер держит своё — слать нечего.
    pub async fn restore_mtu(&self, id: &TunnelId) -> Result<(), TunnelError> {
        self.x.open()?;
        let t = self.record(id)?;
        let map = self.map().await.ok_or(TunnelError::Failed(Reason::NdmsSilent))?;
        match other_mtu(&t, &self.x.mem(id), &map) {
            Some(mtu) => self.x.send(id, Event::Edited(Box::new(t.with_mtu(mtu)))),
            None => Ok(()),
        }
    }
}

impl Inner {
    /// Прочитан список: у кого расхождение появилось, сменилось или ушло — `tunnel.changed`. `was` — каким его
    /// показал прошлый.
    pub(super) fn mtu_listed(&self, was: &mut BTreeMap<TunnelId, u16>, map: &BTreeMap<String, Iface>) {
        let snap = self.w.store.get();
        let other = |(id, t): (&TunnelId, &Tunnel)| other_mtu(t, &self.mem(id), map).map(|mtu| (id.clone(), mtu));
        let now: BTreeMap<TunnelId, u16> = snap.tunnels.iter().filter_map(other).collect();
        let ids: BTreeSet<&TunnelId> = was.keys().chain(now.keys()).collect();
        for id in ids.into_iter().filter(|id| was.get(id) != now.get(id)) {
            self.notice(Notice::Changed(id.clone()));
        }
        *was = now;
    }
}
