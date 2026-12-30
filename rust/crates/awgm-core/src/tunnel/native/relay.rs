//! Туннель через локальное реле (tunnels B30–B38): пир в NDMS стоит на `127.0.0.1`, и прошивка до настоящего
//! сервера ничего не ведёт — маршрут мимо туннеля ставим мы, строками kernel-бэкенда.

use super::*;
use crate::tunnel::kernel::{WanDev, through_wan};

/// Адрес сервера за реле; `known` остаётся, пока имя на него указывает. Движок умеет только IPv4 (B42).
pub async fn server_ip(w: &World, t: &Tunnel, known: Option<IpAddr>) -> Result<IpAddr, Reason> {
    let ep = route::resolve_keeping(&*w.dns, &t.peer().endpoint, known).await.map_err(Reason::Dns)?;
    if ep.is_ipv4() { Ok(ep.ip()) } else { Err(Reason::Dns("у сервера нет IPv4-адреса".into())) }
}

/// Маршрут поднятого туннеля до сервера `ip`; `t` — каким его держит роутер. В NDMS ничего не уходит, хуков не будет.
pub async fn reroute(w: &World, id: &TunnelId, t: &Tunnel, ip: IpAddr, wan: Option<WanDev<'_>>) -> Result<(), Reason> {
    let Some(l) = t.link() else { return Ok(()) };
    through_wan(&Op::new(w, id), ip, wan, l.kernel()).await
}
