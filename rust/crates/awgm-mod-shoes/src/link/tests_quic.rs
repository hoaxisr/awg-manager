//! hysteria2 and tuic links, and the garbage every parser has to survive.

use super::tests::UUID;
use super::{BadLink, Hopping, Hy2, LinkError, Note, Proto, SCHEMES, Unsupported, parse};

fn hy2(rest: &str) -> (u16, Hy2) {
    let node = parse(&format!("hysteria2://{rest}")).unwrap();
    match node.proto {
        Proto::Hysteria2(h) => (node.port, h),
        other => panic!("{other:?}"),
    }
}

fn ports(ports: &str) -> Option<Hopping> {
    Some(Hopping { ports: ports.into(), interval: None })
}

#[test]
fn hysteria2_port_range_in_the_authority() {
    let (port, h) = hy2("p@h:20000-50000?sni=s");
    assert_eq!((port, h.hopping, h.tls.sni.as_deref()), (20000, ports("20000-50000"), Some("s")));
    let (port, h) = hy2("p@[2001:db8::1]:443-450/");
    assert_eq!((port, h.hopping), (443, ports("443-450")));
}

#[test]
fn hysteria2_port_list_and_mport_merge_with_the_main_port() {
    assert_eq!(hy2("p@h:443,5000-6000").1.hopping, ports("443,5000-6000"));
    assert_eq!(hy2("p@h:443?mport=5000-6000,7000").1.hopping, ports("443,5000-6000,7000"));
    assert_eq!(hy2("p@h:1,2?mport=3").1.hopping, ports("1,2,3"));
    assert_eq!(hy2("p@h:443?mport=9-1").1.hopping, None);
    assert_eq!(hy2("p@h:443?mport=1-65535").1.hopping, ports("443,1-65535"));
    let many = vec!["1-65535"; 70_000].join(",");
    for list in ["1-65535,443,444", &many] {
        assert_eq!(parse(&format!("hy2://p@h:{list}")), Err(BadLink::Port.into()), "shoes unfolds them all");
    }
    assert_eq!(parse("hy2://p@h:443,abc"), Err(BadLink::Port.into()));
    assert_eq!(parse("hy2://p@h:0-5"), Err(BadLink::Port.into()));
}

#[test]
fn hysteria2_without_hopping_keeps_a_single_port() {
    let (port, h) = hy2("us%3Aer@h:8443?insecure=1&alpn=h3&hop=10#n");
    assert_eq!((port, h.hopping, h.obfs), (8443, None, None));
    assert_eq!((h.password.expose(), h.tls.verify, h.tls.alpn), ("us:er", false, vec!["h3".to_string()]));
    assert!(hy2("p@h").1.tls.verify);
}

#[test]
fn hysteria2_hop_interval_is_written_from_5_seconds() {
    let interval = |hop| hy2(&format!("p@h:1-2?hop={hop}")).1.hopping.unwrap().interval;
    assert_eq!(interval("3"), None);
    assert_eq!(interval("4-30"), None);
    assert_eq!(interval("5"), Some((5, 5)));
    assert_eq!(interval("30-10"), Some((10, 30)));
    assert_eq!(interval("99999999"), None);
}

#[test]
fn hysteria2_obfuscation_and_what_is_left_out() {
    let obfs = hy2("p@h?obfs=salamander&obfs-password=abcd").1.obfs.unwrap();
    assert_eq!(obfs.expose(), "abcd");
    for (query, error) in [
        ("obfs=gecko&obfs-password=abcd", LinkError::from(Unsupported::Obfs)),
        ("obfs=salamander", BadLink::Credential.into()),
        ("obfs=salamander&obfs-password=abc", BadLink::Credential.into()),
    ] {
        assert_eq!(parse(&format!("hy2://p@h?{query}")), Err(error), "{query}");
    }
    for bad in ["hy2://h:1", "hy2://a%0Ab@h:1", "hy2://a%7Fb@h:1"] {
        assert_eq!(parse(bad), Err(BadLink::Credential.into()), "{bad}");
    }
    let node = parse(&format!("hy2://p%09é@h?upmbps=10&downmbps=20&pinSHA256={}&ech=y", "ab".repeat(32))).unwrap();
    assert_eq!(node.notes, [Note::Bandwidth, Note::Ech]);
    let Proto::Hysteria2(h) = node.proto else { panic!() };
    assert_eq!((h.tls.pins, h.tls.verify), (vec!["ab".repeat(32)], false));
    assert_eq!(parse("hy2://p@h?sni=a%20b"), Err(BadLink::Sni.into()));
}

#[test]
fn a_tuic_link() {
    let link = format!("tuic://{UUID}:p%3Aw@h:8443?sni=s&allow_insecure=1&udp_relay_mode=quic&congestion_control=bbr#t");
    let node = parse(&link).unwrap();
    assert_eq!((node.name.as_str(), node.port, node.notes), ("t", 8443, vec![Note::CongestionControl]));
    let Proto::Tuic(t) = node.proto else { panic!() };
    assert_eq!((t.uuid.expose(), t.password.expose(), t.udp_relay_mode), (UUID, "p:w", Some("quic")));
    assert_eq!((t.tls.sni.as_deref(), t.tls.verify), (Some("s"), false));
    assert!(!t.tls.no_sni);
    let Proto::Tuic(t) = parse(&format!("tuic://{UUID}:p@h?disable_sni=1")).unwrap().proto else { panic!() };
    assert!(t.tls.no_sni);
    assert!(parse("tuic://aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee:p@h").is_ok(), "any version");
}

#[test]
fn tuic_refusals() {
    for (link, error) in [
        (format!("tuic://{UUID}@h"), LinkError::from(BadLink::Credential)),
        (format!("tuic://{UUID}:@h"), BadLink::Credential.into()),
        ("tuic://name:p@h".to_string(), Unsupported::Uuid.into()),
        (format!("tuic://{UUID}:p@h?udp_relay_mode=xxx"), Unsupported::UdpRelayMode.into()),
    ] {
        assert_eq!(parse(&link), Err(error), "{link}");
    }
}

#[test]
fn no_text_makes_the_parser_panic() {
    let pieces = [
        "", " ", "@", ":", "::", "/", "?", "#", "&", "=", "%", "%4", "%C3", "%FF", "[", "]", "[]:",
        "-", ",", "1-", "-1", "0", "443", "99999999999999999999999999", "é", "🇳", "\0", "\n", "\"",
        "h:1-2", "p@h", "type=ws", "path=%2F?ed=", "security=reality", "pbk=", "hop=-", "mport=,",
        "extra=%7B%22headers%22%3A1%7D", "e30=", "bnVsbA==", UUID,
    ];
    let mut inputs: Vec<String> = pieces.iter().map(|p| p.to_string()).collect();
    for a in pieces {
        for b in pieces {
            inputs.extend([format!("{a}{b}"), format!("{UUID}:{a}@{b}"), format!("u@h:{a}?{b}={a}#{b}")]);
        }
    }
    inputs.push("%".repeat(100_000));
    inputs.push(format!("p@h?extra={}", "%5B".repeat(100_000)));
    for input in &inputs {
        let _ = parse(input);
        for scheme in SCHEMES {
            let _ = parse(&format!("{scheme}://{input}"));
            let _ = parse(&format!("{scheme}://{input}@h:1"));
        }
    }
    assert_eq!(parse("socks://h:1"), Err(LinkError::UnknownScheme));
    assert_eq!(parse("vlesś://h:1"), Err(LinkError::UnknownScheme));
}
