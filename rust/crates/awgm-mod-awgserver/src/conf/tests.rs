//! Случаи `service_conf` и `servers_settings` 2.x.

use awgm_proto::asc::fixtures::HPK;

use super::*;
use crate::data::Signature;
use crate::fixtures::{record, server};

const LAN: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 1);

fn conf(change: impl FnOnce(&mut Server)) -> Conf {
    let mut s = record(server());
    change(&mut s);
    match client(&s, &s.peers[0], "vpn.example.org", Some(LAN)) {
        Ok(c) => c,
        Err(e) => panic!("{}", e.1.message),
    }
}

// Мутации: другой ключ в любой строке; keepalive не 25; `Endpoint` без порта; лишняя строка: красный.
#[test]
fn conf_b20_whole_text() {
    assert_eq!(
        conf(|_| ()).text,
        "[Interface]\nPrivateKey = PEER-PRIVATE\nAddress = 10.8.0.2/32\nDNS = 192.168.1.1\nMTU = 1376\n\
         Jc = 4\nJmin = 70\nJmax = 300\nS1 = 20\nS2 = 25\nH1 = 1\nH2 = 2\nH3 = 3\nH4 = 4\nS3 = 10\nS4 = 8\n\
         \n[Peer]\nPublicKey = SERVER-PUBLIC\nPresharedKey = PEER-PSK\nAllowedIPs = 0.0.0.0/0\n\
         Endpoint = vpn.example.org:51820\nPersistentKeepalive = 25\n"
    );
}

// B33. Мутация: маскировка или сигнатура пишутся без оглядки на режим → красный.
#[test]
fn conf_b33_plain_wireguard_has_no_masking() {
    let text = conf(|s| {
        s.mode = Mode::Wireguard;
        s.peers[0].signature = Some(Signature { profile: "x".into(), i1: "<b 0x01>".into(), i2: String::new(), i3: String::new(), i4: String::new(), i5: String::new() });
    })
    .text;
    assert!(text.contains("\nMTU = 1376\n\n[Peer]\n"), "{text}");
}

// Мутации: ULA всегда или никогда; пустые `AllowedIPs` не дополняются: красный.
#[test]
fn conf_b20_ipv6_address_and_default_allowed_ips() {
    let all = conf(|s| s.peers[0].allowed_ips.clear()).text;
    assert!(all.contains("\nAllowedIPs = 0.0.0.0/0, ::/0\n") && all.contains("\nAddress = 10.8.0.2/32, fd00::a08:2/128\n"), "{all}");
    let v6 = conf(|s| s.peers[0].allowed_ips = vec!["2001:db8::/32".into()]).text;
    assert!(v6.contains("fd00::a08:2/128"), "{v6}");
    let own = conf(|s| s.peers[0].allowed_ips = vec!["10.8.0.0/24".into(), "192.168.1.0/24".into()]).text;
    assert!(own.contains("\nAllowedIPs = 10.8.0.0/24, 192.168.1.0/24\n") && own.contains("\nAddress = 10.8.0.2/32\n"), "{own}");
}

// Мутации: DNS сервера раньше клиентского; LAN раньше серверного; пустая строка `DNS`: красный.
#[test]
fn conf_b20_dns_chain() {
    let dns = |peer: &[&str], server_dns: &[&str], lan| {
        let mut s = record(server());
        s.peers[0].dns = peer.iter().map(|d| (*d).to_owned()).collect();
        s.dns = server_dns.iter().map(|d| (*d).to_owned()).collect();
        let c = client(&s, &s.peers[0], "h.example.org", lan).ok().map(|c| (c.no_dns, c.text));
        let (no_dns, text) = c.unwrap_or_default();
        (no_dns, text.lines().find_map(|l| l.strip_prefix("DNS = ")).map(str::to_owned))
    };
    assert_eq!(dns(&["9.9.9.9"], &["8.8.4.4"], Some(LAN)), (false, Some("9.9.9.9".into())));
    assert_eq!(dns(&[], &["8.8.4.4", "8.8.8.8"], Some(LAN)), (false, Some("8.8.4.4, 8.8.8.8".into())));
    assert_eq!(dns(&[], &[], Some(LAN)), (false, Some("192.168.1.1".into())));
    assert_eq!(dns(&[], &[], None), (true, None));
}

// B20, B21 (`servers_settings`): IPv6 в скобках. Мутация: без скобок → красный.
#[test]
fn conf_b21_ipv6_endpoint_in_brackets() {
    let s = record(server());
    let text = client(&s, &s.peers[0], "2001:db8::7", None).ok().map(|c| c.text).unwrap_or_default();
    assert!(text.contains("\nEndpoint = [2001:db8::7]:51820\n"), "{text}");
}

// Мутации: сигнатура берётся из ASC сервера; I-строки не пишутся; 3.1 теряет ключ защиты: красный.
#[test]
fn conf_b20_signature_of_the_peer_and_awg31() {
    let signature = |i1: &str| Signature { profile: "dns".into(), i1: i1.into(), i2: "<r 7>".into(), i3: String::new(), i4: String::new(), i5: String::new() };
    let text = conf(|s| {
        s.asc.i3 = "<b 0xdead>".into();
        s.peers[0].signature = Some(signature("<b 0x0102>"));
    })
    .text;
    assert!(text.contains("\nI1 = <b 0x0102>\nI2 = <r 7>\n") && !text.contains("I3 ="), "{text}");
    assert!(!conf(|s| s.asc.i1 = "<b 0xdead>".into()).text.contains("I1 ="));
    let text = conf(|s| {
        s.asc.header_protection_key = HPK.into();
        s.asc.random_trailers = true;
    })
    .text;
    assert!(text.contains(&format!("\nHeaderProtectionKey = {HPK}\n")) && text.contains("\nRandomTrailers = on\n"), "{text}");
    let plain = conf(|s| s.asc = AwgParams::default()).text;
    assert!(!plain.contains("Jc =") && !plain.contains("H1 ="), "{plain}");
}

// B28, B7: без закрытого ключа — 409; в тексте отказа нет ключей. Мутации: пустой ключ вместо
// отказа; ключ в тексте: красный.
#[test]
fn conf_b28_no_secret_is_refused() {
    let mut s = record(server());
    s.peers[0].private_key = None;
    let Err(e) = client(&s, &s.peers[0], "h.example.org", None) else { panic!("отказ") };
    assert_eq!((e.0.as_u16(), e.1.code.as_str()), (409, "awgserver.no_secret"));
    assert!(!format!("{:?}", e.1).contains("PEER-PSK"));
}
