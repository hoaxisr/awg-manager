//! Проверка значений записи.

use super::*;
use crate::tunnel::record::validate::is_check_url;

#[test]
fn tunnels_b2_name_empty_or_over_256_bytes_rejected() {
    for n in [String::new(), "  ".into(), "a".repeat(257)] {
        let mut d = CoreData::default();
        let r = create(&mut d, id("t-aaaaaa"), new(&n), None, 1);
        assert!(matches!(r, Err(RecordError::Invalid(_))), "{n:?}: {r:?}");
        assert_eq!(d.tunnels.len(), 0);
    }
    let mut d = with(&["t-aaaaaa"]);
    let i = id("t-aaaaaa");
    let r = edit(&mut d, &i, TunnelEdit { name: Some(" ".into()), ..TunnelEdit::default() }, None);
    assert!(matches!(r, Err(RecordError::Invalid(_))), "{r:?}");
    create(&mut d, id("t-bbbbbb"), new(&"a".repeat(256)), None, 1).unwrap();
    // Хранится обрезанное имя.
    create(&mut d, id("t-cccccc"), new(" x "), None, 1).unwrap();
    assert_eq!(d.tunnels.get(&id("t-cccccc")).unwrap().name(), "x");
    edit(&mut d, &i, TunnelEdit { name: Some(" y ".into()), ..TunnelEdit::default() }, None).unwrap();
    assert_eq!(d.tunnels.get(&i).unwrap().name(), "y");
}

// Ожидаемые ключи посчитаны openssl.
#[test]
fn tunnels_r036_public_key_of_interface() {
    let of = |k: &str| public_key(&AwgInterface { private_key: k.into(), ..new("x").interface });
    assert_eq!(of("dwdtCnMYpX08FsFyUbJmRd9ML5LrwJkqwXf7pR25LCo=").as_deref(), Some("+KlTWi0v9gXo4UTVT071xiMTogVduyH93T/ZwpnrAV0="));
    assert_eq!(of("BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=").as_deref(), Some("fE/wdxzl0klVp/IR8UcaoGUMjqaWi3jAd7KzHKFS6Ds="));
    assert_eq!(of("x"), None);
}

