//! Ответы DNS для тестов этого и чужих крейтов.

use std::net::IpAddr;

use tokio::net::UdpSocket;

use crate::dns::{QCLASS_IN, QTYPE_A, QTYPE_AAAA, skip_name};

/// Собирает DNS-ответ на `query` с указанным `rcode`, флагом `tc` и списком IP.
pub fn build_dns_reply(query: &[u8], rcode: u16, tc: bool, ips: &[IpAddr]) -> Vec<u8> {
    let qend = skip_name(query, 12).unwrap() + 4;
    let qtype = u16::from_be_bytes([query[qend - 4], query[qend - 3]]);
    let records = ips.iter().map(|ip| match ip {
        IpAddr::V4(v4) => (QTYPE_A, v4.octets().to_vec()),
        IpAddr::V6(v6) => (QTYPE_AAAA, v6.octets().to_vec()),
    });
    build_records_reply(query, rcode, tc, &records.filter(|(rtype, _)| *rtype == qtype).collect::<Vec<_>>())
}

/// [`build_dns_reply`] из любых записей: тип и данные. Имя каждой — указатель на вопрос.
pub fn build_records_reply(query: &[u8], rcode: u16, tc: bool, records: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let question = &query[12..skip_name(query, 12).unwrap() + 4];
    let records = if tc { &[] } else { records };
    let mut flags: u16 = 0x8180 | (rcode & 0x000f);
    if tc {
        flags |= 0x0200;
    }
    let mut out = query[..2].to_vec();
    out.extend_from_slice(&flags.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    out.extend_from_slice(&(records.len() as u16).to_be_bytes()); // ANCOUNT
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(question);
    for (rtype, rdata) in records {
        out.extend_from_slice(&[0xc0, 0x0c]); // указатель на QNAME
        out.extend_from_slice(&rtype.to_be_bytes());
        out.extend_from_slice(&QCLASS_IN.to_be_bytes());
        out.extend_from_slice(&60u32.to_be_bytes());
        out.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        out.extend_from_slice(rdata);
    }
    out
}

/// На каждый вопрос по UDP — `reply`. Не кончается: живёт задачей теста.
pub async fn serve_dns(udp: UdpSocket, reply: impl Fn(&[u8]) -> Vec<u8>) {
    let mut buf = [0u8; 512];
    loop {
        let (n, peer) = udp.recv_from(&mut buf).await.unwrap();
        let _ = udp.send_to(&reply(&buf[..n]), peer).await;
    }
}
