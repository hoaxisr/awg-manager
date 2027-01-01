//! Удаление записи conntrack через ctnetlink (`IPCTNL_MSG_CT_DELETE`): утилиты `conntrack` на Keenetic нет, записи в
//! `/proc` тоже.

use std::io;
use std::net::{IpAddr, SocketAddr};

use crate::nl::{HOST, NLA_F_NESTED, NLM_F_ACK, NLM_F_REQUEST, NLMSG_ERROR, NlError, Sock, attr, errno, message, next_msg};

/// uapi linux/netfilter/nfnetlink.h: подсистема conntrack — старший байт типа, команда — младший.
const CT_DELETE: u16 = 1 << 8 | 2;

/// uapi linux/netfilter/nfnetlink_conntrack.h.
const CTA_TUPLE_ORIG: u16 = 1;
const CTA_TUPLE_IP: u16 = 1;
const CTA_TUPLE_PROTO: u16 = 2;
const CTA_IP_V4_SRC: u16 = 1;
const CTA_IP_V4_DST: u16 = 2;
const CTA_IP_V6_SRC: u16 = 3;
const CTA_IP_V6_DST: u16 = 4;
const CTA_PROTO_NUM: u16 = 1;
const CTA_PROTO_SRC_PORT: u16 = 2;
const CTA_PROTO_DST_PORT: u16 = 3;

/// Удаляет соединение по его исходному направлению; `proto` — `IPPROTO_TCP` или `IPPROTO_UDP`. Записи уже нет — тоже
/// успех: она могла истечь сама. Отказ ядра — `io::Error` с его номером. Нужен `CAP_NET_ADMIN`. Блокирующий.
pub fn delete(proto: u8, src: SocketAddr, dst: SocketAddr) -> io::Result<()> {
    let sock = Sock::open(libc::NETLINK_NETFILTER)?;
    sock.send(&request(proto, src, dst)?)?;
    Ok(verdict(&sock.recv()?)?)
}

fn request(proto: u8, src: SocketAddr, dst: SocketAddr) -> io::Result<Vec<u8>> {
    let (family, ips) = match (src.ip(), dst.ip()) {
        (IpAddr::V4(s), IpAddr::V4(d)) => (libc::AF_INET, [attr(CTA_IP_V4_SRC, &s.octets())?, attr(CTA_IP_V4_DST, &d.octets())?]),
        (IpAddr::V6(s), IpAddr::V6(d)) => (libc::AF_INET6, [attr(CTA_IP_V6_SRC, &s.octets())?, attr(CTA_IP_V6_DST, &d.octets())?]),
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "адреса разных семейств")),
    };
    // Порты — в сетевом порядке.
    let ports = [
        attr(CTA_PROTO_NUM, &[proto])?,
        attr(CTA_PROTO_SRC_PORT, &src.port().to_be_bytes())?,
        attr(CTA_PROTO_DST_PORT, &dst.port().to_be_bytes())?,
    ];
    let tuple = [attr(CTA_TUPLE_IP | NLA_F_NESTED, &ips.concat())?, attr(CTA_TUPLE_PROTO | NLA_F_NESTED, &ports.concat())?];
    // nfgenmsg: семейство, версия 0, номер ресурса 0.
    let body = [vec![family as u8, 0, 0, 0], attr(CTA_TUPLE_ORIG | NLA_F_NESTED, &tuple.concat())?];
    Ok(message(CT_DELETE, NLM_F_REQUEST | NLM_F_ACK, &body.concat()))
}

/// Ответ на запрос с `NLM_F_ACK`.
fn verdict(mut answer: &[u8]) -> Result<(), NlError> {
    while !answer.is_empty() {
        let (ty, _, body) = next_msg(&mut answer, HOST)?;
        if ty == NLMSG_ERROR {
            return match errno(body, HOST)? {
                0 | libc::ENOENT => Ok(()),
                e => Err(io::Error::from_raw_os_error(e).into()),
            };
        }
    }
    Err(NlError::Malformed("нет подтверждения"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16s(v: u16) -> [u8; 2] {
        v.to_ne_bytes()
    }

    /// Заголовок сообщения: длина, `IPCTNL_MSG_CT_DELETE`, REQUEST|ACK, seq 1, pid 0.
    fn header(len: u32) -> Vec<u8> {
        [&len.to_ne_bytes()[..], &u16s(0x0102), &u16s(5), &1u32.to_ne_bytes(), &[0; 4]].concat()
    }

    // Байты записаны руками по uapi, а не собраны теми же функциями. Мутации: порты в порядке хоста; местами src и dst;
    // без NLA_F_NESTED; без NLM_F_ACK; номера атрибутов v4 у v6 → красный.
    #[test]
    fn delete_request_bytes_v4() {
        let want = [
            header(72),
            vec![2, 0, 0, 0],
            [u16s(52), u16s(0x8001)].concat(),
            [u16s(20), u16s(0x8001)].concat(),
            [&u16s(8)[..], &u16s(1), &[192, 168, 1, 10]].concat(),
            [&u16s(8)[..], &u16s(2), &[1, 2, 3, 4]].concat(),
            [u16s(28), u16s(0x8002)].concat(),
            [&u16s(5)[..], &u16s(1), &[6, 0, 0, 0]].concat(),
            [&u16s(6)[..], &u16s(2), &[0xC7, 0x38, 0, 0]].concat(),
            [&u16s(6)[..], &u16s(3), &[0x01, 0xBB, 0, 0]].concat(),
        ]
        .concat();
        assert_eq!(request(6, "192.168.1.10:51000".parse().unwrap(), "1.2.3.4:443".parse().unwrap()).unwrap(), want);
    }

    #[test]
    fn delete_request_bytes_v6() {
        let (src, dst) = ([0xfd, 0, 0, 1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0, 7], [0x20, 1, 0xd, 0xb8, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0, 8]);
        let want = [
            header(96),
            vec![10, 0, 0, 0],
            [u16s(76), u16s(0x8001)].concat(),
            [u16s(44), u16s(0x8001)].concat(),
            [&u16s(20)[..], &u16s(3), &src].concat(),
            [&u16s(20)[..], &u16s(4), &dst].concat(),
            [u16s(28), u16s(0x8002)].concat(),
            [&u16s(5)[..], &u16s(1), &[17, 0, 0, 0]].concat(),
            [&u16s(6)[..], &u16s(2), &[0, 53, 0, 0]].concat(),
            [&u16s(6)[..], &u16s(3), &[0x14, 0xE9, 0, 0]].concat(),
        ]
        .concat();
        assert_eq!(request(17, (src, 53).into(), (dst, 5353).into()).unwrap(), want);
        let mixed = request(17, (src, 53).into(), "1.2.3.4:53".parse().unwrap()).unwrap_err();
        assert_eq!(mixed.kind(), io::ErrorKind::InvalidInput);
    }

    // Мутации: ENOENT — отказ; любой код — успех; нет подтверждения — успех → красный.
    #[test]
    fn gone_entry_is_success_and_refusal_keeps_its_number() {
        let answer = |errno: i32| message(NLMSG_ERROR, 0, &[&(-errno).to_ne_bytes()[..], &[0; 16]].concat());
        assert!(verdict(&answer(0)).is_ok());
        assert!(verdict(&answer(libc::ENOENT)).is_ok());
        for e in [libc::EPERM, libc::EINVAL] {
            assert_eq!(io::Error::from(verdict(&answer(e)).unwrap_err()).raw_os_error(), Some(e));
        }
        for silent in [vec![], message(0x10, 0, &[])] {
            assert!(verdict(&silent).is_err());
        }
    }
}
