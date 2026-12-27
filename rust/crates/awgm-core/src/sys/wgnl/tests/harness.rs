//! Заготовки тестов wgnl: сборка netlink-сообщений.

use super::*;

pub(super) const LE: Order = Order { big: false };
pub(super) const BE: Order = Order { big: true };
pub(super) const FAMILY: u16 = 0x1b;
pub(super) const KEY_A: [u8; 32] = [0xa1; 32];
pub(super) const KEY_B: [u8; 32] = [0xb2; 32];
pub(super) const KEY_C: [u8; 32] = [0xc3; 32];
pub(super) const HS: u64 = 1_766_000_000;
// Байты разные: перепутанный порядок даёт другое число, а не то же.
pub(super) const RX: u64 = 0x0102_0304_0506_0708;
pub(super) const TX: u64 = 0x1112_1314_1516_1718;

pub(super) fn u16b(o: Order, v: u16) -> [u8; 2] {
    if o.big { v.to_be_bytes() } else { v.to_le_bytes() }
}
pub(super) fn u32b(o: Order, v: u32) -> [u8; 4] {
    if o.big { v.to_be_bytes() } else { v.to_le_bytes() }
}
pub(super) fn u64b(o: Order, v: u64) -> [u8; 8] {
    if o.big { v.to_be_bytes() } else { v.to_le_bytes() }
}

pub(super) fn attr(o: Order, ty: u16, payload: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(u16b(o, (4 + payload.len()) as u16));
    b.extend(u16b(o, ty));
    b.extend(payload);
    b.resize(b.len().next_multiple_of(4), 0);
    b
}

pub(super) fn nested(o: Order, ty: u16, parts: &[Vec<u8>]) -> Vec<u8> {
    attr(o, ty | 0x8000, &parts.concat())
}

pub(super) fn msg(o: Order, ty: u16, flags: u16, body: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(u32b(o, (NLMSG_HDRLEN + body.len()) as u32));
    b.extend(u16b(o, ty));
    b.extend(u16b(o, flags));
    b.extend(u32b(o, 7));
    b.extend(u32b(o, 0));
    b.extend(body);
    b
}

pub(super) fn genl(o: Order, ty: u16, attrs: &[Vec<u8>]) -> Vec<u8> {
    let mut body = vec![WG_CMD_GET_DEVICE, WG_GENL_VERSION, 0, 0];
    body.extend(attrs.concat());
    msg(o, ty, 2 /* NLM_F_MULTI */, &body)
}

pub(super) fn done(o: Order) -> Vec<u8> {
    msg(o, NLMSG_DONE, 2, &u32b(o, 0))
}

pub(super) fn err(o: Order, errno: i32) -> Vec<u8> {
    let mut body = u32b(o, (-errno) as u32).to_vec();
    body.extend([0u8; NLMSG_HDRLEN]);
    msg(o, NLMSG_ERROR, 0, &body)
}

pub(super) fn sin(o: Order, ip: [u8; 4], port: u16) -> Vec<u8> {
    let mut b = u16b(o, libc::AF_INET as u16).to_vec();
    b.extend(port.to_be_bytes());
    b.extend(ip);
    b.extend([0u8; 8]);
    b
}

pub(super) fn sin6(o: Order, ip: Ipv6Addr, port: u16) -> Vec<u8> {
    let mut b = u16b(o, libc::AF_INET6 as u16).to_vec();
    b.extend(port.to_be_bytes());
    b.extend([0u8; 4]);
    b.extend(ip.octets());
    b.extend([0u8; 4]);
    b
}

pub(super) fn ts16(o: Order, secs: u64) -> Vec<u8> {
    [u64b(o, secs), u64b(o, 123)].concat()
}

/// Пир с номером `i` в списке; `fields` — атрибуты WGPEER_A_*.
pub(super) fn peer(o: Order, i: u16, key: [u8; 32], fields: &[Vec<u8>]) -> Vec<u8> {
    let mut parts = vec![attr(o, WGPEER_A_PUBLIC_KEY, &key)];
    parts.extend_from_slice(fields);
    nested(o, i, &parts)
}

pub(super) fn device(o: Order, peers: &[Vec<u8>]) -> Vec<u8> {
    genl(o, FAMILY, &[attr(o, 1, &u32b(o, 21)), attr(o, WGDEVICE_A_IFNAME, b"opkgtun0\0"), nested(o, WGDEVICE_A_PEERS, peers)])
}

pub(super) fn v6() -> Ipv6Addr {
    "2001:db8::1".parse().unwrap()
}

pub(super) fn two_peers(o: Order) -> Vec<u8> {
    let a = peer(o, 0, KEY_A, &[
        attr(o, WGPEER_A_ENDPOINT, &sin(o, [1, 2, 3, 4], 51820)),
        attr(o, WGPEER_A_LAST_HANDSHAKE_TIME, &ts16(o, HS)),
        attr(o, WGPEER_A_RX_BYTES, &u64b(o, RX)),
        attr(o, WGPEER_A_TX_BYTES, &u64b(o, TX)),
    ]);
    let b = peer(o, 1, KEY_B, &[
        attr(o, WGPEER_A_ENDPOINT, &sin6(o, v6(), 443)),
        attr(o, WGPEER_A_LAST_HANDSHAKE_TIME, &ts16(o, HS + 5)),
        attr(o, WGPEER_A_RX_BYTES, &u64b(o, TX)),
        attr(o, WGPEER_A_TX_BYTES, &u64b(o, RX)),
    ]);
    [device(o, &[a, b]), done(o)].concat()
}

pub(super) fn want_two() -> Vec<PeerStat> {
    vec![
        PeerStat { public_key: KEY_A, endpoint: Some("1.2.3.4:51820".parse().unwrap()), last_handshake: Some(HS), rx: RX, tx: TX, allowed_ips: vec![] },
        PeerStat { public_key: KEY_B, endpoint: Some("[2001:db8::1]:443".parse().unwrap()), last_handshake: Some(HS + 5), rx: TX, tx: RX, allowed_ips: vec![] },
    ]
}
