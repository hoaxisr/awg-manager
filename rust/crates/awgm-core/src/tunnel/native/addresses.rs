//! Адреса записи nativewg. Прошивка держит по одному: первый IPv4 и первый IPv6 (второй `Address` импорта
//! вытесняет первый, стенд 5.02.C.2); остальные ставит на устройство ядро, как у kernel (R149).

use super::*;

/// Первый IPv4 и первый IPv6 записи.
pub(super) fn addresses(own: &OwnedIface, t: &Tunnel) -> Vec<Value> {
    let a = &t.interface().addresses;
    let v4 = a.iter().find_map(|a| kernel::v4(a)).map(|(a, m)| own.address(a, m));
    let v6 = a.iter().find_map(|a| a.split_once('/')?.0.parse().ok()).map(|a| own.ipv6_address(a));
    v4.into_iter().chain(v6).collect()
}

/// Остальные адреса — поднятому; устройство прошивка заводит на каждый подъём заново.
pub async fn put_extra(w: &World, id: &TunnelId) {
    let snap = w.store.get();
    if let Some(t) = snap.tunnels.get(id)
        && let Some(l) = t.link()
    {
        sync_extra(&Op::new(w, id), t, t, l.kernel()).await;
    }
}

/// То же после правки `old` → `t`: убранные снимаются. Отказ — строка в журнал: с первым адресом туннель работает.
pub(super) async fn sync_extra(op: &Op<'_>, old: &Tunnel, t: &Tunnel, k: &str) {
    let (_, extra) = conf::split_addresses(t);
    let (_, was) = conf::split_addresses(old);
    let gone = was.iter().filter(|a| !t.interface().addresses.iter().any(|n| n == *a));
    let r = async {
        for a in gone {
            op.ip(&["address", "del", a, "dev", k]).await?;
        }
        kernel::replace_addresses(op, &extra, k).await
    }
    .await;
    if let Err(e) = r {
        crate::log::warn(format_args!("туннель {}: не все адреса стоят на {k}: {e}", op.id));
    }
}
