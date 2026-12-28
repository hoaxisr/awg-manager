use super::*;
use crate::data::CoreData;
use crate::ndms::Firmware;
use crate::tunnel::record::{TunnelCreate, TunnelId};

const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
const HPK: &str = "YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXoxMjM0NTY=";
// I1 контейнера docker-amneziawg: QUIC Initial с <r 1178> — больше лимита тега NDMS.
const CONTAINER_I1: &str = "<b 0xc3><b 0x00000001><b 0x08><r 8><b 0x00><b 0x00><b 0x449e><r 4><r 1178>";
const CONTAINER_I1_SPLIT: &str =
    "<b 0xc3><b 0x00000001><b 0x08><r 8><b 0x00><b 0x00><b 0x449e><r 4><r 1000><r 178>";

fn tunnel(f: impl FnOnce(&mut TunnelCreate)) -> Tunnel {
    let mut c = record::sample("t");
    f(&mut c);
    let mut d = CoreData::default();
    let id: TunnelId = "t-aaaaaa".parse().unwrap();
    record::create(&mut d, id.clone(), c, None, 1).unwrap();
    d.tunnels.get(&id).unwrap().clone()
}

/// Запись в обход проверок `record` — как прочитанная из файла, правленного руками.
fn raw(t: &Tunnel, f: impl FnOnce(&mut Value)) -> Tunnel {
    let mut v = serde_json::to_value(t).unwrap();
    f(&mut v);
    serde_json::from_value(v).unwrap()
}

