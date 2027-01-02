//! Маршрут обычного nativewg до сервера мимо туннелей (B54): правило движка, накрывшее адрес сервера, иначе увело бы
//! туда и пакеты самого туннеля. Строка та же, что у реле и kernel, но туннель живёт и без неё: отказ — в журнал.

use super::*;
use crate::tunnel::kernel::{WanDev, release_route, through_wan};

/// Маршрут поднятого до адреса `ip`, на котором стоит пир; `t` — каким его держит роутер.
pub async fn lead(w: &World, id: &TunnelId, t: &Tunnel, ip: IpAddr, wan: Option<WanDev<'_>>) {
    put(&Op::new(w, id), t, ip, wan).await;
}

/// Ставит, переставляет или снимает ставший лишним. Серверу в своей сети маршрут через WAN закрыл бы путь, а движки
/// частных адресов не уводят; выход для IPv6 модели WAN неизвестен.
pub(super) async fn put(op: &Op<'_>, t: &Tunnel, ip: IpAddr, wan: Option<WanDev<'_>>) {
    let Some(l) = t.link() else { return };
    let led = t.leads_route() && ip.is_ipv4() && awgm_proto::net::is_public(ip);
    let r = match wan.filter(|_| led) {
        Some(wan) => through_wan(op, ip, Some(wan), l.kernel()).await,
        // Через какой WAN идёт прошивка, неизвестно: прежняя строка держала бы туннель на упавшем.
        None => release_route(op).await.and(if led { Err(Reason::WanDown) } else { Ok(()) }),
    };
    if let Err(e) = r {
        crate::log::warn(format_args!("туннель {}: маршрут до сервера мимо туннелей не поставлен: {}", op.id, e.for_log()));
    }
}

/// Снять свой маршрут. Не снялся у обычного — запись о нём остаётся: снимет следующий старт или удаление.
pub(super) async fn release(op: &Op<'_>, t: &Tunnel) -> Result<(), Reason> {
    match release_route(op).await {
        Err(e) if !t.needs_route() => {
            crate::log::warn(format_args!("туннель {}: маршрут до сервера не снят: {}", op.id, e.for_log()));
            Ok(())
        }
        r => r,
    }
}
