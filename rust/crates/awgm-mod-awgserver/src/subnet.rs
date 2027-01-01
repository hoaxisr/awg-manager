//! Занятые сети, подсказки подсети, порта и адреса клиента (B9, B13, B17).

use std::net::{IpAddr, Ipv4Addr};

use awgm_proto::fail::Fail;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::WireguardOut;
use awgm_proto::net::{Net, masked};
use serde_json::json;

use crate::data::Server;

/// Порт первого сервера; следующие — первый свободный выше.
const PORT: u16 = 51820;

/// Занятая сеть и чья она.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Occupied {
    /// Известна только по роутеру, а не по записи модуля. Первое поле: из нескольких пересечений
    /// называется своё, и текст отказа не зависит от порядка источников.
    pub router: bool,
    pub net: Net,
    pub label: String,
}

pub fn server_net(address: Ipv4Addr, prefix: u8) -> Net {
    Net { address: masked(IpAddr::V4(address), prefix), prefix }
}

/// Сеть с обязательным префиксом: хост без `/32` — не сеть.
pub fn cidr(text: &str) -> Option<Net> {
    text.contains('/').then(|| Net::parse(text)).flatten()
}

/// Подсети своих серверов, кроме `except`.
pub fn own_servers(servers: &[Server], except: Option<&OwnId>) -> Vec<Occupied> {
    let others = servers.iter().filter(|s| Some(&s.id) != except);
    others.map(|s| Occupied { router: false, net: server_net(s.address, s.prefix), label: format!("сервер «{}»", s.name) }).collect()
}

/// Отказ, если `net` пересекается с занятой (B9, B38).
pub fn free_of(net: Net, occupied: &[Occupied]) -> Result<(), Fail> {
    let Some(o) = occupied.iter().filter(|o| o.net.overlaps(&net)).min() else { return Ok(()) };
    let message = match o.net == net {
        true => format!("Сеть {net} занята: {}", o.label),
        false => format!("Сеть {net} пересекается с {} ({})", o.net, o.label),
    };
    Err(Fail::module(409, "awgserver.subnet_occupied", message).with_details(json!({"net": o.net.to_string(), "label": o.label})))
}

/// Адрес хоста подсети: внутри неё и не адрес сети и не широковещательный (у /31 и /32 их нет).
pub fn is_host(net: Net, address: Ipv4Addr) -> bool {
    let IpAddr::V4(first) = net.address else { return false };
    let (first, span) = (u32::from(first), u32::MAX.checked_shr(net.prefix.into()).unwrap_or(0));
    let offset = u32::from(address).wrapping_sub(first);
    offset <= span && (net.prefix >= 31 || (offset != 0 && offset != span))
}

/// Первая свободная /24: 10.10, 10.20 … 10.250, остальные 10/8, 172.16/12, 192.168/16
/// (порядок 2.x: 10.0.0.0/24 часто занят провайдером).
pub fn free_subnet(occupied: &[Occupied]) -> Option<Net> {
    let round = |i: u8| i.is_multiple_of(10) && (10..=250).contains(&i);
    let ten = (1..=25u8).map(|i| [10, i * 10]).chain((0..=255u8).filter(|i| !round(*i)).map(|i| [10, i]));
    let rest = (16..=31u8).map(|i| [172, i]);
    let home = (0..=255u8).map(|i| [192, 168, i]).map(|[a, b, c]| Ipv4Addr::new(a, b, c, 0));
    let mut candidates = ten.chain(rest).map(|[a, b]| Ipv4Addr::new(a, b, 0, 0)).chain(home).map(|a| server_net(a, 24));
    candidates.find(|net| occupied.iter().all(|o| !o.net.overlaps(net)))
}

/// Свободный порт: не занят ни своим сервером (и тем, чей интерфейс пропал), ни записью роутера.
pub fn free_port(servers: &[Server], router: &[WireguardOut]) -> Option<u16> {
    (PORT..=u16::MAX).find(|p| servers.iter().all(|s| s.port != *p) && router.iter().all(|w| w.port != Some(*p)))
}

