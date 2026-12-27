//! Разбор дампа netlink (RCI B16).

use super::*;

#[test]
fn rci_b16_dump_parsed_two_peers() {
    for o in [LE, BE] {
        assert_eq!(parse_dump_in(&two_peers(o), o).unwrap(), want_two(), "{o:?}");
    }
    // Не холостой: кадры другого порядка дают другое (или отказ).
    assert!(parse_dump_in(&two_peers(BE), LE).ok() != Some(want_two()));
    // Прод-вход — порядок хоста.
    assert_eq!(parse_dump(&two_peers(HOST)).unwrap(), want_two());
}

#[test]
fn rci_b16_handshake_zero_is_none() {
    for o in [LE, BE] {
        let p = peer(o, 0, KEY_A, &[attr(o, WGPEER_A_LAST_HANDSHAKE_TIME, &ts16(o, 0))]);
        let got = parse_dump_in(&[device(o, &[p]), done(o)].concat(), o).unwrap();
        assert_eq!(got, vec![PeerStat { public_key: KEY_A, endpoint: None, last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![] }]);
    }
}

#[test]
fn rci_b16_handshake_8_byte_timespec() {
    for o in [LE, BE] {
        let ts = [u32b(o, 1_700_000_000), u32b(o, 999)].concat();
        let p = peer(o, 0, KEY_A, &[attr(o, WGPEER_A_LAST_HANDSHAKE_TIME, &ts)]);
        let got = parse_dump_in(&[device(o, &[p]), done(o)].concat(), o).unwrap();
        assert_eq!(got[0].last_handshake, Some(1_700_000_000), "{o:?}");
        // Нулевые 8 байт — тоже «не было».
        let p = peer(o, 0, KEY_A, &[attr(o, WGPEER_A_LAST_HANDSHAKE_TIME, &[0u8; 8])]);
        assert_eq!(parse_dump_in(&[device(o, &[p]), done(o)].concat(), o).unwrap()[0].last_handshake, None);
    }
}

/// Сеть пира: WGALLOWEDIP_A_FAMILY (порядок хоста), _IPADDR (сетевой), _CIDR_MASK.
fn allowed(o: Order, i: u16, family: i32, ip: &[u8], cidr: u8) -> Vec<u8> {
    let family = u16::try_from(family).unwrap();
    nested(o, i, &[attr(o, 1, &u16b(o, family)), attr(o, 2, ip), attr(o, 3, &[cidr])])
}

// Приёмка задачи 17: сети пира — из дампа, и из продолжения пира в следующем
// сообщении; неполная запись (без адреса) пропущена. Мутация: продолжение не
// сливается → красный.
#[test]
fn rci_b16_allowed_ips_parsed_across_messages() {
    let v6: Ipv6Addr = "fd00:250::".parse().unwrap();
    for o in [LE, BE] {
        let a1 = peer(o, 0, KEY_A, &[nested(o, WGPEER_A_ALLOWEDIPS, &[
            allowed(o, 0, libc::AF_INET, &[10, 250, 250, 0], 24),
            nested(o, 1, &[attr(o, 1, &u16b(o, 2))]),
        ])]);
        let a2 = peer(o, 0, KEY_A, &[nested(o, WGPEER_A_ALLOWEDIPS, &[allowed(o, 0, libc::AF_INET6, &v6.octets(), 64)])]);
        let got = parse_dump_in(&[device(o, &[a1]), device(o, &[a2]), done(o)].concat(), o).unwrap();
        assert_eq!(got.len(), 1, "{o:?}");
        assert_eq!(got[0].allowed_ips, vec![(IpAddr::from([10, 250, 250, 0]), 24), (IpAddr::V6(v6), 64)], "{o:?}");
    }
}

