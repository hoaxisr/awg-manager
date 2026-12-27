//! Снятие всех туннелей при удалении пакета (package.md Q3): теми же шагами, что удаление туннеля, но
//! без его задачи; записи `core.json` остаются — следующая установка поднимет туннели заново.

use std::cmp::Reverse;

use awgm_proto::ndms::IfaceClass;

use super::link;
use super::reason::Reason;
use super::record::{self, Backend, Records, TunnelId, WanRef};
use super::world::World;
use super::{kernel, native};
use crate::ndms::ifaces::Iface;

/// Возврат — что не снято. Отказ по одному туннелю остальных не держит.
pub async fn all(w: &World) -> Vec<String> {
    let snap = w.store.get();
    let named = |id: &TunnelId| match snap.tunnels.get(id) {
        Some(t) => format!("туннель {} ({id})", t.name()),
        None => format!("туннель {id}"),
    };
    // Один вопрос на всех: молчащий NDMS иначе ждали бы заново на каждом туннеле.
    let listed = match w.ndms.ifaces().confirm_all().await {
        Ok(m) => m,
        Err(e) => {
            let names: Vec<String> = snap.tunnels.iter().map(|(id, _)| named(id)).collect();
            return vec![format!("туннели не сняты ({}): список интерфейсов NDMS не прочитан: {e}", names.join(", "))];
        }
    };
    let (mut failed, mut done) = (Vec::new(), Vec::new());
    for id in children_first(&snap.tunnels) {
        match remove(w, &id).await {
            Ok(()) => done.push(id),
            Err(e) => failed.push(format!("{}: {e}", named(&id))),
        }
    }
    for (id, iface) in listed.values().filter_map(|i| stray(&snap.tunnels, i)) {
        let ndms = iface.id.clone();
        if let Err(e) = kernel::remove_stray(w, &id, iface).await {
            failed.push(format!("{}, интерфейс {ndms}: {e}", named(&id)));
        }
    }
    // У отказавших `owned` остаётся: по нему доделает следующий запуск.
    let forget = w.store.update(move |d| done.iter().try_for_each(|id| record::release(d, id))).await;
    failed.extend(forget.err().map(|e| format!("core.json: {e}")));
    failed
}

async fn remove(w: &World, id: &TunnelId) -> Result<(), Reason> {
    let backend = w.store.get().tunnels.get(id).map(|t| t.backend());
    let r = match backend {
        Some(Backend::Kernel) => kernel::remove(w, id).await.result,
        Some(Backend::NativeWg) => native::remove(w, id).await.result,
        None => Ok(()),
    };
    match r {
        Err(Reason::Foreign(ndms)) => kernel::leave(w, id, &ndms).await,
        r => r,
    }
}

/// Endpoint ребёнка идёт через родителя (B25). `take` — от цикла в испорченной записи.
fn children_first(r: &Records) -> Vec<TunnelId> {
    let depth = |id: &TunnelId| {
        let up = |i: &TunnelId| match r.get(i)?.wan() {
            WanRef::Tunnel(p) => Some(p.clone()),
            _ => None,
        };
        std::iter::successors(Some(id.clone()), up).take(r.len()).count()
    };
    let mut ids: Vec<TunnelId> = r.iter().map(|(id, _)| id.clone()).collect();
    ids.sort_by_key(|id| Reverse(depth(id)));
    ids
}

/// Интерфейс с меткой туннеля, о котором его запись не знает (или записи нет): остаток прерванного
/// создания или потерянного `core.json`.
fn stray(r: &Records, i: &Iface) -> Option<(TunnelId, Iface)> {
    let id = link::owner(&i.description)?;
    let class = [IfaceClass::OpkgTun, IfaceClass::Wireguard].iter().any(|c| c.as_str() == i.kind);
    let known = r.get(&id).is_some_and(|t| t.link().is_some_and(|l| l.ndms() == i.id) || t.creating() == Some(&i.id));
    (class && !known).then(|| (id, i.clone()))
}
