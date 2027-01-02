//! Записи DNS, которые читает человек: имя по адресу и тексты. Ответ — чужой ввод: негодная запись пропускается,
//! у имени и текста проверена каждая граница.

use std::net::{IpAddr, SocketAddr};
use std::ops::Range;

use tokio::time::Instant;

use crate::NetError;
use crate::dns::query_server;

const QTYPE_PTR: u16 = 12;
const QTYPE_TXT: u16 = 16;

/// Имена адреса. Записи нет (и NXDOMAIN) — пусто, а не отказ.
pub async fn ptr(ip: IpAddr, server: SocketAddr, deadline: Instant) -> Result<Vec<String>, NetError> {
    let zone = if ip.is_ipv4() { "in-addr.arpa" } else { "ip6.arpa" };
    let host = format!("{}.{zone}", reversed(ip));
    none_is_empty(query_server(server, None, &host, QTYPE_PTR, deadline, |packet, at| name(packet, at.start)).await)
}

/// Тексты имени `host`; куски одной записи склеены. Записи нет (и NXDOMAIN) — пусто, а не отказ.
pub async fn txt(host: &str, server: SocketAddr, deadline: Instant) -> Result<Vec<String>, NetError> {
    none_is_empty(query_server(server, None, host, QTYPE_TXT, deadline, text).await)
}

fn none_is_empty(asked: Result<Vec<String>, NetError>) -> Result<Vec<String>, NetError> {
    if matches!(asked, Err(NetError::NameNotFound)) { Ok(Vec::new()) } else { asked }
}

/// Адрес задом наперёд, как его пишут обратные зоны: IPv4 — числами, IPv6 — шестнадцатеричными цифрами.
pub fn reversed(ip: IpAddr) -> String {
    let parts: Vec<String> = match ip {
        IpAddr::V4(ip) => ip.octets().iter().rev().map(u8::to_string).collect(),
        IpAddr::V6(ip) => ip.octets().iter().rev().map(|b| format!("{:x}.{:x}", b & 15, b >> 4)).collect(),
    };
    parts.join(".")
}

/// Имя, начатое в `pos`, вместе с тем, на что указывает сжатие. Указатель ведёт только назад, раньше начала уже
/// читаемого куска: зациклиться не на чем.
pub fn name(packet: &[u8], mut pos: usize) -> Option<String> {
    let (mut out, mut start) = (String::new(), pos);
    loop {
        let len = *packet.get(pos)?;
        match len & 0xc0 {
            0 if len == 0 => return (!out.is_empty()).then_some(out),
            0 => {
                let end = pos + 1 + usize::from(len);
                let label = std::str::from_utf8(packet.get(pos + 1..end)?).ok()?;
                // Точка внутри метки подделала бы границу имени.
                if !label.bytes().all(|b| b.is_ascii_graphic() && b != b'.') || out.len() + label.len() >= 253 {
                    return None;
                }
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(label);
                pos = end;
            }
            0xc0 => {
                let to = usize::from(u16::from_be_bytes([len & 0x3f, *packet.get(pos + 1)?]));
                if to >= start {
                    return None;
                }
                (start, pos) = (to, to);
            }
            _ => return None,
        }
    }
}