#[test]
fn rci_b16_peer_continued_in_second_message_merged() {
    for o in [LE, BE] {
        let a = peer(o, 0, KEY_A, &[attr(o, WGPEER_A_RX_BYTES, &u64b(o, 1)), attr(o, WGPEER_A_TX_BYTES, &u64b(o, 2))]);
        let b1 = peer(o, 1, KEY_B, &[
            attr(o, WGPEER_A_ENDPOINT, &sin(o, [5, 6, 7, 8], 1000)),
            attr(o, WGPEER_A_LAST_HANDSHAKE_TIME, &ts16(o, HS)),
            attr(o, WGPEER_A_RX_BYTES, &u64b(o, RX)),
            attr(o, WGPEER_A_TX_BYTES, &u64b(o, TX)),
            nested(o, 9, &[nested(o, 0, &[attr(o, 1, &u16b(o, 2))])]),
        ]);
        // Продолжение в ядре — ключ и остаток allowed-ips (netlink.c get_peer).
        let b2 = peer(o, 0, KEY_B, &[nested(o, 9, &[nested(o, 0, &[attr(o, 1, &u16b(o, 10))])])]);
        let c = peer(o, 1, KEY_C, &[attr(o, WGPEER_A_RX_BYTES, &u64b(o, 3))]);
        let d = [device(o, &[a, b1]), device(o, &[b2, c]), done(o)].concat();
        let got = parse_dump_in(&d, o).unwrap();
        let keys: Vec<_> = got.iter().map(|p| p.public_key).collect();
        assert_eq!(keys, vec![KEY_A, KEY_B, KEY_C], "{o:?}");
        assert_eq!(
            got[1],
            PeerStat { public_key: KEY_B, endpoint: Some("5.6.7.8:1000".parse().unwrap()), last_handshake: Some(HS), rx: RX, tx: TX, allowed_ips: vec![] }
        );
        assert_eq!((got[2].rx, got[2].tx), (3, 0));
    }
}

// Значение неожиданной длины — поле пропущено, остальное разобрано, дамп не отвергнут.
#[test]
fn rci_b16_unexpected_attr_length_skipped() {
    for o in [LE, BE] {
        let odd = peer(o, 0, KEY_A, &[
            attr(o, WGPEER_A_ENDPOINT, &sin(o, [1, 2, 3, 4], 51820)[..12]),
            attr(o, WGPEER_A_LAST_HANDSHAKE_TIME, &[1u8; 12]),
            attr(o, WGPEER_A_RX_BYTES, &u32b(o, 9)),
            attr(o, WGPEER_A_TX_BYTES, &u64b(o, TX)),
        ]);
        let v6_short = peer(o, 1, KEY_B, &[
            attr(o, WGPEER_A_ENDPOINT, &sin6(o, v6(), 443)[..24]),
            attr(o, WGPEER_A_LAST_HANDSHAKE_TIME, &ts16(o, HS)),
            attr(o, WGPEER_A_RX_BYTES, &u64b(o, RX)),
            attr(o, WGPEER_A_TX_BYTES, &[0u8; 4]),
        ]);
        let ok = peer(o, 2, KEY_C, &[attr(o, WGPEER_A_ENDPOINT, &sin(o, [5, 6, 7, 8], 1000)), attr(o, WGPEER_A_RX_BYTES, &u64b(o, 3))]);
        let got = parse_dump_in(&[device(o, &[odd, v6_short, ok]), done(o)].concat(), o).unwrap();
        assert_eq!(
            got,
            vec![
                PeerStat { public_key: KEY_A, endpoint: None, last_handshake: None, rx: 0, tx: TX, allowed_ips: vec![] },
                PeerStat { public_key: KEY_B, endpoint: None, last_handshake: Some(HS), rx: RX, tx: 0, allowed_ips: vec![] },
                PeerStat { public_key: KEY_C, endpoint: Some("5.6.7.8:1000".parse().unwrap()), last_handshake: None, rx: 3, tx: 0, allowed_ips: vec![] },
            ],
            "{o:?}"
        );
    }
}

