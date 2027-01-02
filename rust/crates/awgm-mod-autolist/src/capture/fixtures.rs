//! Пакеты и ответы для тестов.

use std::net::IpAddr;

use awgm_net::build_dns_reply;

pub fn tcp(ends: [&str; 2], ports: [u16; 2], flags: u8, [seq, ack]: [u32; 2], data: &[u8]) -> Vec<u8> {
    let mut seg = [ports[0].to_be_bytes(), ports[1].to_be_bytes()].concat();
    seg.extend(seq.to_be_bytes());
    seg.extend(ack.to_be_bytes());
    seg.extend([0x50, flags, 0, 0, 0, 0, 0, 0]);
    seg.extend(data);
    packet(ends, 6, seg)
}

pub fn udp(ends: [&str; 2], ports: [u16; 2], data: &[u8]) -> Vec<u8> {
    let mut seg = [ports[0].to_be_bytes(), ports[1].to_be_bytes(), (data.len() as u16 + 8).to_be_bytes(), [0; 2]].concat();
    seg.extend(data);
    packet(ends, 17, seg)
}

fn packet(ends: [&str; 2], proto: u8, seg: Vec<u8>) -> Vec<u8> {
    let len = seg.len() as u16;
    let (mut out, addresses) = match ends.map(|e| e.parse::<IpAddr>().unwrap()) {
        [IpAddr::V4(a), IpAddr::V4(b)] => {
            let [hi, lo] = (len + 20).to_be_bytes();
            (vec![0x45, 0, hi, lo, 0, 0, 0x40, 0, 64, proto, 0, 0], [a.octets(), b.octets()].concat())
        }
        [IpAddr::V6(a), IpAddr::V6(b)] => {
            let [hi, lo] = len.to_be_bytes();
            (vec![0x60, 0, 0, 0, hi, lo, proto, 64], [a.octets(), b.octets()].concat())
        }
        _ => panic!("адреса разных семейств"),
    };
    out.extend(addresses);
    out.extend(seg);
    out
}

/// Приветствие TLS; домен — последние байты.
pub fn hello(domain: &str) -> Vec<u8> {
    let name = domain.as_bytes();
    let field = |body: &[u8]| [&(body.len() as u16).to_be_bytes()[..], body].concat();
    let list = field(&[&[0][..], &field(name)].concat());
    let extensions = field(&[&[0, 23, 0, 0, 0, 0][..], &field(&list)].concat());
    let body = [&[3, 3][..], &[7; 32], &[0], &field(&[0x13, 1]), &[1, 0], &extensions].concat();
    let message = [&[1, 0][..], &field(&body)].concat();
    [&[0x16, 3, 1][..], &field(&message)].concat()
}

/// Ответ DNS: `domain` — на этих адресах.
pub fn answer(domain: &str, addresses: &[&str]) -> Vec<u8> {
    let addresses: Vec<IpAddr> = addresses.iter().map(|a| a.parse().unwrap()).collect();
    let mut query = vec![0, 1, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in domain.split('.') {
        query.push(label.len() as u8);
        query.extend(label.as_bytes());
    }
    query.extend([0, 0, if addresses.iter().any(IpAddr::is_ipv6) { 28 } else { 1 }, 0, 1]);
    build_dns_reply(&query, 0, false, &addresses)
}