/// Текст записи: куски с длиной впереди.
fn text(packet: &[u8], at: Range<usize>) -> Option<String> {
    let (mut rest, mut out) = (packet.get(at)?, Vec::new());
    while let [len, tail @ ..] = rest {
        let (part, next) = tail.split_at_checked(usize::from(*len))?;
        out.extend_from_slice(part);
        rest = next;
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dns::{read_message, write_message};
    use crate::{build_records_reply, serve_dns};
    use std::time::Duration;
    use tokio::net::{TcpListener, UdpSocket};

    fn ip(s: &str) -> IpAddr {
        s.parse().expect(s)
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    /// Сервер, который на любой вопрос отвечает `records` с этим `rcode`.
    async fn server(rcode: u16, records: Vec<(u16, Vec<u8>)>) -> SocketAddr {
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = udp.local_addr().unwrap();
        tokio::spawn(serve_dns(udp, move |q| build_records_reply(q, rcode, false, &records)));
        addr
    }

    // Мутации: цифры IPv6 не по половинам байта или не в обратном порядке; без разворота → красный.
    #[test]
    fn address_is_written_backwards() {
        assert_eq!(reversed(ip("192.0.2.33")), "33.2.0.192");
        assert_eq!(reversed(ip("2606:4700:4700::1111")), "1.1.1.1.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.7.4.0.0.7.4.6.0.6.2");
    }

    // Мутации: указатель вперёд или на себя разрешён (тест не кончится); граница метки не проверена; точка или пробел
    // в метке пропущены; предел длины снят → красный.
    #[test]
    fn name_follows_pointers_only_backwards() {
        // 0: «example.net», 13: «a» + указатель на 0, 17: указатель на 13.
        let packet = b"\x07example\x03net\x00\x01a\xc0\x00\xc0\x0d";
        assert_eq!(name(packet, 0).as_deref(), Some("example.net"));
        assert_eq!(name(packet, 13).as_deref(), Some("a.example.net"));
        assert_eq!(name(packet, 17).as_deref(), Some("a.example.net"));
        for bad in [
            &b"\x01a\xc0\x00"[..],           // петля через своё начало
            b"\xc0\x00",                     // указатель на себя
            b"\xc0\x02\x01a\x00",            // вперёд
            b"\x05ab",                       // метка длиннее пакета
            b"\x01a",                        // без конца
            b"\xc0",                         // указатель обрезан
            b"\x81a\x00",                    // недопустимый вид метки
            b"\x03a.b\x00",
            b"\x03a b\x00",
            b"\x02\xd0\xb0\x00",
            b"\x00",
        ] {
            assert_eq!(name(bad, 0), None, "{bad:?}");
        }
        let long = [&[63; 64][..]; 5].concat();
        assert_eq!(name(&[&long[..], &[0]].concat(), 0), None);
    }

    // Мутации: куски не склеены; кусок длиннее записи читает соседнюю → красный.
    #[test]
    fn text_joins_its_parts_and_stays_inside() {
        let packet = b"xx\x02ab\x01c\x04tail";
        assert_eq!(text(packet, 2..7).as_deref(), Some("abc"));
        assert_eq!(text(packet, 2..6), None);
        assert_eq!(text(packet, 2..99), None);
        assert_eq!(text(b"\x02\xff\x41", 0..3).as_deref(), Some("\u{fffd}A"));
    }

    // CNAME перед PTR — обычное дело у мелких сетей (RFC 2317). Мутации: CNAME принят за имя; негодная запись —
    // отказ всего; NXDOMAIN или пустой ответ — отказ; SERVFAIL — пусто → красный.
    #[tokio::test]
    async fn answers_are_read_and_none_is_empty() {
        let records = vec![(5, b"\x05alias\x00".to_vec()), (QTYPE_PTR, b"\x09bad".to_vec()), (QTYPE_PTR, b"\x04host\xc0\x0c".to_vec())];
        let got = ptr(ip("192.0.2.33"), server(0, records).await, soon()).await.unwrap();
        assert_eq!(got, ["host.33.2.0.192.in-addr.arpa"]);
        for rcode in [0, 3] {
            let none = server(rcode, Vec::new()).await;
            assert_eq!(ptr(ip("2001:db8::1"), none, soon()).await.unwrap(), Vec::<String>::new());
            assert_eq!(txt("x.example", none, soon()).await.unwrap(), Vec::<String>::new());
        }
        assert!(matches!(txt("x.example", server(2, Vec::new()).await, soon()).await, Err(NetError::DnsFailed)));
    }

    // Мутация: обрезанный ответ принят за пустой → красный.
    #[tokio::test]
    async fn truncated_text_is_asked_again_over_tcp() {
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = tcp.local_addr().unwrap();
        let udp = UdpSocket::bind(addr).await.unwrap();
        tokio::spawn(serve_dns(udp, |q| build_records_reply(q, 0, true, &[])));
        tokio::spawn(async move {
            let (mut s, _) = tcp.accept().await.unwrap();
            let q = read_message(&mut s, 512).await.unwrap();
            write_message(&mut s, &build_records_reply(&q, 0, false, &[(QTYPE_TXT, b"\x02ok".to_vec())])).await.unwrap();
        });
        assert_eq!(txt("x.example", addr, soon()).await.unwrap(), ["ok"]);
    }
}