#[test]
fn rci_b16_truncated_or_garbage_is_malformed_not_panic() {
    for o in [LE, BE] {
        let d = two_peers(o);
        for n in 0..d.len() {
            match parse_dump_in(&d[..n], o) {
                Err(WgError::Malformed(_)) => {}
                other => panic!("префикс {n}/{}: {other:?}", d.len()),
            }
        }
        // Атрибут длиннее остатка сообщения.
        let mut bad = device(o, &[peer(o, 0, KEY_A, &[])]);
        let at = NLMSG_HDRLEN + GENL_HDRLEN;
        bad[at..at + 2].copy_from_slice(&u16b(o, 0xfff0));
        assert!(matches!(parse_dump_in(&[bad, done(o)].concat(), o), Err(WgError::Malformed(_))));
        // Ключ не 32 байта.
        let short = nested(o, 0, &[attr(o, WGPEER_A_PUBLIC_KEY, &[1; 31])]);
        assert!(matches!(parse_dump_in(&[device(o, &[short]), done(o)].concat(), o), Err(WgError::Malformed(_))));
    }
    let zeros = vec![0u8; 1024 * 1024];
    assert!(matches!(parse_dump(&zeros), Err(WgError::Malformed(_))));
    // Мусор: любой исход, кроме паники.
    let mut x: u32 = 0x1234_5678;
    for len in [3usize, 17, 64, 333, 4096] {
        let junk: Vec<u8> = (0..len)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 24) as u8
            })
            .collect();
        let _ = parse_dump_in(&junk, LE);
        let _ = parse_dump_in(&junk, BE);
        let _ = parse_family(&junk, LE);
    }
}

#[test]
fn rci_b16_error_message_enodev_is_no_device() {
    for o in [LE, BE] {
        assert!(matches!(parse_dump_in(&err(o, libc::ENODEV), o), Err(WgError::NoDevice)), "{o:?}");
        assert!(matches!(parse_family(&err(o, libc::ENOENT), o), Err(WgError::NoFamily)), "{o:?}");
        match parse_dump_in(&err(o, libc::EPERM), o) {
            Err(WgError::Io(e)) => assert_eq!(e.raw_os_error(), Some(libc::EPERM)),
            other => panic!("{other:?}"),
        }
        // Устройство другого семейства (wireguard ↔ amneziawg).
        assert!(matches!(parse_dump_in(&err(o, libc::EOPNOTSUPP), o), Err(WgError::NoDevice)), "{o:?}");
        // Положительный код ядро не шлёт.
        assert!(matches!(parse_dump_in(&msg(o, NLMSG_ERROR, 0, &u32b(o, 5)), o), Err(WgError::Malformed(_))));
        assert!(matches!(parse_family(&msg(o, NLMSG_ERROR, 0, &u32b(o, 5)), o), Err(WgError::Malformed(_))));
        // Код i32::MIN: смена знака переполнилась бы.
        assert!(matches!(parse_dump_in(&msg(o, NLMSG_ERROR, 0, &u32b(o, 0x8000_0000)), o), Err(WgError::Io(_))));
        // Ошибка дампа в NLMSG_DONE (netlink_dump кладёт её туда).
        let d = [device(o, &[]), msg(o, NLMSG_DONE, 2, &u32b(o, (-libc::EMSGSIZE) as u32))].concat();
        assert!(matches!(parse_dump_in(&d, o), Err(WgError::Io(_))));
        // Дамп прерван изменением пиров: данные несогласованы.
        let intr = [genl(o, FAMILY, &[]), msg(o, NLMSG_DONE, 2 | NLM_F_DUMP_INTR, &u32b(o, 0))].concat();
        assert!(matches!(parse_dump_in(&intr, o), Err(WgError::Io(_))));
        let fam = genl(o, GENL_ID_CTRL, &[attr(o, CTRL_ATTR_FAMILY_NAME, b"amneziawg\0"), attr(o, CTRL_ATTR_FAMILY_ID, &u16b(o, FAMILY))]);
        assert_eq!(parse_family(&fam, o).unwrap(), FAMILY, "{o:?}");
    }
}
