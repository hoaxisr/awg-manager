//! Текст `.conf` клиента (B20). Всё из записи, кроме адреса для клиентов (B21). Внутри ключи:
//! у типа нет `Debug`, в журнал и ошибки текст не идёт (B7).
#![cfg_attr(not(test), expect(dead_code, reason = "потребитель — М4"))]

use std::net::{Ipv4Addr, Ipv6Addr};

use awgm_proto::asc::{write_awg, write_peer};
use awgm_proto::fail::Fail;
use awgm_proto::tunnel::AwgParams;

use crate::data::{Peer, Server};

pub struct Conf {
    pub text: String,
    /// DNS не определился, строки `DNS` нет: вызывающему — предупреждение в журнал.
    pub no_dns: bool,
}

/// `host` — без порта и скобок (`endpoint::resolve`), `lan` — LAN-адрес роутера.
pub fn client(server: &Server, peer: &Peer, host: &str, lan: Option<Ipv4Addr>) -> Result<Conf, Fail> {
    let Some(private) = &peer.private_key else {
        return Err(Fail::module(409, "awgserver.no_secret", "ключа клиента у модуля нет: он остался у клиента"));
    };
    // IPv6 без своего адреса Android пускает мимо туннеля (2.x #1209): ULA из IPv4 клиента,
    // сервер его не знает, и IPv6 глохнет, а не течёт.
    let mut address = format!("{}/32", peer.address);
    if peer.allowed_ips.is_empty() || peer.allowed_ips.iter().any(|n| n.contains(':')) {
        let mut ula = [0; 16];
        ula[0] = 0xfd;
        ula[12..].copy_from_slice(&peer.address.octets());
        address += &format!(", {}/128", Ipv6Addr::from(ula));
    }
    let mut dns = if peer.dns.is_empty() { server.dns.join(", ") } else { peer.dns.join(", ") };
    if dns.is_empty() {
        dns = lan.map(|a| a.to_string()).unwrap_or_default();
    }
    let mut text = format!("[Interface]\nPrivateKey = {private}\nAddress = {address}\n");
    if !dns.is_empty() {
        text += &format!("DNS = {dns}\n");
    }
    text += &format!("MTU = {}\n", server.mtu);
    // Маскировка сервера, сигнатура — клиента.
    let mut awg: AwgParams = server.asc.clone();
    [awg.i1, awg.i2, awg.i3, awg.i4, awg.i5] =
        peer.signature.as_ref().map_or_else(Default::default, |s| [&s.i1, &s.i2, &s.i3, &s.i4, &s.i5].map(Clone::clone));
    write_awg(&mut text, &awg, str::to_owned);
    let endpoint = if host.contains(':') { format!("[{host}]:{}", server.port) } else { format!("{host}:{}", server.port) };
    write_peer(&mut text, &server.public_key, peer.preshared_key.as_deref(), &peer.allowed_ips, Some(endpoint), "25");
    Ok(Conf { text, no_dns: dns.is_empty() })
}

#[cfg(test)]
mod tests;
