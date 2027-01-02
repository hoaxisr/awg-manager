use super::*;
use crate::fixtures::{ICMP, TCP, UDP, V6};

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

// Мутации: исходящее и входящее местами; пакеты — только первой пары; `reply_dst` — первый `dst`; порт из ответа;
// срок — номер протокола; `mark` из `nmark` → красный.
#[test]
fn tcp_line_gives_both_directions() {
    assert_eq!(line(TCP).unwrap(), Line {
        proto: 6,
        state: Some(0),
        ttl: Some(1187),
        src: ip("192.168.1.15"),
        dst: ip("203.0.113.133"),
        sport: 49158,
        dport: 443,
        reply_dst: Some(ip("172.16.0.2")),
        reply_dport: Some(51012),
        bytes_out: 3389,
        bytes_in: 6182,
        packets: 26,
        mark: 268434092,
        ifw: 59,
        mac: Some([0xb0, 0x4a, 0xb4, 0x74, 0x80, 0xf8]),
    });
}

#[test]
fn udp_and_icmp_lines_have_no_state_and_no_interface() {
    let udp = line(UDP).unwrap();
    assert_eq!((udp.proto, udp.state, udp.ttl, udp.ifw, udp.mac), (17, None, Some(98), 0, None));
    // Мутация: срок у ICMP взят из чужого поля → красный.
    let icmp = line(ICMP).unwrap();
    assert_eq!((icmp.proto, icmp.ttl, icmp.sport, icmp.dport, icmp.packets), (1, None, 0, 0, 2));
}

#[test]
fn v6_line_is_the_same_address_as_its_short_form() {
    let v6 = line(V6).unwrap();
    assert_eq!((v6.src, v6.dst), (ip("fe80::85b2:42a1:1ffb:996e"), ip("ff02::fb")));
    assert_eq!((v6.reply_dst, v6.ttl, v6.ifw), (Some(ip("fe80::85b2:42a1:1ffb:996e")), Some(8), 0));
}

// Мутации: пропускать при одном адресе loopback; не пропускать пару; негодный адрес — нулевым → красный.
#[test]
fn loopback_pairs_and_foreign_lines_are_skipped() {
    let pair = TCP.replace("src=192.168.1.15 dst=203.0.113.133", "src=127.0.0.1 dst=127.0.0.1");
    let long = V6.replace("fe80:0000:0000:0000:85b2:42a1:1ffb:996e", "0000:0000:0000:0000:0000:0000:0000:0001")
        .replace("ff02:0000:0000:0000:0000:0000:0000:00fb", "0000:0000:0000:0000:0000:0000:0000:0001");
    for skipped in [&pair, &long, "", "ipv4", "arp 2 tcp 6 1 src=1.1.1.1 dst=1.1.1.2", "ipv4 2 tcp 6 5 ESTABLISHED", &TCP.replace("src=192.168.1.15", "src=дом")] {
        assert_eq!(line(skipped), None, "{skipped}");
    }
    assert!(line(&TCP.replace("dst=203.0.113.133", "dst=127.0.0.1")).is_some());
}

// Мутации: потолок снят; полная таблица — `true` без лишней записи → красный.
#[test]
fn table_is_cut_at_the_ceiling() {
    let table = |n: usize| format!("{TCP}\n").repeat(n);
    let count = |text: &str| {
        let mut kept = 0;
        let cut = read(text.as_bytes(), |_| kept += 1).unwrap();
        (kept, cut)
    };
    assert_eq!(count(&table(40_000)), (MAX, true));
    assert_eq!(count(&table(MAX)), (MAX, false));
    assert_eq!(count(&format!("мусор\n{}{UDP}", table(2))), (3, false));

    struct Broken;
    impl io::Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("обрыв"))
        }
    }
    assert!(read(io::BufReader::new(Broken), |_| {}).is_err(), "обрыв чтения — не конец таблицы");
}

#[test]
fn mac_in_any_case_and_only_whole() {
    assert_eq!(mac("B0:4a:B4:74:80:F8"), mac("b0:4a:b4:74:80:f8"));
    for bad in ["", "b0:4a:b4:74:80", "b0:4a:b4:74:80:f8:00", "b0:4a:b4:74:80:fz", "192.168.1.1", "fe80::1"] {
        assert_eq!(mac(bad), None, "{bad}");
    }
}
