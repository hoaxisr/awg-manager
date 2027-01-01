//! Текст `.conf` клиента (B20). Всё из записи, кроме адреса для клиентов (B21). Внутри ключи:
//! у типа нет `Debug`, в журнал и ошибки текст не идёт (B7).

use std::net::{Ipv4Addr, Ipv6Addr};

use awgm_proto::asc::{write_awg, write_peer};
use awgm_proto::fail::Fail;
use awgm_proto::tunnel::AwgParams;

use crate::data::{Mode, Peer, Server};
use crate::endpoint::with_port;

pub struct Conf {
    pub text: String,
    /// DNS не определился, строки `DNS` нет: вызывающему — предупреждение в журнал.
    pub no_dns: bool,
}

/// Отказ пиру без секрета (B28).
pub fn no_secret() -> Fail {
    Fail::module(409, "awgserver.no_secret", "ключа клиента у модуля нет: он остался у клиента")
}

/// DNS клиента: свой, иначе сервера, иначе роутер.
pub fn resolvers(server: &Server, own: &[String], lan: Option<Ipv4Addr>) -> Vec<String> {
    match (own, server.dns.as_slice()) {
        ([], []) => lan.iter().map(Ipv4Addr::to_string).collect(),
        ([], dns) | (dns, _) => dns.to_vec(),
    }
}

/// `host` — без порта и скобок (`endpoint::resolve`), `lan` — LAN-адрес роутера.
pub fn client(server: &Server, peer: &Peer, host: &str, lan: Option<Ipv4Addr>) -> Result<Conf, Fail> {
    let Some(private) = &peer.private_key else {
        return Err(no_secret());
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
    let dns = resolvers(server, &peer.dns, lan).join(", ");
    let mut text = format!("[Interface]\nPrivateKey = {private}\nAddress = {address}\n");
    if !dns.is_empty() {
        text += &format!("DNS = {dns}\n");
    }
    text += &format!("MTU = {}\n", server.mtu);
    // Маскировка сервера, сигнатура — клиента; обычному WireGuard — ни той ни другой (B33).
    if let Mode::Awg(_) = server.mode {
        let mut awg: AwgParams = server.asc.clone();
        [awg.i1, awg.i2, awg.i3, awg.i4, awg.i5] =
            peer.signature.as_ref().map_or_else(Default::default, |s| [&s.i1, &s.i2, &s.i3, &s.i4, &s.i5].map(Clone::clone));
        write_awg(&mut text, &awg, str::to_owned);
    }
    let endpoint = with_port(host, server.port);
    write_peer(&mut text, &server.public_key, peer.preshared_key.as_deref(), &peer.allowed_ips, Some(endpoint), "25");
    Ok(Conf { text, no_dns: dns.is_empty() })
}

#[cfg(test)]
mod tests;