/// Первый свободный адрес клиента (B17): перебор со второго хоста, первый (обычно сервер) — последним.
pub fn free_address(server: &Server) -> Option<Ipv4Addr> {
    let net = server_net(server.address, server.prefix);
    let IpAddr::V4(first) = net.address else { return None };
    let first = u32::from(first);
    let last = first | u32::MAX.checked_shr(net.prefix.into()).unwrap_or(0);
    let free = |n: u32| {
        let a = Ipv4Addr::from(n);
        (is_host(net, a) && a != server.address && server.peers.iter().all(|p| p.address != a)).then_some(a)
    };
    // Перебор короткий: свободный найдётся не дальше числа клиентов.
    let from_second = first.saturating_add(2)..=last;
    from_second.into_iter().find_map(free).or_else(|| free(first.saturating_add(u32::from(net.prefix < 31))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{record, record_on, server};

    fn net(s: &str) -> Net {
        Net::parse(s).expect("сеть")
    }

    fn occupied(router: bool, s: &str, label: &str) -> Occupied {
        Occupied { router, net: net(s), label: label.into() }
    }

    // B13: подсказка второму серверу — следующая свободная /24 и следующий порт.
    // Мутации: порядок без «круглых» вперёд; занятость не проверяется; порт всегда 51820: красный.
    #[test]
    fn subnet_b13_suggests_the_next_free() {
        assert_eq!(free_subnet(&[]), Some(net("10.10.0.0/24")));
        let mut first = record(server());
        first.address = Ipv4Addr::new(10, 10, 0, 1);
        let servers = [first];
        assert_eq!(free_subnet(&own_servers(&servers, None)), Some(net("10.20.0.0/24")));
        assert_eq!(free_port(&servers, &[]), Some(51821));
        assert_eq!(free_port(&[], &[]), Some(51820));
        // Чужой порт перешагивается, и рядом со своим.
        assert_eq!(free_port(&servers, &[record_on("Wireguard0", "", 51821)]), Some(51822));
        // 10/8 занята целиком — дальше 172.16, затем 192.168.
        let taken = [occupied(true, "10.0.0.0/8", "a")];
        assert_eq!(free_subnet(&taken), Some(net("172.16.0.0/24")));
        let taken = [occupied(true, "10.0.0.0/8", "a"), occupied(true, "172.16.0.0/12", "b")];
        assert_eq!(free_subnet(&taken), Some(net("192.168.0.0/24")));
        assert_eq!(free_subnet(&[occupied(true, "0.0.0.0/0", "всё")]), None);
    }

    // B9, B38: называется владелец, свой раньше роутерного, при любом порядке источников.
    // Мутации: брать первое по списку; `router` не первым полем; тексты одинаковой и иной сети перепутаны: красный.
    #[test]
    fn subnet_b38_names_the_same_owner_in_any_order() {
        let mut list = vec![occupied(true, "10.0.0.0/8", "маршрут через PPPoE0"), occupied(false, "10.8.0.0/24", "сервер «Дом»")];
        for _ in 0..2 {
            let e = free_of(net("10.8.0.0/24"), &list).unwrap_err();
            assert_eq!((e.0.as_u16(), e.1.code.as_str()), (409, "awgserver.subnet_occupied"));
            assert_eq!(e.1.details, Some(json!({"net": "10.8.0.0/24", "label": "сервер «Дом»"})));
            assert_eq!(e.1.message, "Сеть 10.8.0.0/24 занята: сервер «Дом»");
            list.reverse();
        }
        let e = free_of(net("10.8.0.0/16"), &list).unwrap_err();
        assert_eq!(e.1.message, "Сеть 10.8.0.0/16 пересекается с 10.8.0.0/24 (сервер «Дом»)");
        assert!(free_of(net("192.168.0.0/24"), &list).is_ok());
    }

    // B9: адрес сети и широковещательный — не хосты. Мутации: любая из двух проверок снята: красный.
    #[test]
    fn subnet_b9_host_addresses() {
        let n = net("10.8.0.0/30");
        let host = |d| is_host(n, Ipv4Addr::new(10, 8, 0, d));
        assert_eq!([host(0), host(1), host(2), host(3), host(4)], [false, true, true, false, false]);
    }

    // B17: /30 даёт клиенту один адрес; занятые и адрес сервера не выдаются.
    // Мутации: занятые клиентами не учитываются; перебор с первого хоста: красный.
    #[test]
    fn subnet_b17_free_address() {
        let mut s = record(server());
        assert_eq!(free_address(&s), Some(Ipv4Addr::new(10, 8, 0, 3)));
        s.prefix = 30;
        assert_eq!(free_address(&s), None);
        s.peers.clear();
        assert_eq!(free_address(&s), Some(Ipv4Addr::new(10, 8, 0, 2)));
        // Сервер не на первом хосте: первый отдаётся последним.
        s.address = Ipv4Addr::new(10, 8, 0, 2);
        assert_eq!(free_address(&s), Some(Ipv4Addr::new(10, 8, 0, 1)));
        s.prefix = 24;
        s.address = Ipv4Addr::new(10, 8, 0, 5);
        assert_eq!(free_address(&s), Some(Ipv4Addr::new(10, 8, 0, 2)));
    }
}
