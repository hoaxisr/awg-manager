//! Разбор пакета от заголовка IP (B4). Байты чужие: любая нестыковка — пакет пропущен.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub const FIN: u8 = 0x01;
pub const SYN: u8 = 0x02;
pub const RST: u8 = 0x04;
pub const ACK: u8 = 0x10;

#[derive(Debug, PartialEq, Eq)]
pub struct Packet<'a> {
    pub src: IpAddr,
    pub dst: IpAddr,
    pub sport: u16,
    pub dport: u16,
    pub body: Body<'a>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Body<'a> {
    /// `data` бывает короче `len`: сокет отдаёт начало пакета.
    Tcp { seq: u32, ack: u32, flags: u8, len: u32, data: &'a [u8] },
    Udp(&'a [u8]),
}

pub fn parse(raw: &[u8]) -> Option<Packet<'_>> {
    let (src, dst, proto, head, total) = match raw.first()? >> 4 {
        4 => {
            let head = usize::from(raw[0] & 15) * 4;
            // Кусок фрагментированного пакета портов не несёт или обрезает данные.
            if head < 20 || half(raw, 6)? & 0x3fff != 0 {
                return None;
            }
            let ip = |at: usize| raw.get(at..at + 4)?.try_into().ok().map(|b: [u8; 4]| Ipv4Addr::from(b).into());
            (ip(12)?, ip(16)?, raw[9], head, usize::from(half(raw, 2)?))
        }
        6 => {
            let ip = |at: usize| raw.get(at..at + 16)?.try_into().ok().map(|b: [u8; 16]| Ipv6Addr::from(b).into());
            (ip(8)?, ip(24)?, raw[6], 40, 40 + usize::from(half(raw, 4)?))
        }
        _ => return None,
    };
    let (sport, dport) = (half(raw, head)?, half(raw, head + 2)?);
    let start = match proto {
        6 => {
            let size = usize::from(raw.get(head + 12)? >> 4) * 4;
            head + Some(size).filter(|s| *s >= 20)?
        }
        17 => head + 8,
        _ => return None,
    };
    let len = total.checked_sub(start)?;
    // Хвост за длиной из заголовка — добивка кадра Ethernet.
    let data = raw.get(start..raw.len().min(total))?;
    let body = match proto {
        6 => Body::Tcp { seq: word(raw, head + 4)?, ack: word(raw, head + 8)?, flags: raw[head + 13], len: len as u32, data },
        _ if data.len() == len && usize::from(half(raw, head + 4)?) == len + 8 => Body::Udp(data),
        _ => return None,
    };
    Some(Packet { src, dst, sport, dport, body })
}

fn half(raw: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(raw.get(at..at + 2)?.try_into().ok()?))
}

fn word(raw: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(raw.get(at..at + 4)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{tcp, udp};
    use super::*;

    const V4: [&str; 2] = ["192.168.1.15", "198.20.0.24"];
    const V6: [&str; 2] = ["2001:470::15", "2606:4700::24"];

    // B4. Мутации: длина заголовка IP не учтена; добивка кадра — данные; данные обрезанного пакета — вся длина → красный.
    #[test]
    fn packet_b4_reads_both_families() {
        for [src, dst] in [V4, V6] {
            let mut raw = tcp([src, dst], [51000, 443], SYN | ACK, [7, 9], b"abc");
            raw.extend([0; 6]);
            let want = Packet {
                src: src.parse().unwrap(),
                dst: dst.parse().unwrap(),
                sport: 51000,
                dport: 443,
                body: Body::Tcp { seq: 7, ack: 9, flags: SYN | ACK, len: 3, data: b"abc" },
            };
            assert_eq!(parse(&raw), Some(want));
            let Some(Packet { body: Body::Tcp { len: 3, data: b"a", .. }, .. }) = parse(&raw[..raw.len() - 8]) else { panic!("начало пакета") };
            let raw = udp([src, dst], [53, 40000], b"dns");
            assert_eq!(parse(&raw).unwrap().body, Body::Udp(b"dns"));
            assert_eq!(parse(&raw[..raw.len() - 1]), None, "ответ DNS нужен целиком");
        }
        let mut options = tcp(V4, [51000, 443], SYN, [7, 9], b"abc");
        options.splice(20..20, [1; 4]);
        options[0] = 0x46;
        options[3] += 4;
        assert!(matches!(parse(&options), Some(Packet { sport: 51000, body: Body::Tcp { data: b"abc", .. }, .. })));
    }

    // B4. Мутации: фрагмент годен; короткий заголовок годен; протокол не сверен → красный. Обрез на любом байте не роняет.
    #[test]
    fn packet_b4_passes_over_what_does_not_add_up() {
        for raw in [tcp(V4, [51000, 443], SYN, [7, 9], b"abc"), tcp(V6, [51000, 443], SYN, [7, 9], b"abc"), udp(V4, [53, 9], b"dns")] {
            for n in 0..raw.len() {
                let _ = parse(&raw[..n]);
            }
        }
        let broken = |at: usize, value: u8| {
            let mut raw = tcp(V4, [51000, 443], SYN, [7, 9], b"abc");
            raw[at] = value;
            parse(&raw).is_none()
        };
        for (at, value, what) in
            [(0, 0x55, "версия"), (0, 0x44, "заголовок IP"), (6, 0x20, "первый фрагмент"), (7, 1, "фрагмент"), (9, 1, "ICMP"), (32, 0x40, "заголовок TCP"), (3, 30, "длина")]
        {
            assert!(broken(at, value), "{what}");
        }
        assert!(!broken(6, 0x40), "запрет фрагментации — не фрагмент");
    }
}
