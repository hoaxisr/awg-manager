//! Ответы DNS для тестов этого и чужих крейтов.

use std::net::IpAddr;

use tokio::net::UdpSocket;

use crate::dns::{QCLASS_IN, QTYPE_A, QTYPE_AAAA, skip_name};

/// Собирает DNS-ответ на `query` с указанным `rcode`, флагом `tc` и списком IP.
pub fn build_dns_reply(query: &[u8], rcode: u16, tc: bool, ips: &[IpAddr]) -> Vec<u8> {
    let id = u16::from_be_bytes([query[0], query[1]]);
    let qend = skip_name(query, 12).unwrap() + 4;
    let question = &query[12..qend];
    let qtype = u16::from_be_bytes([query[qend - 4], query[qend - 3]]);
    let mut matched: Vec<IpAddr> = ips
        .iter()
        .copied()
        .filter(|ip| matches!((ip, qtype), (IpAddr::V4(_), QTYPE_A) | (IpAddr::V6(_), QTYPE_AAAA)))
        .collect();
    if tc {
        matched.clear();
    }
    let mut flags: u16 = 0x8180 | (rcode & 0x000f);
    if tc {
        flags |= 0x0200;
    }
    let mut out = Vec::new();
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&flags.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    out.extend_from_slice(&(matched.len() as u16).to_be_bytes()); // ANCOUNT
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(question);
    for ip in matched {
        out.extend_from_slice(&[0xc0, 0x0c]); // указатель на QNAME
        match ip {
            IpAddr::V4(v4) => {
                out.extend_from_slice(&QTYPE_A.to_be_bytes());
                out.extend_from_slice(&QCLASS_IN.to_be_bytes());
                out.extend_from_slice(&60u32.to_be_bytes());
                out.extend_from_slice(&4u16.to_be_bytes());
                out.extend_from_slice(&v4.octets());
            }
            IpAddr::V6(v6) => {
                out.extend_from_slice(&QTYPE_AAAA.to_be_bytes());
                out.extend_from_slice(&QCLASS_IN.to_be_bytes());
                out.extend_from_slice(&60u32.to_be_bytes());
                out.extend_from_slice(&16u16.to_be_bytes());
                out.extend_from_slice(&v6.octets());
            }
        }
    }
    out
}

/// Два вопроса по UDP (A и AAAA), на каждый — `reply`. Только для тестов.
pub async fn serve_dns(udp: UdpSocket, reply: impl Fn(&[u8]) -> Vec<u8>) {
    let mut buf = [0u8; 512];
    for _ in 0..2 {
        let (n, peer) = udp.recv_from(&mut buf).await.unwrap();
        let _ = udp.send_to(&reply(&buf[..n]), peer).await;
    }
}