fn sa(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

fn release(minor: u32, stage: char, build: u32) -> Release {
    Release { fw: Firmware { major: 5, minor }, stage, build, model: "KN-1810".into() }
}

/// Конфиг 3.1 из Go `nwg/import_awg3_test.go` (`awg3Tunnel`) с S3/S4 и I1–I5.
fn awg31() -> AwgParams {
    AwgParams {
        jc: 4,
        jmin: 40,
        jmax: 70,
        s1: 80,
        s2: 90,
        s3: 20,
        s4: 21,
        h1: "1000000-1100000".into(),
        h2: "1200000-1300000".into(),
        h3: "1400000-1500000".into(),
        h4: "1600000-1700000".into(),
        i1: "<b 0x01>".into(),
        i2: "<b 0x02>".into(),
        i3: "<b 0x03>".into(),
        i4: "<b 0x04>".into(),
        i5: "<b 0x05>".into(),
        header_protection_key: HPK.into(),
        content_padding_addition: "16".into(),
        rekey_after_time: "100-120".into(),
        rekey_timeout: "5-7".into(),
        reject_after_time: "180-200".into(),
        keepalive_timeout: "10-12".into(),
        max_handshake_attempts: "5".into(),
        random_trailers: true,
        disable_cookies: true,
        ..AwgParams::default()
    }
}

// Мутация: Endpoint из записи вместо аргумента → красный (имя хоста в тексте).
#[test]
fn tunnels_b8_setconf_has_no_address_dns_mtu_and_no_hostname() {
    let t = tunnel(|c| {
        c.peer.endpoint = "vpn.example.com:51820".into();
        c.interface.dns = vec!["1.1.1.1".parse().unwrap()];
    });
    let s = setconf(&t, Some(sa("203.0.113.5:51820")));
    assert!(s.contains("\nEndpoint = 203.0.113.5:51820\n"), "{s}");
    for bad in ["example.com", "Address", "DNS", "MTU", "ListenPort"] {
        assert!(!s.contains(bad), "{bad} в тексте setconf:\n{s}");
    }
    let s = setconf(&t, None);
    assert!(!s.contains("Endpoint"), "{s}");
    assert!(s.contains("[Peer]\nPublicKey = "), "{s}");
}

#[test]
fn tunnels_b6_setconf_carries_all_awg_params() {
    let t = tunnel(|c| {
        c.interface.awg = AwgParams { i1: CONTAINER_I1.into(), ..awg31() };
        c.peer.preshared_key = Some(KEY.into());
        c.peer.allowed_ips = vec![];
        c.peer.persistent_keepalive = Some("20-30".into());
    });
    let want = format!(
        "[Interface]\nPrivateKey = {KEY}\nJc = 4\nJmin = 40\nJmax = 70\nS1 = 80\nS2 = 90\n\
         H1 = 1000000-1100000\nH2 = 1200000-1300000\nH3 = 1400000-1500000\nH4 = 1600000-1700000\n\
         S3 = 20\nS4 = 21\nI1 = {CONTAINER_I1}\nI2 = <b 0x02>\nI3 = <b 0x03>\nI4 = <b 0x04>\nI5 = <b 0x05>\n\
         HeaderProtectionKey = {HPK}\nContentPaddingAddition = 16\nRekeyAfterTime = 100-120\n\
         RekeyTimeout = 5-7\nRejectAfterTime = 180-200\nKeepaliveTimeout = 10-12\nMaxHandshakeAttempts = 5\n\
         RandomTrailers = on\nDisableCookies = on\n\n\
         [Peer]\nPublicKey = {KEY}\nPresharedKey = {KEY}\nAllowedIPs = 0.0.0.0/0, ::/0\n\
         Endpoint = 203.0.113.5:51820\nPersistentKeepalive = 20-30\n"
    );
    // Ядро тег больше 1000 принимает: режется только то, что уходит в NDMS.
    assert_eq!(setconf(&t, Some(sa("203.0.113.5:51820"))), want);

    // Пустые не пишутся: обфускация 1.5 без 3.x, только I1.
    let t = tunnel(|c| c.interface.awg = AwgParams { jc: 3, i1: "<b 0x01>".into(), ..AwgParams::default() });
    let s = setconf(&t, None);
    assert!(s.contains("Jc = 3\n") && s.contains("S1 = 0\n") && s.contains("H1 = 1\n") && s.contains("H4 = 4\n"));
    assert!(s.contains("S3 = 0\nS4 = 0\nI1 = <b 0x01>\n"), "{s}");
    for absent in ["I2", "I5", "HeaderProtectionKey", "Rekey", "RandomTrailers", "DisableCookies"] {
        assert!(!s.contains(absent), "{absent}:\n{s}");
    }
    // Выключенный keepalive — явный 0: syncconf без ключа оставил бы прежний.
    assert!(s.ends_with("PersistentKeepalive = 0\n"), "{s}");

    // Без обфускации — ни одного параметра AWG.
    let s = setconf(&tunnel(|_| {}), None);
    assert_eq!(s, format!("[Interface]\nPrivateKey = {KEY}\n\n[Peer]\nPublicKey = {KEY}\nAllowedIPs = 0.0.0.0/0\nPersistentKeepalive = 0\n"));
}

#[test]
fn tunnels_b11_import_conf_fields_and_keepalive_zero() {
    let t = tunnel(|c| {
        c.interface.addresses = vec!["10.0.0.2/32".into(), "fd00::2/128".into()];
        c.interface.dns = vec!["1.1.1.1".parse().unwrap(), "2606:4700::1111".parse().unwrap()];
        c.peer.endpoint = "vpn.example.com:51820".into();
    });
    let want = format!(
        "[Interface]\nPrivateKey = {KEY}\nAddress = 10.0.0.2/32, fd00::2/128\nMTU = 1420\n\n\
         [Peer]\nPublicKey = {KEY}\nAllowedIPs = 0.0.0.0/0\nEndpoint = 127.0.0.1:1\nPersistentKeepalive = 0\n"
    );
    assert_eq!(import(&t, sa(NDMS_ENDPOINT_PLACEHOLDER)), want);

    // Строгий парсер NDMS диапазон не берёт: уходит нижняя граница; одиночное — как есть.
    for (k, line) in [("40-50", "PersistentKeepalive = 40\n"), ("25", "PersistentKeepalive = 25\n")] {
        let t = tunnel(|c| c.peer.persistent_keepalive = Some(k.into()));
        let s = import(&t, sa("203.0.113.5:51820"));
        assert!(s.ends_with(line) && s.contains("Endpoint = 203.0.113.5:51820\n"), "{k}:\n{s}");
    }

    // Параметры 3.x импорт несёт: nativewg только на прошивке с ASC 3.x (Q6).
    let t = tunnel(|c| c.interface.awg = awg31());
    let s = import(&t, sa("203.0.113.5:51820"));
    for line in [
        "Jc = 4\n",
        "H1 = 1000000-1100000\n",
        "S3 = 20\n",
        "I5 = <b 0x05>\n",
        "HeaderProtectionKey = YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXoxMjM0NTY=\n",
        "ContentPaddingAddition = 16\n",
        "MaxHandshakeAttempts = 5\n",
        "RandomTrailers = on\n",
        "DisableCookies = on\n",
    ] {
        assert!(s.contains(line), "нет {line:?}:\n{s}");
    }
}

// Мутация: без разрезки в import → красный; разрезка `<b …>` → красный.
#[test]
fn tunnels_b11_import_splits_tags_over_1000() {
    let big_b = format!("<b 0x{}>", "ab".repeat(1200));
    let t = tunnel(|c| {
        c.interface.awg = AwgParams {
            jc: 6,
            i1: CONTAINER_I1.into(),
            i2: big_b.clone(),
            i3: "<b 0xdead><r500>< rc 1001 ><rd 2000>".into(),
            i4: "<r 100001><r 99999999999999999999999><r><rx 5>".into(),
            i5: "<r 1000><t><c>".into(),
            ..AwgParams::default()
        }
    });
    let s = import(&t, sa("203.0.113.5:51820"));
    assert!(s.contains(&format!("\nI1 = {CONTAINER_I1_SPLIT}\n")), "{s}");
    assert!(s.contains(&format!("\nI2 = {big_b}\n")), "<b> в 1200 байт режется");
    assert!(s.contains("\nI3 = <b 0xdead><r 500><rc 1000><rc 1><rd 1000><rd 1000>\n"), "{s}");
    // Больше 100000 — не наш конфиг: оставить как есть, отвергнет получатель.
    assert!(s.contains("\nI4 = <r 100001><r 99999999999999999999999><r><rx 5>\n"), "{s}");
    assert!(s.contains("\nI5 = <r 1000><t><c>\n"), "{s}");
    // Запись не тронута.
    assert_eq!(t.interface().awg.i1, CONTAINER_I1);
}

// Фикстура — Go `TestASC3PathAndPayload` (ветка asc3 = true).
#[test]
fn tunnels_b11_asc_json_matches_go_fixture() {
    let p = AwgParams { s3: 0, s4: 0, i1: "".into(), i2: "".into(), i3: "".into(), i4: "".into(), i5: "".into(), ..awg31() };
    let mut want = json!({
        "jc": 4, "jmin": 40, "jmax": 70, "s1": 80, "s2": 90,
        "h1": "1000000-1100000", "h2": "1200000-1300000", "h3": "1400000-1500000", "h4": "1600000-1700000",
        "s3": 0, "s4": 0, "i1": "", "i2": "", "i3": "", "i4": "", "i5": "",
        "header-protection-key": HPK,
        "content-padding-addition-start": 16, "content-padding-addition-end": 16,
        "rekey-after-time-start": 100, "rekey-after-time-end": 120,
        "rekey-timeout-start": 5, "rekey-timeout-end": 7,
        "reject-after-time-start": 180, "reject-after-time-end": 200,
        "keepalive-timeout-start": 10, "keepalive-timeout-end": 12,
        "max-handshake-attempts-start": 5, "max-handshake-attempts-end": 5,
        "random-trailers": 1, "disable-cookies": 1,
    });
    assert_eq!(asc(&p), Some(want.clone()));

    // 3.0: флаги нулями, набор полей прежний (прошивка берёт его только целиком).
    want["random-trailers"] = json!(0);
    want["disable-cookies"] = json!(0);
    assert_eq!(asc(&AwgParams { random_trailers: false, disable_cookies: false, ..p.clone() }), Some(want.clone()));

    // Незаданный параметр 3.x — ноль в обеих половинах.
    let only_rekey = AwgParams { header_protection_key: "".into(), content_padding_addition: "".into(), ..p.clone() };
    let v = asc(&only_rekey).unwrap();
    assert_eq!((v["header-protection-key"].clone(), v["content-padding-addition-end"].clone()), (json!(""), json!(0)));

    // 2.0 (диапазоны H): расширенный набор без ключей 3.x; тег режется и здесь.
    let p20 = AwgParams {
        jc: 6,
        jmin: 76,
        jmax: 236,
        s1: 12,
        s2: 12,
        s3: 12,
        s4: 12,
        h1: "205127846-255127846".into(),
        h2: "592243917-642243917".into(),
        h3: "1526611121-1576611121".into(),
        h4: "1669322812-1719322812".into(),
        i1: CONTAINER_I1.into(),
        ..AwgParams::default()
    };
    assert_eq!(
        asc(&p20),
        Some(json!({
            "jc": 6, "jmin": 76, "jmax": 236, "s1": 12, "s2": 12,
            "h1": "205127846-255127846", "h2": "592243917-642243917",
            "h3": "1526611121-1576611121", "h4": "1669322812-1719322812",
            "s3": 12, "s4": 12, "i1": CONTAINER_I1_SPLIT, "i2": "", "i3": "", "i4": "", "i5": "",
        }))
    );

    // 1.0 (все четыре H одиночные): только базовый набор.
    let p10 = AwgParams { jc: 4, jmin: 40, jmax: 70, h1: "5".into(), h2: "6".into(), h3: "7".into(), h4: "8".into(), ..AwgParams::default() };
    assert_eq!(
        asc(&p10),
        Some(json!({"jc": 4, "jmin": 40, "jmax": 70, "s1": 0, "s2": 0, "h1": "5", "h2": "6", "h3": "7", "h4": "8"}))
    );
}

#[test]
fn tunnels_b11_asc_none_without_obfuscation() {
    assert_eq!(asc(&AwgParams::default()), None);
    // qlen — не обфускация.
    assert_eq!(asc(&AwgParams { qlen: 1000, ..AwgParams::default() }), None);
    assert!(asc(&AwgParams { i1: "<b 0x01>".into(), ..AwgParams::default() }).is_some());
    assert!(asc(&AwgParams { max_handshake_attempts: "5".into(), ..AwgParams::default() }).is_some());
    assert!(asc(&AwgParams { random_trailers: true, ..AwgParams::default() }).is_some());
}

// Мутация: `None` прошивки пропускается / сравнение без сборки → красный.
#[test]
fn tunnels_q6_nativewg_refused_below_502a11_or_unknown() {
    let nwg = tunnel(|c| c.backend = Backend::NativeWg);
    for r in [None, Some(release(2, 'A', 10)), Some(release(1, 'C', 3)), Some(release(0, 'C', 9))] {
        let e = check(&nwg, r.as_ref()).unwrap_err();
        assert!(e.contains("5.02.A.11"), "{r:?}: {e}");
    }
    for r in [release(2, 'A', 11), release(2, 'B', 1), release(2, 'C', 2), release(3, 'A', 0)] {
        assert_eq!(check(&nwg, Some(&r)), Ok(()), "{r:?}");
    }
    let kernel = tunnel(|_| {});
    assert_eq!(check(&kernel, None), Ok(()));
    assert_eq!(check(&kernel, Some(&release(0, 'C', 9))), Ok(()));
}

// Мутация: символы вместо байт / `>=` вместо `>` → красный.
#[test]
fn tunnels_kernel_i_fields_over_3500_bytes_rejected() {
    let with = |backend, i4: String, n: usize| {
        tunnel(|c| {
            c.backend = backend;
            c.interface.awg = AwgParams {
                i1: "a".repeat(1000),
                i2: "a".repeat(1000),
                i3: "a".repeat(1000),
                i4,
                i5: "a".repeat(n),
                ..AwgParams::default()
            };
        })
    };
    let r = release(2, 'C', 2);
    assert_eq!(check(&with(Backend::Kernel, "a".repeat(400), 100), Some(&r)), Ok(()));
    let e = check(&with(Backend::Kernel, "a".repeat(400), 101), Some(&r)).unwrap_err();
    assert!(e.contains("3500") && e.contains("3501"), "{e}");
    // Кириллица: 3251 символ, 3502 байта — в буфер netlink идут байты.
    let e = check(&with(Backend::Kernel, "я".repeat(251), 0), Some(&r)).unwrap_err();
    assert!(e.contains("3502"), "{e}");
    assert_eq!(check(&with(Backend::Kernel, "я".repeat(200), 100), Some(&r)), Ok(()));
    assert_eq!(check(&with(Backend::NativeWg, "a".repeat(400), 101), Some(&r)), Ok(()));
}

// Мутация: без check_tags / без верхней границы → красный. Случаи — Go `CheckTags`.
#[test]
fn tunnels_conf_signature_tags_checked_both_backends() {
    let r = release(2, 'C', 2);
    for backend in [Backend::Kernel, Backend::NativeWg] {
        let with = |i1: &str| {
            check(&tunnel(|c| {
                c.backend = backend;
                c.interface.awg = AwgParams { jc: 3, i1: i1.into(), ..AwgParams::default() };
            }), Some(&r))
        };
        for bad in ["<r>", "<r x>", "<r 100001>", "<b 0x0102><r -1>", "<R +5>", "<rc 5x>", "<rd>", "<r <b 0x01>"] {
            assert!(with(bad).is_err(), "{backend:?} {bad:?}");
        }
        for ok in ["<r 100000>", "<rc 0>", "<rd 5>", "<R  7 >", "<b 0x01><t><c>", "<rx 5>", "< r 5>", "<r5>", "<r 5"] {
            assert_eq!(with(ok), Ok(()), "{backend:?} {ok:?}");
        }
    }
}

// Мутация: прежняя классификация Go (без всех четырёх H — WireGuard) → красный.
#[test]
fn tunnels_conf_junk_only_is_obfuscation_with_default_h() {
    let p = AwgParams { jc: 4, jmin: 40, jmax: 70, s1: 15, s2: 20, ..AwgParams::default() };
    let s = setconf(&tunnel(|c| c.interface.awg = p.clone()), None);
    assert!(s.contains("Jc = 4\nJmin = 40\nJmax = 70\nS1 = 15\nS2 = 20\nH1 = 1\nH2 = 2\nH3 = 3\nH4 = 4\n"), "{s}");
    assert!(!s.contains("S3"), "{s}");
    assert_eq!(
        asc(&p),
        Some(json!({"jc": 4, "jmin": 40, "jmax": 70, "s1": 15, "s2": 20, "h1": "1", "h2": "2", "h3": "3", "h4": "4"}))
    );
    // Один H — тоже обфускация; пустые в ASC — дефолтами, не "".
    let v = asc(&AwgParams { h2: "7".into(), ..AwgParams::default() }).unwrap();
    assert_eq!((v["h1"].clone(), v["h2"].clone(), v["h4"].clone()), (json!("1"), json!("7"), json!("4")));
    // I без H: расширенный набор с дефолтными H.
    let v = asc(&AwgParams { i1: "<b 0x01>".into(), ..AwgParams::default() }).unwrap();
    assert_eq!((v["h3"].clone(), v["i1"].clone()), (json!("3"), json!("<b 0x01>")));
    // S3 без I — расширенный набор, иначе ASC S3 не донёс бы.
    assert_eq!(asc(&AwgParams { s3: 12, ..AwgParams::default() }).unwrap()["s3"], json!(12));
}

// Мутация: без проверки u16 → красный.
#[test]
fn tunnels_conf_junk_params_u16() {
    let r = release(2, 'C', 2);
    let with = |p: AwgParams| check(&tunnel(|c| c.interface.awg = p), Some(&r));
    assert_eq!(with(AwgParams { jc: 65535, jmin: 65535, jmax: 65535, ..AwgParams::default() }), Ok(()));
    for p in [
        AwgParams { jc: 65536, ..AwgParams::default() },
        AwgParams { jmax: 65536, ..AwgParams::default() },
        AwgParams { s4: 70000, ..AwgParams::default() },
    ] {
        assert!(with(p.clone()).is_err_and(|e| e.contains("65535")), "{p:?}");
    }
}

// Случаи — Go `validate_{headers,awg3,keepalive}_test.go`.
#[test]
fn tunnels_conf_validators_port_go_cases() {
    let r = release(2, 'C', 2);
    let with = |p: AwgParams| check(&tunnel(|c| c.interface.awg = p), Some(&r));

    // H1–H4: пересечение отрезков; незаданный H — дефолт модуля 1/2/3/4.
    for (h, want) in [
        (["10", "20", "30", "40"], ""),
        (["1", "2", "3", "4"], ""),
        (["", "", "", ""], ""),
        (["2", "", "", ""], "H1 и H2"),
        (["1-10", "20", "30", ""], "H1 и H4"),
        (["10", "10", "30", "40"], "H1 и H2"),
        (["5-100", "101-200", "201-300", "301-400"], ""),
        (["5-100", "50", "201-300", "301-400"], "H1 и H2"),
        (["5-100", "200-300", "90-110", "400"], "H1 и H3"),
        ([" 10 ", "20", "30", "40"], ""),
        (["abc", "2", "3", "4"], "H1"),
        (["10-x", "20", "30", "40"], "H1"),
        (["+10", "20", "30", "40"], "H1"),
        (["20-10", "30", "40", "50"], "H1"),
        (["4294967296", "2", "3", "4"], "H1"),
    ] {
        let [h1, h2, h3, h4] = h.map(String::from);
        let got = with(AwgParams { h1, h2, h3, h4, ..AwgParams::default() });
        match want {
            "" => assert_eq!(got, Ok(()), "{h:?}"),
            w => assert!(got.as_ref().is_err_and(|e| e.contains(w)), "{h:?}: {got:?}"),
        }
    }

    // Header protection: ключ из 32 байт, S1–S4 ≥ 12.
    let hp = |k: &str, s: [u32; 4]| AwgParams {
        header_protection_key: k.into(),
        s1: s[0],
        s2: s[1],
        s3: s[2],
        s4: s[3],
        ..AwgParams::default()
    };
    assert_eq!(with(hp("", [0; 4])), Ok(()));
    assert_eq!(with(hp(HPK, [12; 4])), Ok(()));
    assert!(with(hp(HPK, [0; 4])).is_err_and(|e| e.contains("S1 = 0")));
    assert!(with(hp(HPK, [87, 118, 36, 11])).is_err_and(|e| e.contains("S4 = 11")));
    assert!(with(hp("dGVzdA==", [12; 4])).is_err_and(|e| e.contains("HeaderProtectionKey")));
    // Флаги 3.1 правило S ≥ 12 не отменяют и сами не запрещены.
    let flags = |p: AwgParams| AwgParams { random_trailers: true, disable_cookies: true, ..p };
    assert_eq!(with(flags(hp(HPK, [12; 4]))), Ok(()));
    assert!(with(flags(hp(HPK, [11, 12, 12, 12]))).is_err());

    // Поля 3.x: число 0…65535 или диапазон min-max.
    for (v, ok) in [
        ("", true),
        ("0", true),
        ("80", true),
        ("0-80", true),
        ("65535", true),
        ("120-120", true),
        ("abc", false),
        ("5-", false),
        ("-5", false),
        ("120-150-180", false),
        ("65536", false),
        ("150-120", false),
        (" 5", false),
        ("5 - 7", false),
        ("000001", false),
        ("+5", false),
    ] {
        let all = [
            AwgParams { content_padding_addition: v.into(), ..AwgParams::default() },
            AwgParams { rekey_after_time: v.into(), ..AwgParams::default() },
            AwgParams { rekey_timeout: v.into(), ..AwgParams::default() },
            AwgParams { reject_after_time: v.into(), ..AwgParams::default() },
            AwgParams { keepalive_timeout: v.into(), ..AwgParams::default() },
            AwgParams { max_handshake_attempts: v.into(), ..AwgParams::default() },
        ];
        for p in all {
            assert_eq!(with(p.clone()).is_ok(), ok, "{v:?}: {p:?}");
        }
    }

    // Keepalive: запись, прочитанная из файла в обход `record`, проверяется тоже.
    let base = tunnel(|_| {});
    for (k, ok) in [("25", true), ("22-30", true), ("65535", true), ("0", false), ("0-80", false), ("abc", false), ("30-22", false), ("70000", false), ("22-", false)] {
        let t = raw(&base, |v| v["peer"]["persistentKeepalive"] = json!(k));
        assert_eq!(check(&t, Some(&r)).is_ok(), ok, "{k}");
    }
}

// Значения полей в тексте отказа нет: по ошибке там бывает ключ.
#[test]
fn conf_refusals_carry_no_value() {
    const S: &str = "SECRETsecretSECRETsecretSECRETsecretSECRET1=";
    type Case = (&'static str, fn(&mut AwgParams));
    let cases: &[Case] = &[
        ("H1", |p| p.h1 = S.into()),
        ("RekeyAfterTime", |p| p.rekey_after_time = S.into()),
        ("I1", |p| p.i1 = format!("<r {S}>")),
    ];
    for (field, f) in cases {
        let mut p = AwgParams::default();
        f(&mut p);
        let t = raw(&tunnel(|_| {}), |v| v["interface"]["awg"] = serde_json::to_value(&p).unwrap());
        let e = check(&t, None).unwrap_err();
        assert!(e.starts_with(field) && !e.contains("SECRET"), "{field}: {e}");
    }
    let t = raw(&tunnel(|_| {}), |v| v["peer"]["persistentKeepalive"] = S.into());
    assert!(!check(&t, None).unwrap_err().contains("SECRET"));
}

// Выгруженное читается обратно той же записью: ключи, имя сервера, параметры и keepalive — дословно.
// Мутации: `split_tags`, нижняя граница keepalive, адрес вместо имени, без `DNS` → красный.
#[test]
fn conf_export_reads_back_the_same() {
    let full = tunnel(|c| {
        c.interface.awg = AwgParams { i1: CONTAINER_I1.into(), ..awg31() };
        c.interface.dns = vec!["1.1.1.1".parse().unwrap(), "2606:4700:4700::1111".parse().unwrap()];
        c.interface.addresses.push("fd00::2/128".into());
        c.interface.mtu = 1380;
        c.peer.preshared_key = Some(HPK.into());
        c.peer.endpoint = "vpn.example.com:51820".into();
        c.peer.persistent_keepalive = Some("20-30".into());
    });
    let plain = tunnel(|c| {
        c.peer.preshared_key = None;
        c.peer.persistent_keepalive = Some("25".into());
    });
    for t in [full, plain] {
        let text = export(&t);
        let (i, p) = crate::tunnel::parse::conf(&text).unwrap();
        assert_eq!((&i, &p), (t.interface(), t.peer()), "{text}");
    }
    // Выключенный — явный ноль (свой разбор всё равно ставит 25, как в 2.x).
    let off = tunnel(|c| c.peer.persistent_keepalive = None);
    assert!(export(&off).contains("PersistentKeepalive = 0\n"), "{}", export(&off));
}