#[test]
fn tunnels_record_values_checked() {
    type Spoil = fn(&mut TunnelCreate);
    let bad: Vec<(&str, Spoil)> = vec![
        ("mtu 575", |c| c.interface.mtu = 575),
        ("mtu 1501", |c| c.interface.mtu = 1501),
        ("ключ короче", |c| c.interface.private_key = KEY_A[1..].into()),
        ("ключ без =", |c| c.interface.private_key = "A".repeat(44)),
        ("ключ не каноничен", |c| c.peer.public_key = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAB=".into()),
        ("psk мусор", |c| c.peer.preshared_key = Some("x".into())),
        ("адрес без префикса", |c| c.interface.addresses = vec!["10.0.0.2".into()]),
        ("префикс > 32", |c| c.peer.allowed_ips = vec!["10.0.0.0/33".into()]),
        ("порт 0", |c| c.peer.endpoint = "1.2.3.4:0".into()),
        ("порт 65536", |c| c.peer.endpoint = "1.2.3.4:65536".into()),
        ("без порта", |c| c.peer.endpoint = "1.2.3.4".into()),
        ("v6 без скобок", |c| c.peer.endpoint = "2001:db8::1:443".into()),
        ("порт с ведущим нулём", |c| c.peer.endpoint = "1.2.3.4:0443".into()),
        ("пустой хост", |c| c.peer.endpoint = ":443".into()),
        ("пустая метка", |c| c.peer.endpoint = "a..b:443".into()),
        ("метка с -", |c| c.peer.endpoint = "-a.b:443".into()),
        ("метка на -", |c| c.peer.endpoint = "a-.b:443".into()),
        ("метка 64", |c| c.peer.endpoint = format!("{}.b:443", "a".repeat(64))),
        ("имя > 253", |c| c.peer.endpoint = format!("{}:443", vec!["a".repeat(63); 4].join("."))),
        ("символ вне LDH и `_`", |c| c.peer.endpoint = "a!b.c:443".into()),
        ("пробел", |c| c.peer.endpoint = "a b:443".into()),
        ("нет адресов", |c| c.interface.addresses = vec![]),
        ("префикс /032", |c| c.interface.addresses = vec!["10.0.0.2/032".into()]),
        ("allowedIps /00", |c| c.peer.allowed_ips = vec!["0.0.0.0/00".into()]),
        ("пустой wan iface", |c| c.wan = WanRef::Iface(String::new())),
        ("wan iface из пробелов", |c| c.wan = WanRef::Iface(" ".into())),
        ("wan iface с пробелами", |c| c.wan = WanRef::Iface(" PPPoE0 ".into())),
        ("числовая последняя метка", |c| c.peer.endpoint = "1.2.3:443".into()),
        ("испорченный v4", |c| c.peer.endpoint = "999.1.1.1:443".into()),
        ("v4 с ведущим нулём", |c| c.peer.endpoint = "01.2.3.4:443".into()),
        ("число", |c| c.peer.endpoint = "123:443".into()),
    ];
    for (what, f) in bad {
        let mut c = new("x");
        f(&mut c);
        let r = create(&mut CoreData::default(), id("t-aaaaaa"), c, None, 1);
        assert!(matches!(r, Err(RecordError::Invalid(_))), "{what}: {r:?}");
    }
    let mut c = new("x");
    c.interface.mtu = 576;
    c.peer.endpoint = "[2001:db8::1]:65535".into();
    c.peer.preshared_key = None;
    create(&mut CoreData::default(), id("t-aaaaaa"), c, None, 1).unwrap();
    let ok = ["1.2.3.4:1", "vpn-1.Example.net:51820", "x:443", "1.2.3.example:443", "a.b2:443", &format!("{}.b:443", "a".repeat(63))];
    for ep in ok {
        let mut c = new("x");
        c.peer.endpoint = ep.to_owned();
        c.wan = WanRef::Iface("PPPoE0".into());
        create(&mut CoreData::default(), id("t-aaaaaa"), c, None, 1).unwrap_or_else(|e| panic!("{ep}: {e}"));
    }
}

// Мутация: без проверки keepalive / без порядка A ≤ B → красный.
#[test]
fn tunnels_keepalive_forms_checked() {
    let with_ka = |k: &str| {
        let mut c = new("x");
        c.peer.persistent_keepalive = Some(k.into());
        create(&mut CoreData::default(), id("t-aaaaaa"), c, None, 1)
    };
    for k in ["0", "", "x", "25s", "30-20", "1-65536", "65536", "0-5", "-5", "5-", "025", "1-2-3", " 25"] {
        assert!(matches!(with_ka(k), Err(RecordError::Invalid(_))), "{k:?}");
    }
    for k in ["25", "20-30", "1", "65535", "7-7"] {
        with_ka(k).unwrap_or_else(|e| panic!("{k:?}: {e}"));
    }
    let mut c = new("x");
    c.peer.persistent_keepalive = None;
    create(&mut CoreData::default(), id("t-aaaaaa"), c, None, 1).unwrap();
}

#[test]
fn tunnels_id_format_and_generate() {
    let mut zero: &[u8] = &[0, 0, 0, 0];
    assert_eq!(generate_id(&mut zero, &|_| false).unwrap(), id("t-aaaaaa"));
    let mut two: &[u8] = &[0, 0, 0, 0, 0, 0, 0, 4];
    let g = generate_id(&mut two, &|t| *t == id("t-aaaaaa")).unwrap();
    assert_eq!(g, id("t-aaaaab"));
    let mut ones: &[u8] = &[0xff; 4];
    assert_eq!(generate_id(&mut ones, &|_| false).unwrap().to_string(), "t-777777");
    // Байты кончились — ошибка чтения, а не зацикливание.
    let mut short: &[u8] = &[0, 0, 0, 0];
    assert!(generate_id(&mut short, &|_| true).is_err());
    for s in ["awg0", "t-AAAAAA", "t-aaaaa", "t-aaaaaaa", "t-aaaaa1", "x-aaaaaa", ""] {
        assert!(s.parse::<TunnelId>().is_err(), "{s:?}");
    }
    assert!(serde_json::from_str::<TunnelId>("\"t-AAAAAA\"").is_err());
    assert_eq!(serde_json::to_string(&id("t-abc234")).unwrap(), "\"t-abc234\"");
}

// `_` — только в имени сервера endpoint; адресу проверки он по-прежнему не годен.
#[test]
fn record_underscore_only_in_endpoint_host() {
    assert!(is_endpoint("my_host.example.com:51820"));
    assert!(!is_endpoint("my host:51820"));
    assert!(!is_check_url("http://my_host/x"));
}

// Значения полей в тексте отказа нет: по ошибке там бывает ключ.
#[test]
fn record_refusals_carry_no_value() {
    const S: &str = "SECRETsecretSECRETsecretSECRETsecretSECRET1=";
    type Case = (&'static str, fn(&mut TunnelCreate));
    let cases: &[Case] = &[
        ("name", |c| c.name = S.repeat(7)),
        ("privateKey", |c| c.interface.private_key = S[1..].into()),
        ("publicKey", |c| c.peer.public_key = S[1..].into()),
        ("psk", |c| c.peer.preshared_key = Some(S[1..].into())),
        ("address", |c| c.interface.addresses = vec![S.into()]),
        ("allowed", |c| c.peer.allowed_ips = vec![S.into()]),
        ("endpoint", |c| c.peer.endpoint = S.into()),
        ("keepalive", |c| c.peer.persistent_keepalive = Some(S.into())),
        ("wan", |c| c.wan = WanRef::Iface(format!(" {S}"))),
        ("nativewg-name", |c| {
            c.name = S.into();
            c.backend = Backend::NativeWg;
            c.default_route = true;
        }),
        ("target", |c| c.check = Some(CheckEdit { target: Some(S.into()), ..Default::default() })),
        ("colo", |c| c.check = Some(CheckEdit { exclude_colos: Some(vec![S.into()]), ..Default::default() })),
    ];
    for (what, f) in cases {
        let mut c = sample("t");
        f(&mut c);
        let e = create(&mut CoreData::default(), "t-aaaaaa".parse().unwrap(), c, None, 1).unwrap_err();
        assert!(matches!(e, RecordError::Invalid(_)), "{what}: {e}");
        assert!(!e.to_string().contains("SECRET"), "{what}: {e}");
    }
}
