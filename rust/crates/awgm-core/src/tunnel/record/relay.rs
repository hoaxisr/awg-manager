//! Туннель через локальное реле (tunnels B30–B48): в NDMS пир ходит на `127.0.0.1:<relayPort>`, настоящий
//! сервер — в `peer.endpoint`.

use std::borrow::Cow;
use std::net::SocketAddr;

use super::*;
use crate::tunnel::route;

/// Ниже — порты служб роутера.
const PORT_MIN: u16 = 1024;

impl Tunnel {
    pub fn relay_port(&self) -> Option<u16> {
        self.relay_port
    }

    /// Куда ходит сам пир: у туннеля через реле — на реле. Всё, что касается пира в NDMS, спрашивает это, а не
    /// `peer.endpoint`.
    pub(in crate::tunnel) fn peer_endpoint(&self) -> Cow<'_, str> {
        self.relay_port.map_or(Cow::Borrowed(&self.peer.endpoint), |p| Cow::Owned(SocketAddr::from((Ipv4Addr::LOCALHOST, p)).to_string()))
    }

    /// Маршрут до сервера мимо туннелей ведём мы (B16, B32, B54). Остальным он не нужен: привязанного к WAN и идущего
    /// через другой туннель прошивка ведёт меткой в таблицу этого пути, основную она не спрашивает.
    pub(in crate::tunnel) fn leads_route(&self) -> bool {
        self.needs_route() || self.wan == WanRef::Auto
    }

    /// Без этого маршрута туннель не работает: отказ — его ошибка. Обычный nativewg обходится и без него (B54).
    pub(in crate::tunnel) fn needs_route(&self) -> bool {
        self.backend == Backend::Kernel || self.relay_port.is_some()
    }

    /// Сервер, до которого стоит маршрут (B38): адрес маршрута и порт записи, с которой туннель работает.
    pub(in crate::tunnel) fn relayed_server(&self) -> Option<SocketAddr> {
        let route = self.endpoint_route()?;
        let (_, port) = self.working_peer().unwrap_or(&self.peer).endpoint.rsplit_once(':')?;
        Some(SocketAddr::new(route.ip, port.parse().ok()?))
    }

    /// `.conf` с настоящим сервером без реле не работает (B48).
    pub(in crate::tunnel) fn exportable(&self, id: &TunnelId) -> Result<(), RecordError> {
        if self.relay_port.is_some() { Err(RecordError::Relayed(id.clone())) } else { Ok(()) }
    }
}

/// Проверки значений; `host:port` уже проверен. Имя, у которого нет IPv4, отвергнет старт.
pub(super) fn check(t: &Tunnel) -> Result<(), RecordError> {
    let Some(port) = t.relay_port else { return Ok(()) };
    let bad = |what: &str| Err(RecordError::Invalid(what.to_owned()));
    if port < PORT_MIN {
        return bad("relayPort 1024…65535");
    }
    if t.backend != Backend::NativeWg {
        return bad("relayPort: только у nativewg");
    }
    // К серверу ходит процесс реле, а не пир: привязка пира к родителю на него не действует (B43).
    if matches!(t.wan, WanRef::Tunnel(_)) {
        return bad("wan: туннель с relayPort через другой туннель не ходит");
    }
    if t.peer.endpoint.parse::<SocketAddr>().is_ok_and(|a| a.is_ipv6() || route::check_target(a.ip()).is_err()) {
        return bad("endpoint у туннеля с relayPort: домен или IPv4 настоящего сервера, не адрес реле");
    }
    Ok(())
}

/// Порт реле — у одного туннеля, и у выключенного тоже (B39).
pub(super) fn check_port(r: &Records, id: &TunnelId, t: &Tunnel) -> Result<(), RecordError> {
    let taken = |p: u16| r.iter().any(|(i, o)| i != id && o.relay_port == Some(p));
    t.relay_port.filter(|p| taken(*p)).map_or(Ok(()), |p| Err(RecordError::RelayTaken(p)))
}
